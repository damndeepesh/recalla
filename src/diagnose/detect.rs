//! The four detectors. They share one pairing pass: each tool call is matched
//! to its result by `tool_id`, giving an ordered list of [`Outcome`]s.

use std::collections::{BTreeMap, HashMap};

use super::signature::{call_signature, edited_file, error_sample, error_signature};
use super::{Finding, FindingKind};
use crate::store::{EventRow, StoredKind};

/// Same call failing this many times is a loop.
const REPEAT_MIN: usize = 3;
/// Back-to-back failures with one error line.
const SAME_ERROR_MIN: usize = 3;
/// Consecutive failed calls of any kind.
const STRETCH_MIN: usize = 5;
/// Edits to one file that, with failures in between, mean churn.
const CHURN_EDITS_MIN: usize = 4;
const CHURN_FAILURES_MIN: usize = 2;
/// Edits further apart than this many tool calls belong to separate bursts.
const CHURN_GAP_MAX: usize = 12;

/// Tools whose success means a file was changed.
const EDIT_TOOLS: [&str; 3] = ["Edit", "Write", "MultiEdit"];

/// A tool call paired with its result.
struct Outcome<'a> {
    tool: &'a str,
    sig: String,
    file: Option<String>,
    failed: bool,
    err_sig: String,
    sample: String,
    call: &'a EventRow,
    result: &'a EventRow,
}

/// Findings for every session and agent in `events` (id order within one),
/// sorted by session, then position, then kind.
#[must_use]
pub fn analyze(events: &[EventRow]) -> Vec<Finding> {
    // One stream per (session, agent): a loop never spans agents.
    let mut by_session: BTreeMap<(&str, Option<&str>), Vec<&EventRow>> = BTreeMap::new();
    for e in events {
        by_session
            .entry((&e.session_id, e.agent_id.as_deref()))
            .or_default()
            .push(e);
    }
    let mut out = Vec::new();
    for rows in by_session.values() {
        let outcomes = pair(rows);
        out.extend(repeated_failures(&outcomes));
        out.extend(same_error_retries(&outcomes));
        out.extend(wasted_stretches(&outcomes));
        out.extend(edit_churn(&outcomes));
    }
    out.sort_by(|a, b| {
        (&a.session_id, a.first_line, a.kind, &a.agent_id).cmp(&(
            &b.session_id,
            b.first_line,
            b.kind,
            &b.agent_id,
        ))
    });
    out
}

fn pair<'a>(rows: &[&'a EventRow]) -> Vec<Outcome<'a>> {
    let mut calls: HashMap<&str, &'a EventRow> = HashMap::new();
    let mut out = Vec::new();
    for &e in rows {
        let Some(id) = e.tool_id.as_deref() else {
            continue;
        };
        match e.kind {
            StoredKind::ToolCall => {
                calls.insert(id, e);
            }
            StoredKind::ToolResult => {
                let Some(call) = calls.get(id).copied() else {
                    continue;
                };
                let tool = call.tool_name.as_deref().unwrap_or("tool");
                out.push(Outcome {
                    tool,
                    sig: call_signature(tool, &call.text),
                    file: EDIT_TOOLS
                        .contains(&tool)
                        .then(|| edited_file(&call.text))
                        .flatten(),
                    failed: e.is_error,
                    err_sig: if e.is_error {
                        error_signature(&e.text)
                    } else {
                        String::new()
                    },
                    sample: if e.is_error {
                        error_sample(&e.text)
                    } else {
                        String::new()
                    },
                    call,
                    result: e,
                });
            }
            _ => {}
        }
    }
    out
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn finding(kind: FindingKind, group: &[&Outcome<'_>], signature: String, n: usize) -> Finding {
    let (first, last) = (group[0], group[group.len() - 1]);
    Finding {
        kind,
        session_id: first.result.session_id.clone(),
        agent_id: first.result.agent_id.clone(),
        harness: first.result.harness.clone(),
        project: first.result.cwd.clone(),
        count: count(n),
        signature,
        sample: group
            .iter()
            .map(|o| o.sample.as_str())
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .to_owned(),
        first_line: first.call.line.min(first.result.line),
        last_line: last.result.line.max(last.call.line),
        source_path: first.result.source_path.clone(),
        resolved: false,
    }
}

fn repeated_failures(outcomes: &[Outcome<'_>]) -> Vec<Finding> {
    let mut groups: BTreeMap<&str, Vec<&Outcome<'_>>> = BTreeMap::new();
    for o in outcomes.iter().filter(|o| o.failed) {
        groups.entry(&o.sig).or_default().push(o);
    }
    groups
        .into_iter()
        .filter(|(_, g)| g.len() >= REPEAT_MIN)
        .map(|(sig, g)| {
            let last_fail = g[g.len() - 1].result.id;
            let mut f = finding(FindingKind::RepeatedFailure, &g, sig.to_owned(), g.len());
            f.resolved = outcomes
                .iter()
                .any(|o| !o.failed && o.sig == sig && o.result.id > last_fail);
            f
        })
        .collect()
}

/// Maximal runs of consecutive failed outcomes.
fn failure_runs<'a, 'b>(outcomes: &'b [Outcome<'a>]) -> Vec<Vec<&'b Outcome<'a>>> {
    let mut runs: Vec<Vec<&Outcome<'a>>> = Vec::new();
    let mut cur: Vec<&Outcome<'a>> = Vec::new();
    for o in outcomes {
        if o.failed {
            cur.push(o);
        } else if !cur.is_empty() {
            runs.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        runs.push(cur);
    }
    runs
}

/// Runs where the error line stays the same but the call changes: the agent
/// keeps trying variations of something that cannot work. A run of one
/// identical call is [`repeated_failures`]' job.
fn same_error_retries(outcomes: &[Outcome<'_>]) -> Vec<Finding> {
    let mut out = Vec::new();
    for run in failure_runs(outcomes) {
        let mut start = 0;
        while start < run.len() {
            let err = &run[start].err_sig;
            let end = run[start..]
                .iter()
                .position(|o| &o.err_sig != err)
                .map_or(run.len(), |p| start + p);
            let seg = &run[start..end];
            let varied = seg.iter().any(|o| o.sig != seg[0].sig);
            if !err.is_empty() && seg.len() >= SAME_ERROR_MIN && varied {
                out.push(finding(
                    FindingKind::SameErrorRetry,
                    seg,
                    err.clone(),
                    seg.len(),
                ));
            }
            start = end;
        }
    }
    out
}

/// Long failure runs with differing errors. A run with one shared error is
/// already a repeated failure or a same-error retry, so it is not repeated here.
fn wasted_stretches(outcomes: &[Outcome<'_>]) -> Vec<Finding> {
    failure_runs(outcomes)
        .into_iter()
        .filter(|run| run.len() >= STRETCH_MIN)
        .filter(|run| run.iter().any(|o| o.err_sig != run[0].err_sig))
        .map(|run| {
            let tools: Vec<&str> = run.iter().map(|o| o.tool).collect();
            let sig = format!("{} failed calls in a row ({})", run.len(), distinct(&tools));
            finding(FindingKind::WastedStretch, &run, sig, run.len())
        })
        .collect()
}

fn distinct(tools: &[&str]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for t in tools {
        if !seen.contains(t) {
            seen.push(t);
        }
    }
    seen.join(", ")
}

/// A burst of at least [`CHURN_EDITS_MIN`] edits to one file, each within
/// [`CHURN_GAP_MAX`] tool calls of the last, with at least
/// [`CHURN_FAILURES_MIN`] failed calls inside the burst. Edits spread over
/// hours are ordinary work, not churn.
fn edit_churn(outcomes: &[Outcome<'_>]) -> Vec<Finding> {
    let mut by_file: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, o) in outcomes.iter().enumerate() {
        if let (Some(f), false) = (&o.file, o.failed) {
            by_file.entry(f).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    for (file, idx) in by_file {
        let mut start = 0;
        while start < idx.len() {
            let mut end = start;
            while end + 1 < idx.len() && idx[end + 1] - idx[end] <= CHURN_GAP_MAX {
                end += 1;
            }
            let (first, last, edits) = (idx[start], idx[end], end - start + 1);
            let failures = outcomes[first..=last].iter().filter(|o| o.failed).count();
            if edits >= CHURN_EDITS_MIN && failures >= CHURN_FAILURES_MIN {
                let span: Vec<&Outcome<'_>> = outcomes[first..=last].iter().collect();
                let mut f = finding(
                    FindingKind::EditChurn,
                    &span,
                    format!("{file} edited {edits} times, {failures} failures between"),
                    edits,
                );
                f.resolved = outcomes.last().is_some_and(|o| !o.failed);
                out.push(f);
            }
            start = end + 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Log {
        rows: Vec<EventRow>,
        line: u64,
        agent: Option<String>,
    }

    impl Log {
        fn new() -> Self {
            Self {
                rows: Vec::new(),
                line: 0,
                agent: None,
            }
        }

        fn row(&mut self, kind: StoredKind, tool: Option<&str>, id: &str, text: &str, err: bool) {
            self.line += 1;
            self.rows.push(EventRow {
                id: i64::try_from(self.line).unwrap(),
                source_path: "/s.jsonl".into(),
                harness: "claude-code".into(),
                session_id: "s1".into(),
                message_uuid: None,
                line: self.line,
                cwd: Some("/work/app".into()),
                kind,
                tool_name: tool.map(str::to_owned),
                tool_id: Some(id.to_owned()),
                is_error: err,
                text: text.into(),
                ts: Some(i64::try_from(self.line).unwrap()),
                sidechain: false,
                agent_id: self.agent.clone(),
            });
        }

        /// A Bash call and its result.
        fn bash(&mut self, cmd: &str, out: &str, failed: bool) -> &mut Self {
            let id = format!("t{}", self.line);
            self.row(
                StoredKind::ToolCall,
                Some("Bash"),
                &id,
                &format!(r#"{{"command":"{cmd}"}}"#),
                false,
            );
            self.row(StoredKind::ToolResult, None, &id, out, failed);
            self
        }

        fn edit(&mut self, file: &str) -> &mut Self {
            let id = format!("t{}", self.line);
            self.row(
                StoredKind::ToolCall,
                Some("Edit"),
                &id,
                &format!(r#"{{"file_path":"{file}"}}"#),
                false,
            );
            self.row(StoredKind::ToolResult, None, &id, "ok", false);
            self
        }
    }

    #[test]
    fn same_failing_command_by_two_agents_is_not_merged() {
        let mut l = Log::new();
        for agent in [None, Some("a1".to_owned()), None, Some("a1".to_owned())] {
            l.agent = agent;
            l.bash("cargo test", "Exit code 1\nerror: boom", true);
        }
        // Two failures each: below the repeat threshold per agent.
        assert!(analyze(&l.rows).is_empty());
        l.agent = Some("a1".into());
        l.bash("cargo test", "Exit code 1\nerror: boom", true);
        let f = analyze(&l.rows);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!((f[0].agent_id.as_deref(), f[0].count), (Some("a1"), 3));
        assert_eq!(f[0].to_json()["agent"], "a1");
    }

    #[test]
    fn main_agent_finding_json_has_no_agent_field() {
        let mut l = Log::new();
        l.bash("x", "Exit code 1\nerror: e", true)
            .bash("x", "Exit code 1\nerror: e", true)
            .bash("x", "Exit code 1\nerror: e", true);
        let f = analyze(&l.rows);
        assert_eq!(f[0].agent_id, None);
        assert!(f[0].to_json().get("agent").is_none());
    }

    fn kinds(f: &[Finding]) -> Vec<FindingKind> {
        f.iter().map(|x| x.kind).collect()
    }

    #[test]
    fn one_failure_fixed_on_retry_is_not_a_loop() {
        let mut l = Log::new();
        l.bash("cargo test", "Exit code 101\nerror: boom", true)
            .bash("cargo test", "ok", false);
        assert!(analyze(&l.rows).is_empty());
    }

    #[test]
    fn same_call_failing_three_times_is_a_repeated_failure() {
        let mut l = Log::new();
        for _ in 0..3 {
            l.bash("make check", "Exit code 2\nclippy: warnings", true);
        }
        let f = analyze(&l.rows);
        assert_eq!(kinds(&f), [FindingKind::RepeatedFailure]);
        assert_eq!(f[0].count, 3);
        assert_eq!(f[0].signature, "Bash: make check");
        assert_eq!(f[0].sample, "clippy: warnings");
        assert!(!f[0].resolved);
        assert_eq!((f[0].first_line, f[0].last_line), (1, 6));
    }

    #[test]
    fn a_later_success_marks_the_loop_resolved() {
        let mut l = Log::new();
        for _ in 0..3 {
            l.bash("make check", "Exit code 2\nbad", true);
        }
        l.bash("make check", "ok", false);
        assert!(analyze(&l.rows)[0].resolved);
    }

    #[test]
    fn varied_calls_with_one_error_are_a_same_error_retry() {
        let mut l = Log::new();
        l.bash(
            "cargo build a",
            "Exit code 1\nerror: linker `cc` not found (pid 11)",
            true,
        )
        .bash(
            "cargo build b",
            "Exit code 1\nerror: linker `cc` not found (pid 22)",
            true,
        )
        .bash(
            "cargo build c",
            "Exit code 1\nerror: linker `cc` not found (pid 33)",
            true,
        );
        let f = analyze(&l.rows);
        assert_eq!(kinds(&f), [FindingKind::SameErrorRetry]);
        assert_eq!(f[0].count, 3);
    }

    #[test]
    fn five_failures_in_a_row_are_a_wasted_stretch() {
        let words = ["alpha", "beta", "gamma", "delta", "omega"];
        let mut l = Log::new();
        for w in words {
            l.bash(
                &format!("cmd {w}"),
                &format!("Exit code 1\nerror {w}"),
                true,
            );
        }
        assert_eq!(kinds(&analyze(&l.rows)), [FindingKind::WastedStretch]);
        let mut short = Log::new();
        for w in &words[..4] {
            short.bash(
                &format!("cmd {w}"),
                &format!("Exit code 1\nerror {w}"),
                true,
            );
        }
        assert!(analyze(&short.rows).is_empty());
    }

    #[test]
    fn a_success_breaks_a_failure_run() {
        let mut l = Log::new();
        for i in 0..4 {
            l.bash(&format!("c{i}"), "Exit code 1\nsame problem", true);
        }
        l.bash("ls", "ok", false);
        l.bash("c9", "Exit code 1\nsame problem", true);
        let f = analyze(&l.rows);
        assert_eq!(kinds(&f), [FindingKind::SameErrorRetry]);
        assert_eq!(f[0].count, 4);
    }

    #[test]
    fn edits_between_failing_runs_are_churn() {
        let mut l = Log::new();
        l.edit("/a/lib.rs")
            .bash("cargo test", "Exit code 101\nfail one", true)
            .edit("/a/lib.rs")
            .bash("cargo test", "Exit code 101\nfail two", true)
            .edit("/a/lib.rs")
            .edit("/a/lib.rs");
        let f = analyze(&l.rows);
        assert_eq!(kinds(&f), [FindingKind::EditChurn]);
        assert_eq!(f[0].count, 4);
        assert!(f[0].resolved);
    }

    #[test]
    fn edits_spread_far_apart_are_not_churn() {
        let mut l = Log::new();
        for _ in 0..5 {
            l.edit("/a/lib.rs");
            for i in 0..14 {
                l.bash(
                    &format!("step {i}"),
                    "Exit code 1\nunrelated hiccup",
                    i % 2 == 0,
                );
            }
        }
        assert!(
            analyze(&l.rows)
                .iter()
                .all(|f| f.kind != FindingKind::EditChurn)
        );
    }

    #[test]
    fn many_edits_without_failures_are_not_churn() {
        let mut l = Log::new();
        for _ in 0..6 {
            l.edit("/a/lib.rs");
        }
        assert!(analyze(&l.rows).is_empty());
    }

    #[test]
    fn results_without_a_matching_call_are_ignored() {
        let mut l = Log::new();
        for _ in 0..4 {
            l.row(StoredKind::ToolResult, None, "orphan", "boom", true);
        }
        assert!(analyze(&l.rows).is_empty());
    }

    #[test]
    fn sessions_are_analyzed_separately() {
        let mut l = Log::new();
        for _ in 0..2 {
            l.bash("make check", "Exit code 2\nbad", true);
        }
        let mut other = Log::new();
        other.bash("make check", "Exit code 2\nbad", true);
        for r in &mut other.rows {
            r.session_id = "s2".into();
            r.id += 100;
        }
        l.rows.extend(other.rows);
        assert!(analyze(&l.rows).is_empty(), "2 + 1 failures never reach 3");
    }
}

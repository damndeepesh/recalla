//! Human and JSON reports for a set of findings.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::Finding;
use crate::pack::one_line;

/// Longest signature or sample printed on one line.
const MAX_LINE: usize = 160;

/// Sessions that contributed at least one finding.
fn session_count(findings: &[Finding]) -> usize {
    findings
        .iter()
        .map(|f| f.session_id.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

/// Plain-text report. Log-derived text goes through [`one_line`], which drops
/// control and invisible characters.
#[must_use]
pub fn text(findings: &[Finding], scope: &str) -> String {
    if findings.is_empty() {
        return format!("diagnose: no stuck patterns found ({scope})\n");
    }
    let mut out = format!(
        "diagnose: {} finding{} in {} session{} ({scope})\n",
        findings.len(),
        plural(findings.len()),
        session_count(findings),
        plural(session_count(findings)),
    );
    for f in findings {
        let state = if f.resolved {
            "resolved later"
        } else {
            "unresolved"
        };
        let source = Path::new(&f.source_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?");
        let session: String = f.session_id.chars().take(8).collect();
        let _ = writeln!(
            out,
            "\n[{}] {} ({}x, {state})\n  {} {session} · {source}:{}-{}",
            f.kind.as_str(),
            one_line(&f.signature, MAX_LINE),
            f.count,
            f.harness,
            f.first_line,
            f.last_line,
        );
        if !f.sample.is_empty() {
            let _ = writeln!(out, "  error: {}", one_line(&f.sample, MAX_LINE));
        }
    }
    out
}

const fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// JSON report for `--json`.
#[must_use]
pub fn json(findings: &[Finding], scope: &str) -> Value {
    json!({
        "scope": scope,
        "sessions": session_count(findings),
        "findings": findings.iter().map(Finding::to_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::FindingKind;

    fn finding() -> Finding {
        Finding {
            kind: FindingKind::RepeatedFailure,
            session_id: "0123456789abcdef".into(),
            agent_id: None,
            harness: "claude-code".into(),
            project: Some("/work/app".into()),
            count: 4,
            signature: "Bash: make check".into(),
            sample: "clippy\u{1b}[31m: warnings".into(),
            first_line: 10,
            last_line: 40,
            source_path: "/home/u/.claude/projects/app/s.jsonl".into(),
            resolved: false,
        }
    }

    #[test]
    fn text_report_shows_evidence_and_strips_control_chars() {
        let t = text(&[finding()], "last 30 days");
        assert!(t.contains("1 finding in 1 session (last 30 days)"), "{t}");
        assert!(t.contains("[repeated_failure] Bash: make check (4x, unresolved)"));
        assert!(t.contains("claude-code 01234567 · s.jsonl:10-40"));
        assert!(t.contains("error: clippy[31m: warnings"));
        assert!(!t.contains('\u{1b}'));
    }

    #[test]
    fn empty_report_says_so() {
        assert_eq!(
            text(&[], "all projects"),
            "diagnose: no stuck patterns found (all projects)\n"
        );
    }

    #[test]
    fn json_report_lists_findings() {
        let v = json(&[finding()], "x");
        assert_eq!(v["sessions"], 1);
        assert_eq!(v["findings"][0]["kind"], "repeated_failure");
        assert_eq!(v["findings"][0]["count"], 4);
    }
}

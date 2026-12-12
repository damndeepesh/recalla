//! `recalla extract --llm`: estimate, consent, run, report (D-033). The only
//! caller is the CLI; hooks, the UI and MCP never start an LLM run.

use std::fmt::Write as _;
use std::io::{BufRead, Write};

use serde_json::json;

use crate::extract::llm::backend::Backend;
use crate::extract::llm::run::{self, LlmReport, Options, Plan};
use crate::store::Store;

/// Exit code for bad usage (refused without consent).
const USAGE: u8 = 2;
/// Exit code when the run ended early because the backend failed.
const STOPPED: u8 = 1;
/// Fixed prompt overhead the `claude` CLI adds to every call.
const CALL_OVERHEAD_TOKENS: u64 = 4_400;

/// What the user asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct Args {
    /// Skip the confirmation prompt (required when not on a terminal).
    pub yes: bool,
    /// Print the estimate and stop.
    pub dry_run: bool,
    pub max_chunks: Option<u64>,
    pub json: bool,
}

/// Runs the whole flow and returns the process exit code.
pub fn execute(
    store: &mut Store,
    args: &Args,
    tty: bool,
    stdin: &mut dyn BufRead,
    backend: &dyn Backend,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let plan = match run::plan(store) {
        Ok(p) => p,
        Err(e) => return fail(err, &format!("error: {e}\n")),
    };
    let estimate = estimate_text(&plan, args.max_chunks, &backend.describe());
    if args.dry_run {
        let text = if args.json {
            format!(
                "{}\n",
                json!({"dry_run": true, "chunks": plan.chunks,
                "events": plan.events, "approx_prompt_tokens": plan.approx_tokens})
            )
        } else {
            estimate
        };
        return write(out, &text, 0);
    }
    if plan.chunks == 0 {
        return write(err, "nothing new to extract with the LLM\n", 0);
    }
    let _ = err.write_all(estimate.as_bytes());
    if !args.yes && !confirmed(tty, stdin, err) {
        return if tty {
            write(err, "cancelled\n", 0)
        } else {
            USAGE
        };
    }
    let opts = Options {
        max_chunks: args.max_chunks,
    };
    match run::run(store, backend, opts) {
        Ok(report) => {
            let code = if report.chunks_failed > 0
                || report
                    .stopped
                    .as_deref()
                    .is_some_and(|s| !s.contains("max-chunks"))
            {
                STOPPED
            } else {
                0
            };
            let text = if args.json {
                format!("{}\n", report_json(&report))
            } else {
                report_text(&report)
            };
            write(out, &text, code)
        }
        Err(e) => fail(err, &format!("error: {e}\n")),
    }
}

fn confirmed(tty: bool, stdin: &mut dyn BufRead, err: &mut dyn Write) -> bool {
    if !tty {
        let _ = writeln!(
            err,
            "error: refusing to call the LLM without --yes (not a terminal)"
        );
        return false;
    }
    let _ = write!(err, "Proceed? [y/N] ");
    let _ = err.flush();
    let mut line = String::new();
    stdin.read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

fn estimate_text(plan: &Plan, max: Option<u64>, source: &str) -> String {
    let calls = max.map_or(plan.chunks, |m| m.min(plan.chunks));
    format!(
        "LLM extraction: {} events in {} chunks ({calls} will run), about {} prompt tokens \
         (+~{CALL_OVERHEAD_TOKENS} per call).\n{source}\n",
        plan.events,
        plan.chunks,
        plan.approx_tokens * calls / plan.chunks.max(1) + calls * CALL_OVERHEAD_TOKENS,
    )
}

fn report_json(r: &LlmReport) -> serde_json::Value {
    json!({
        "chunks_sent": r.chunks_sent,
        "chunks_failed": r.chunks_failed,
        "memories_new": r.memories.memories_new,
        "memories_duplicate": r.memories.memories_duplicate,
        "conflicts_superseded": r.memories.conflicts_superseded,
        "conflicts_flagged": r.memories.conflicts_flagged,
        "rejected": r.proposed_rejected,
        "cost_usd_list_price": r.cost_usd,
        "stopped": r.stopped,
    })
}

fn report_text(r: &LlmReport) -> String {
    let rejected: u64 = r.proposed_rejected.values().sum();
    let mut s = format!(
        "llm        {} chunks sent ({} failed), {} new memories, {} duplicates, {rejected} rejected\n",
        r.chunks_sent,
        r.chunks_failed,
        r.memories.new_total(),
        r.memories.duplicate_total(),
    );
    // A local model reports no cost; only the subscription CLI does.
    if r.cost_usd > 0.0 {
        let _ = writeln!(
            s,
            "cost       ~${:.3} at list price (billed to your subscription's usage, not per call)",
            r.cost_usd
        );
    }
    if let Some(why) = &r.stopped {
        let _ = writeln!(s, "stopped    {why}; rerun to continue");
    }
    s
}

fn write(sink: &mut dyn Write, text: &str, code: u8) -> u8 {
    match sink.write_all(text.as_bytes()).and_then(|()| sink.flush()) {
        Ok(()) => code,
        Err(_) => code.max(STOPPED),
    }
}

fn fail(sink: &mut dyn Write, text: &str) -> u8 {
    write(sink, text, USAGE)
}

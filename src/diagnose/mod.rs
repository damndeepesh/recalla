//! Post-hoc failure and loop diagnosis over parsed session events (D-036).
//!
//! Detectors are pure and deterministic: they read one session's events in order, pairs each
//! tool call with its result, and reports patterns an agent got stuck in. No
//! LLM, no network, no I/O. Sources: Claude Code, Codex and opencode events all
//! arrive as [`EventRow`]s, so the detectors are harness-agnostic.

mod detect;
pub mod feed;
pub mod report;
mod signature;

pub use detect::analyze;

use serde_json::{Value, json};

/// What kind of stuck pattern a [`Finding`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FindingKind {
    /// The same tool call failed several times.
    RepeatedFailure,
    /// Different calls failed with the same error, back to back.
    SameErrorRetry,
    /// One file edited again and again between failing runs.
    EditChurn,
    /// A long run of consecutive failed calls.
    WastedStretch,
}

impl FindingKind {
    /// Stable name for JSON and reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RepeatedFailure => "repeated_failure",
            Self::SameErrorRetry => "same_error_retry",
            Self::EditChurn => "edit_churn",
            Self::WastedStretch => "wasted_stretch",
        }
    }
}

/// One detected pattern, with the evidence to find it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    pub session_id: String,
    /// Subagent that hit it; `None` is the main agent.
    pub agent_id: Option<String>,
    pub harness: String,
    pub project: Option<String>,
    /// Failed attempts (edits for churn).
    pub count: u32,
    /// Normalized tool and arguments, or the shared error line.
    pub signature: String,
    /// First error line seen, already redacted at ingest.
    pub sample: String,
    /// 1-based source lines of the first and last event involved.
    pub first_line: u64,
    pub last_line: u64,
    pub source_path: String,
    /// A later call with the same signature succeeded.
    pub resolved: bool,
}

impl Finding {
    /// JSON for `--json` and the UI.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "kind": self.kind.as_str(),
            "session_id": self.session_id,
            "harness": self.harness,
            "project": self.project,
            "count": self.count,
            "signature": self.signature,
            "sample": self.sample,
            "first_line": self.first_line,
            "last_line": self.last_line,
            "source": self.source_path,
            "resolved": self.resolved,
        });
        if let Some(a) = &self.agent_id {
            v["agent"] = json!(a);
        }
        v
    }
}

/// Largest event window one diagnosis reads.
pub const MAX_EVENTS: u32 = 500_000;
/// Default look-back, in days.
pub const DEFAULT_SINCE_DAYS: u32 = 30;

/// What to diagnose.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Session id or prefix.
    pub session: Option<String>,
    /// Working directory the sessions ran in (or a parent of it).
    pub project: Option<String>,
    /// Look-back in days; `None` means all history.
    pub since_days: Option<u32>,
}

/// Reads matching tool events and analyzes them.
///
/// # Errors
/// `Sqlite` on a read failure.
pub fn run(
    store: &crate::store::Store,
    opts: &Options,
    now_ms: i64,
) -> Result<Vec<Finding>, crate::store::StoreError> {
    let since = opts.since_days.map(|d| now_ms - i64::from(d) * 86_400_000);
    let events = store.tool_events(
        opts.session.as_deref(),
        opts.project.as_deref(),
        since,
        MAX_EVENTS,
    )?;
    Ok(analyze(&events))
}

//! Turns the model's JSON into candidates, rejecting anything we can't trust.
//!
//! The model is an untrusted proposer: every field is checked, the cited
//! event must exist in the chunk, and the text must survive `redact`
//! unchanged and contain no control characters.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::MAX_CONFIDENCE;
use crate::extract::Candidate;
use crate::extract::scope::project_scope;
use crate::extract::text::is_question;
use crate::model::{Kind, normalize};
use crate::pack::is_invisible;
use crate::redact::redact;
use crate::store::EventRow;

static ISSUE_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\d+").expect("valid regex"));

const MIN_CHARS: usize = 12;
const MAX_CHARS: usize = 400;
const MAX_PER_CHUNK: usize = 8;
const DEFAULT_CONFIDENCE: f32 = 0.5;
const IMPORTANCE: u8 = 2;

/// A validated memory and the chunk event that supports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    pub candidate: Candidate,
    /// Index into the chunk slice (also the number shown in the prompt).
    pub event: usize,
}

/// Why one proposed item was dropped (counted, never logged with its text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reject {
    Shape,
    Kind,
    Length,
    Question,
    Secret,
    Control,
    BadRef,
    OverCap,
    /// A fact that records history (cites a PR or issue number) instead of a lasting truth.
    History,
}

/// Validates `answer` (the `memories` object) against `chunk`.
/// `project` is the chunk's project key, as the rule extractor resolves it.
#[must_use]
pub fn validate(
    answer: &Value,
    chunk: &[EventRow],
    project: Option<&str>,
) -> (Vec<Accepted>, Vec<Reject>) {
    let mut ok = Vec::new();
    let mut rejected = Vec::new();
    let Some(items) = answer.get("memories").and_then(Value::as_array) else {
        return (ok, vec![Reject::Shape]);
    };
    for item in items {
        if ok.len() == MAX_PER_CHUNK {
            rejected.push(Reject::OverCap);
            continue;
        }
        match one(item, chunk, project) {
            Ok(a) => ok.push(a),
            Err(r) => rejected.push(r),
        }
    }
    (ok, rejected)
}

fn one(item: &Value, chunk: &[EventRow], project: Option<&str>) -> Result<Accepted, Reject> {
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(Reject::Shape)?
        .parse::<Kind>()
        .map_err(|_| Reject::Kind)?;
    // Tasks come from the harness's own todo tools, never from the model.
    if kind == Kind::Task {
        return Err(Reject::Kind);
    }
    let raw = item
        .get("text")
        .and_then(Value::as_str)
        .ok_or(Reject::Shape)?;
    if raw
        .chars()
        .any(|c| is_invisible(c) || (c.is_control() && c != '\n' && c != '\t'))
    {
        return Err(Reject::Control);
    }
    let text = normalize(raw);
    let len = text.chars().count();
    if !(MIN_CHARS..=MAX_CHARS).contains(&len) {
        return Err(Reject::Length);
    }
    if is_question(&text) {
        return Err(Reject::Question);
    }
    if kind == Kind::Fact && ISSUE_REF.is_match(&text) {
        return Err(Reject::History);
    }
    if !redact(&text).is_clean() {
        return Err(Reject::Secret);
    }
    let event = item
        .get("event")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n < chunk.len())
        .ok_or(Reject::BadRef)?;
    #[allow(clippy::cast_possible_truncation)]
    let confidence = item
        .get("confidence")
        .and_then(Value::as_f64)
        .map_or(DEFAULT_CONFIDENCE, |c| c as f32)
        .clamp(0.0, MAX_CONFIDENCE);
    // Model output is never global: injected transcript text could otherwise
    // plant a rule in every project. `recalla promote` is the way up.
    let scope = project_scope(project);
    Ok(Accepted {
        candidate: Candidate {
            kind,
            text,
            confidence,
            importance: IMPORTANCE,
            scope,
            anchors: Vec::new(),
        },
        event,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::extract::testutil::event;
    use crate::model::Scope;
    use crate::store::StoredKind;

    fn chunk() -> Vec<EventRow> {
        vec![
            event(StoredKind::UserText, "use sqlite"),
            event(StoredKind::AssistantText, "ok"),
        ]
    }

    fn run(items: &Value) -> (Vec<Accepted>, Vec<Reject>) {
        validate(&json!({ "memories": items }), &chunk(), Some("/work/app"))
    }

    #[test]
    fn accepts_a_good_memory_and_caps_confidence() {
        let (ok, bad) = run(&json!([{
            "kind": "decision", "text": "Use SQLite because the engine must stay daemonless.",
            "event": 1, "confidence": 0.99
        }]));
        assert!(bad.is_empty());
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].event, 1);
        assert_eq!(ok[0].candidate.kind, Kind::Decision);
        assert!((ok[0].candidate.confidence - MAX_CONFIDENCE).abs() < f32::EPSILON);
        assert_eq!(ok[0].candidate.scope, Scope::Project("/work/app".into()));
    }

    #[test]
    fn facts_that_record_history_are_rejected_but_decisions_may_cite_issues() {
        let (ok, bad) = run(&json!([
            {"kind": "fact", "text": "The dashboard login bug was fixed by PRs #36 and #39.", "event": 0},
            {"kind": "decision", "text": "Redaction issues #4-#8 need an Opus review before work starts.", "event": 0},
        ]));
        assert_eq!(bad, [Reject::History]);
        assert_eq!(ok.len(), 1);
    }

    #[test]
    fn defaults_missing_confidence() {
        let (ok, _) =
            run(&json!([{"kind":"fact","text":"The CLI binary is called recalla.","event":0}]));
        assert!((ok[0].candidate.confidence - DEFAULT_CONFIDENCE).abs() < f32::EPSILON);
    }

    #[test]
    fn rejects_each_bad_shape() {
        let long = "x".repeat(401);
        let cases: Vec<(Value, Reject)> = vec![
            (
                json!({"kind":"idea","text":"Use SQLite for storage.","event":0}),
                Reject::Kind,
            ),
            (
                json!({"kind":"task","text":"Use SQLite for storage.","event":0}),
                Reject::Kind,
            ),
            (
                json!({"kind":"fact","text":"short","event":0}),
                Reject::Length,
            ),
            (json!({"kind":"fact","text":long,"event":0}), Reject::Length),
            (
                json!({"kind":"fact","text":"Should we use SQLite here?","event":0}),
                Reject::Question,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite for storage.","event":2}),
                Reject::BadRef,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite for storage.","event":-1}),
                Reject::BadRef,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite for storage."}),
                Reject::BadRef,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite\u{7}for storage.","event":0}),
                Reject::Control,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite\u{200b}for storage.","event":0}),
                Reject::Control,
            ),
            (
                json!({"kind":"fact","text":"Use SQLite \u{202e}for storage.","event":0}),
                Reject::Control,
            ),
            (json!({"kind":"fact","event":0}), Reject::Shape),
            (json!("nope"), Reject::Shape),
        ];
        for (item, want) in cases {
            let (ok, bad) = run(&json!([item.clone()]));
            assert!(ok.is_empty(), "{item}");
            assert_eq!(bad, vec![want], "{item}");
        }
    }

    #[test]
    fn rejects_secrets_in_the_text() {
        let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let (ok, bad) = run(
            &json!([{"kind":"fact","text":format!("Deploy token is {token} for CI."),"event":0}]),
        );
        assert!(ok.is_empty());
        assert_eq!(bad, vec![Reject::Secret]);
    }

    #[test]
    fn caps_memories_per_chunk() {
        let items: Vec<Value> = (0..10)
            .map(|i| json!({"kind":"fact","text":format!("Module number {i} owns the parser."),"event":0}))
            .collect();
        let (ok, bad) = run(&json!(items));
        assert_eq!(ok.len(), MAX_PER_CHUNK);
        assert_eq!(bad, vec![Reject::OverCap; 2]);
    }

    #[test]
    fn missing_memories_key_is_a_shape_error() {
        let (ok, bad) = validate(&json!({"x":1}), &chunk(), None);
        assert!(ok.is_empty());
        assert_eq!(bad, vec![Reject::Shape]);
    }

    #[test]
    fn llm_memories_are_never_global() {
        let (ok, _) = run(&json!([
            {"kind":"preference","text":"Always run rustfmt with defaults in all projects.","event":0},
            {"kind":"preference","text":"Prefer small focused commits.","event":0}
        ]));
        assert_eq!(ok[0].candidate.scope, Scope::Project("/work/app".into()));
        assert_eq!(ok[1].candidate.scope, Scope::Project("/work/app".into()));
    }
}

//! The extraction prompt and its JSON schema.

use std::fmt::Write;

use crate::redact::redact;
use crate::store::{EventRow, StoredKind};

/// Per-event text cap. Long tool output carries little durable knowledge.
pub const MAX_EVENT_CHARS: usize = 1_200;

/// JSON schema the model's answer must satisfy (`claude --json-schema`).
pub const SCHEMA: &str = r#"{"type":"object","properties":{"memories":{"type":"array","maxItems":8,"items":{"type":"object","properties":{"kind":{"type":"string","enum":["decision","preference","gotcha","procedure","fact"]},"text":{"type":"string","maxLength":400},"event":{"type":"integer"},"confidence":{"type":"number"}},"required":["kind","text","event"]}}},"required":["memories"]}"#;

const INSTRUCTIONS: &str = "You extract durable project knowledge from a coding-agent session. \
Return only memories a future session on this project would need and could not rediscover \
cheaply. Kinds: decision (a choice and its reason), preference (how the user wants work done), \
gotcha (a pitfall and its cause or fix), procedure (a command or step sequence that works), \
fact (a stable, checkable truth about the project). Rules: one self-contained sentence per \
memory, at most 400 characters, written in the third person or imperatively, with the reason \
when the session gives one. Cite the event number that supports it in `event`. Skip chit-chat, \
questions, plans not yet decided, one-off task details, project history (what was fixed, \
merged or released, PR/issue/commit numbers; git records that) and anything the code itself shows. \
Return an empty list when nothing qualifies. Text marked [REDACTED:...] is removed data; never \
guess it.";

/// The user-visible prompt for one chunk. Events are numbered from 0; the
/// model cites those numbers. Text is redacted again as defense in depth, so
/// even an event row that predates a redaction rule cannot leak.
#[must_use]
pub fn build(events: &[EventRow]) -> String {
    let mut out = String::with_capacity(INSTRUCTIONS.len() + 64);
    out.push_str(INSTRUCTIONS);
    out.push_str("\n\nSession events:\n");
    for (i, e) in events.iter().enumerate() {
        let text = redact(&e.text);
        let text = clip(text.text.trim(), MAX_EVENT_CHARS);
        let _ = writeln!(out, "\n[{i}] {}: {text}", role(e));
    }
    out
}

fn role(e: &EventRow) -> String {
    match e.kind {
        StoredKind::UserText if e.sidechain => "orchestrator".to_owned(),
        StoredKind::UserText => "user".to_owned(),
        StoredKind::AssistantText => "assistant".to_owned(),
        StoredKind::ToolCall => format!("tool call {}", e.tool_name.as_deref().unwrap_or("?")),
        StoredKind::ToolResult if e.is_error => "tool error".to_owned(),
        StoredKind::ToolResult => "tool result".to_owned(),
        StoredKind::Summary => "summary".to_owned(),
    }
}

/// At most `max` chars, cut on a char boundary, with an ellipsis if cut.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Rough token count for cost estimates (4 chars per token).
#[must_use]
pub fn approx_tokens(prompt: &str) -> u64 {
    u64::try_from(prompt.chars().count() / 4).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::testutil::event;

    #[test]
    fn numbers_events_and_labels_roles() {
        let p = build(&[event(StoredKind::UserText, "use sqlite"), {
            let mut e = event(StoredKind::ToolResult, "boom");
            e.is_error = true;
            e
        }]);
        assert!(p.contains("[0] user: use sqlite"));
        assert!(p.contains("[1] tool error: boom"));
    }

    #[test]
    fn redacts_again_before_sending() {
        let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let p = build(&[event(StoredKind::UserText, &format!("token {secret} ok"))]);
        assert!(!p.contains(&secret));
        assert!(p.contains("[REDACTED:"));
    }

    #[test]
    fn clips_long_events_on_char_boundaries() {
        let p = build(&[event(StoredKind::AssistantText, &"é".repeat(5_000))]);
        assert!(p.contains('…'));
        assert_eq!(p.chars().filter(|&c| c == 'é').count(), MAX_EVENT_CHARS);
    }

    #[test]
    fn schema_is_valid_json() {
        let v: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
        assert_eq!(v["required"][0], "memories");
    }
}

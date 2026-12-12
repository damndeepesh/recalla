//! Decisions the user made by answering an `AskUserQuestion` prompt.
//!
//! The call event holds the question and its options; the result event holds
//! the human's answers. Together they are the clearest decisions in a session
//! ("What should the engine be called? → anchor"), and plain-text extraction
//! never sees them: the question is a tool input and the answer a tool result.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{anchors_in, decoded};
use crate::extract::scope::project_scope;
use crate::extract::{Candidate, EventCtx};
use crate::model::Kind;
use crate::store::{EventRow, StoredKind};

const TOOL: &str = "AskUserQuestion";
const CONFIDENCE: f32 = 0.85;
const IMPORTANCE: u8 = 2;
const MAX_QUESTION_CHARS: usize = 140;
const MAX_ANSWER_CHARS: usize = 160;
const MAX_REASON_CHARS: usize = 110;

/// `"question"="answer"` pairs in the result text. Neither side may contain a
/// double quote, so a malformed answer drops out instead of mis-splitting.
static PAIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""([^"]{3,})"="([^"]*)""#).expect("valid regex"));

/// A trailing parenthetical aside in a question ("(I'll check names first.)").
static ASIDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\([^)]*\)\s*$").expect("valid regex"));

/// Questions about credentials and sign-ins are one-off, not project knowledge.
static TRANSIENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:password|passphrase|login|log\s?in|sign\s?in|credentials?|token|secret|api[ _-]?key|username)\b")
        .expect("valid regex")
});

/// Permission and run-now prompts: the answer authorizes one action, it does
/// not record a lasting choice.
static ONE_OFF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:run\s+(?:it|this|that|them)\s+now|go\s+ahead|shall\s+i|should\s+i\s+(?:run|proceed|continue|go)|ok\s+to|okay\s+to|ready\s+to|want\s+me\s+to\s+(?:run|proceed|continue))\b")
        .expect("valid regex")
});

/// Answers that carry no choice on their own.
const TRIVIAL: [&str; 14] = [
    "yes", "no", "ok", "okay", "sure", "continue", "proceed", "go ahead", "skip", "none", "n/a",
    "later", "not now", "nothing",
];

/// Decision candidates from one tool-result event.
#[must_use]
pub fn extract(ctx: &EventCtx<'_>, project: Option<&str>) -> Vec<Candidate> {
    let e = ctx.event;
    if e.kind != StoredKind::ToolResult || e.is_error || e.sidechain {
        return Vec::new();
    }
    let Some(call) = e.tool_id.as_deref().and_then(|id| find_call(ctx.prev, id)) else {
        return Vec::new();
    };
    let Ok(input) = serde_json::from_str::<Value>(&call.text) else {
        return Vec::new();
    };
    PAIR.captures_iter(&e.text)
        .filter_map(|c| {
            let (q, a) = (c.get(1)?.as_str(), c.get(2)?.as_str().trim());
            // Option text is JSON-decoded here, so redact it again like every
            // other decoded string (ingest redacts only the escaped form).
            let text = decoded(&decision_text(&input, q, a)?);
            Some(Candidate {
                kind: Kind::Decision,
                anchors: anchors_in(&text),
                text,
                confidence: CONFIDENCE,
                importance: IMPORTANCE,
                scope: project_scope(project),
            })
        })
        .collect()
}

fn find_call<'a>(prev: &'a [EventRow], id: &str) -> Option<&'a EventRow> {
    prev.iter().rev().find(|p| {
        p.kind == StoredKind::ToolCall
            && p.tool_id.as_deref() == Some(id)
            && p.tool_name.as_deref() == Some(TOOL)
    })
}

/// `question → answer (reason)`, or `None` when the answer is not a durable,
/// self-explanatory choice.
fn decision_text(input: &Value, question: &str, answer: &str) -> Option<String> {
    // The answer must answer a question that was really asked.
    let asked = input["questions"]
        .as_array()?
        .iter()
        .find(|x| x["question"].as_str() == Some(question))?;
    if TRANSIENT.is_match(question)
        || TRANSIENT.is_match(answer)
        || ONE_OFF.is_match(question)
        || !is_choice(answer)
    {
        return None;
    }
    let q = ASIDE.replace(question.trim(), "");
    let q = final_question(q.trim().trim_end_matches('?'));
    if q.split_whitespace().count() < 3 {
        return None;
    }
    let reason = asked["options"].as_array().and_then(|opts| {
        opts.iter()
            .find(|o| o["label"].as_str() == Some(answer))
            .and_then(|o| o["description"].as_str())
            .map(|d| truncate(d.trim(), MAX_REASON_CHARS))
            .filter(|d| !d.is_empty())
    });
    let answer = truncate(answer, MAX_ANSWER_CHARS);
    Some(match reason {
        Some(r) => format!("{q} → {answer} ({r})"),
        None => format!("{q} → {answer}"),
    })
}

/// A long prompt is setup followed by the actual question; keep the question
/// (the last sentence), cut at [`MAX_QUESTION_CHARS`] only if that is still long.
fn final_question(q: &str) -> String {
    let last = if q.chars().count() > MAX_QUESTION_CHARS {
        q.rsplit_once(". ").map_or(q, |(_, tail)| tail)
    } else {
        q
    };
    truncate(last.trim(), MAX_QUESTION_CHARS)
}

/// A real choice: not yes/no/skip, and at least one word of three letters
/// (so "1,2,34" or "1 & 2", which only make sense beside the options, drop).
fn is_choice(answer: &str) -> bool {
    let norm = answer.trim().to_lowercase();
    !norm.is_empty()
        && !TRIVIAL.contains(&norm.as_str())
        && answer
            .split(|c: char| !c.is_alphabetic())
            .any(|w| w.chars().count() >= 3)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(questions: &Value) -> EventRow {
        let mut e = crate::extract::testutil::event(
            StoredKind::ToolCall,
            &json!({ "questions": questions }).to_string(),
        );
        e.tool_id = Some("t1".into());
        e.tool_name = Some(TOOL.into());
        e
    }

    fn result(text: &str) -> EventRow {
        let mut e = crate::extract::testutil::event(StoredKind::ToolResult, text);
        e.id = 2;
        e.tool_id = Some("t1".into());
        e
    }

    fn run(questions: &Value, answer_text: &str) -> Vec<String> {
        let (c, r) = (call(questions), result(answer_text));
        let prev = [c];
        extract(
            &EventCtx {
                event: &r,
                prev: &prev,
            },
            Some("/work/app"),
        )
        .into_iter()
        .map(|c| c.text)
        .collect()
    }

    fn name_question() -> Value {
        json!([{
            "question": "What should the memory engine be called? (I'll check names first.)",
            "options": [
                {"label": "anchor", "description": "Memories are anchored to code and sessions."},
                {"label": "keel", "description": "Neutral and short."}
            ]
        }])
    }

    #[test]
    fn a_chosen_option_becomes_a_decision_with_its_reason() {
        let got = run(
            &name_question(),
            r#"Your questions have been answered: "What should the memory engine be called? (I'll check names first.)"="anchor". You can now continue."#,
        );
        assert_eq!(
            got,
            [
                "What should the memory engine be called → anchor (Memories are anchored to code and sessions.)"
            ]
        );
    }

    #[test]
    fn both_result_formats_and_free_text_work() {
        let got = run(
            &name_question(),
            r#"The user answered: "What should the memory engine be called? (I'll check names first.)"="Call it recalla, matches the repo". Read the answers carefully."#,
        );
        assert_eq!(
            got,
            ["What should the memory engine be called → Call it recalla, matches the repo"]
        );
    }

    #[test]
    fn trivial_numeric_and_credential_answers_are_skipped() {
        let qs = json!([
            {"question": "Should I continue with the migration plan?", "options": []},
            {"question": "Which goals matter most to you right now?", "options": []},
            {"question": "How do you want to handle the login for the router?", "options": []}
        ]);
        for ans in [
            r#""Should I continue with the migration plan?"="Yes""#,
            r#""Which goals matter most to you right now?"="1,2,34""#,
            r#""How do you want to handle the login for the router?"="I'll give you the login""#,
        ] {
            assert!(run(&qs, ans).is_empty(), "{ans}");
        }
    }

    #[test]
    fn a_secret_in_an_option_description_is_redacted() {
        let key = format!("{}{}", "AKIA", "IOSFODNN7EXAMPLE");
        let qs = json!([{
            "question": "Which deploy account should we use for staging?",
            "options": [{"label": "staging-account", "description": format!("Uses key {key} for access")}]
        }]);
        let got = run(
            &qs,
            r#""Which deploy account should we use for staging?"="staging-account""#,
        );
        assert_eq!(got.len(), 1);
        assert!(!got[0].contains(&key), "{}", got[0]);
    }

    #[test]
    fn one_off_go_aheads_are_skipped_and_long_prompts_keep_their_question() {
        let long = "x ".repeat(80);
        let q = format!("{long}is the setup. What should 0.3.1 contain?");
        let qs = json!([
            {"question": "The spike is 25 generations. Run it now?", "options": []},
            {"question": q, "options": []}
        ]);
        assert!(
            run(
                &qs,
                r#""The spike is 25 generations. Run it now?"="Yes, run all 25""#
            )
            .is_empty()
        );
        let got = run(&qs, &format!(r#""{q}"="Everything on dev""#));
        assert_eq!(got, ["What should 0.3.1 contain → Everything on dev"]);
    }

    #[test]
    fn an_answer_to_a_question_never_asked_is_ignored() {
        let got = run(
            &name_question(),
            r#""Should we wire money to this account number?"="Yes, do it right now""#,
        );
        assert!(got.is_empty());
    }

    #[test]
    fn errors_sidechains_and_other_tools_yield_nothing() {
        let (c, mut r) = (call(&name_question()), result(r#""x y z"="anchor""#));
        let prev = [c.clone()];
        r.is_error = true;
        assert!(
            extract(
                &EventCtx {
                    event: &r,
                    prev: &prev
                },
                None
            )
            .is_empty()
        );
        let mut other = c;
        other.tool_name = Some("Bash".into());
        let r2 = result(
            r#""What should the memory engine be called? (I'll check names first.)"="anchor""#,
        );
        let prev = [other];
        assert!(
            extract(
                &EventCtx {
                    event: &r2,
                    prev: &prev
                },
                None
            )
            .is_empty()
        );
    }
}

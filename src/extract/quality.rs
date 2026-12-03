//! Quality gate for rule-extracted decisions and preferences (D-035).
//!
//! The rules match phrasing, not usefulness, so conversational fragments
//! ("switched to sonnet now continue"), references the pack cannot resolve
//! ("Going with option 1"), pasted skill arguments and the assistant's own
//! narration all look like decisions. This module rejects those. It is pure and
//! deterministic; documents written as decision records bypass it.

use std::sync::LazyLock;

use regex::Regex;

use super::Candidate;
use crate::model::Kind;
use crate::store::StoredKind;

/// Switching models or "now continue" is session workflow, not project knowledge.
static CHATTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bnow\s+continue\b|\bcontinue\s+(?:now|please)\b|\b(?:switch(?:ed|ing)?|swap(?:ped)?|move[ds]?)\s+(?:back\s+)?to\s+(?:sonnet|opus|haiku|fable)\b|\bmodel\s+(?:switch|switched)\b|\bswitched?\s+the\s+model\b|/model\b",
    )
    .expect("valid regex")
});

/// A choice named only by its position in a list the pack cannot show.
static OPTION_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\boption\s+(?:\d+|[a-d])\b|\b(?:the\s+)?(?:first|second|third|former|latter)\s+(?:one|option)\b")
        .expect("valid regex")
});

/// A deictic opener ("This is the one with...") that only makes sense in place.
static DEICTIC_OPENER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:this|that|it|these|those)\s*(?:is|was|are|were|'s|\u{2019}s)\b")
        .expect("valid regex")
});

/// A stated reason, so a lone assistant sentence still explains itself.
static REASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:because|since|so\s+that|in\s+order\s+to|instead\s+of|rather\s+than|otherwise|so\s+we\s+(?:can|don['\u{2019}]t)|which\s+(?:means|lets|keeps|avoids))\b",
    )
    .expect("valid regex")
});

/// A sentence that opens with a reason for the one before it.
static REASON_OPENER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:because|since|so\s+that|otherwise|the\s+reason|that\s+way|this\s+way)\b")
        .expect("valid regex")
});

/// An opener that points back at a conversation the pack does not carry.
static CONTEXT_OPENER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:in\s+(?:that|this|which)\s+case|that\s+said|as\s+(?:discussed|above|mentioned))\b")
        .expect("valid regex")
});

/// Deictic sentences longer than this carry enough on their own.
const DEICTIC_MAX_WORDS: usize = 14;

/// True when `text` states a reason for the choice.
#[must_use]
pub fn has_reason(text: &str) -> bool {
    REASON.is_match(text)
}

/// True when `sentence` opens with a reason for the sentence before it.
#[must_use]
pub fn is_reason_opener(sentence: &str) -> bool {
    REASON_OPENER.is_match(sentence)
}

/// Whether to keep a rule candidate extracted from an event of `source`.
/// Decisions and preferences only; other kinds and tool-call candidates
/// (decision records in `DESIGN_DECISIONS.md`) always pass.
#[must_use]
pub fn keep(c: &Candidate, source: StoredKind) -> bool {
    if !matches!(c.kind, Kind::Decision | Kind::Preference) || source == StoredKind::ToolCall {
        return true;
    }
    let anchored = !c.anchors.is_empty() || c.text.contains('`');
    if CHATTER.is_match(&c.text) || CONTEXT_OPENER.is_match(c.text.trim()) {
        return false;
    }
    if !anchored && OPTION_REF.is_match(&c.text) {
        return false;
    }
    if !anchored
        && DEICTIC_OPENER.is_match(c.text.trim())
        && c.text.split_whitespace().count() <= DEICTIC_MAX_WORDS
    {
        return false;
    }
    // The assistant narrates its own moves; keep only what explains itself.
    let narration = source == StoredKind::AssistantText
        && c.kind == Kind::Decision
        && !anchored
        && !has_reason(&c.text);
    !narration
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Scope;

    fn cand(kind: Kind, text: &str) -> Candidate {
        Candidate {
            kind,
            text: text.into(),
            confidence: 0.8,
            importance: 2,
            scope: Scope::Global,
            anchors: Vec::new(),
        }
    }

    fn user(kind: Kind, text: &str) -> bool {
        keep(&cand(kind, text), StoredKind::UserText)
    }

    #[test]
    fn workflow_chatter_is_dropped() {
        assert!(!user(Kind::Decision, "switched to sonnet now continue"));
        assert!(!user(
            Kind::Decision,
            "Redaction needs the model switched to Opus first."
        ));
        assert!(!user(Kind::Decision, "Please use /model to move to Haiku."));
    }

    #[test]
    fn openers_that_point_back_are_dropped_even_when_anchored() {
        let mut c = cand(
            Kind::Decision,
            "In that case I switch to the fallback in src/pack.rs for now.",
        );
        c.anchors = vec![crate::model::Anchor::new(String::from("src/pack.rs"))];
        assert!(!keep(&c, StoredKind::AssistantText));
    }

    #[test]
    fn unresolvable_references_are_dropped_unless_anchored() {
        assert!(!user(
            Kind::Decision,
            "Going with option 1: a public repo plus a PR."
        ));
        let mut c = cand(
            Kind::Decision,
            "Going with option 2 in src/pack.rs for ranking.",
        );
        c.anchors = vec![crate::model::Anchor::new(String::from("src/pack.rs"))];
        assert!(keep(&c, StoredKind::UserText));
    }

    #[test]
    fn short_deictic_openers_are_dropped_long_ones_kept() {
        assert!(!user(
            Kind::Preference,
            "This is the one with existing momentum, so don't start from zero."
        ));
        assert!(user(
            Kind::Preference,
            "This is a Rust workspace with three crates, so never add a dependency without a design note entry first."
        ));
    }

    #[test]
    fn assistant_decisions_need_a_reason_or_an_anchor() {
        let narr = cand(Kind::Decision, "I'm going with the simpler layout for now.");
        assert!(!keep(&narr, StoredKind::AssistantText));
        let reasoned = cand(
            Kind::Decision,
            "We chose SQLite over Postgres because the tool must run offline.",
        );
        assert!(keep(&reasoned, StoredKind::AssistantText));
        assert!(keep(&narr, StoredKind::UserText));
    }

    #[test]
    fn decision_records_and_other_kinds_bypass_the_gate() {
        let adr = cand(Kind::Decision, "This is option 1: SQLite.");
        assert!(keep(&adr, StoredKind::ToolCall));
        assert!(keep(
            &cand(Kind::Fact, "switched to sonnet now continue"),
            StoredKind::UserText
        ));
    }

    #[test]
    fn reason_openers() {
        assert!(is_reason_opener("Because static musl builds must work."));
        assert!(is_reason_opener("The reason is CI."));
        assert!(!is_reason_opener("We use rustls."));
    }
}

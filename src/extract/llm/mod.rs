//! Opt-in LLM extraction (D-033). The rule-based extractor stays the offline
//! default; this module only asks a [`Backend`] to propose memories from
//! events that are already redacted, then validates every answer.
//!
//! `prompt` renders a chunk of events, `validate` turns the model's JSON into
//! [`Candidate`](super::Candidate)s that cite a real event of the chunk.

pub mod backend;
pub mod local;
pub mod prompt;
pub mod run;
pub mod validate;

/// Bump when the prompt or schema changes, so a checkpoint made with an older
/// one is not mistaken for current work.
pub const PROMPT_VERSION: u32 = 2;

/// Confidence ceiling for LLM memories until a human confirms them.
pub const MAX_CONFIDENCE: f32 = 0.6;

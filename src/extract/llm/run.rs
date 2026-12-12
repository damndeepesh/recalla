//! Resumable LLM extraction over stored events: chunk, ask the backend,
//! validate, store through the same path as the rules, checkpoint per chunk.

use std::collections::BTreeMap;

use super::PROMPT_VERSION;
use super::backend::{Backend, BackendError};
use super::prompt::{self, MAX_EVENT_CHARS};
use super::validate::{self, Reject};
use crate::extract::pipeline::{Mode, Report, RuleIndex, Trust, store_candidate};
use crate::extract::scope::project_key;
use crate::store::{EventRow, Insert, Store, StoreError, StoredKind};

/// Rendered size at which a chunk is closed (about 6k tokens, so the fixed
/// per-call overhead is amortized).
const CHUNK_CHARS: usize = 24_000;
/// Chunks with less text than this are skipped: nothing worth a call.
const MIN_CHUNK_CHARS: usize = 600;
/// Events read per store query.
const BATCH: u32 = 1000;
/// Tag written to the provenance of memories this module creates.
pub const EXTRACTOR_TAG: &str = "llm";

/// A run of consecutive events of one session, ready for one backend call.
#[derive(Debug)]
pub struct Chunk {
    /// Only the kinds worth showing the model.
    pub events: Vec<EventRow>,
    /// Last event id covered, kept or not: the checkpoint after this chunk.
    pub last_id: i64,
}

impl Chunk {
    fn worth_sending(&self) -> bool {
        let chars: usize = self.events.iter().map(rendered_len).sum();
        chars >= MIN_CHUNK_CHARS
            && self
                .events
                .iter()
                .any(|e| e.kind == StoredKind::UserText && !e.sidechain)
    }
}

fn rendered_len(e: &EventRow) -> usize {
    e.text.chars().count().min(MAX_EVENT_CHARS)
}

fn shown(e: &EventRow) -> bool {
    match e.kind {
        StoredKind::UserText => !e.sidechain,
        StoredKind::AssistantText | StoredKind::Summary => true,
        StoredKind::ToolResult => e.is_error,
        StoredKind::ToolCall => false,
    }
}

/// Calls `f` with each chunk after `from_id`, in event order, until it
/// returns `Ok(false)` or the events run out.
fn for_each_chunk(
    store: &mut Store,
    from_id: i64,
    mut f: impl FnMut(&mut Store, Chunk) -> Result<bool, StoreError>,
) -> Result<(), StoreError> {
    let mut last = from_id;
    let mut cur: Option<(String, Chunk, usize)> = None;
    loop {
        let batch = store.events_after(last, BATCH)?;
        let Some(tail) = batch.last() else { break };
        last = tail.id;
        for e in batch {
            let boundary = cur
                .as_ref()
                .is_some_and(|(sid, _, size)| *sid != e.session_id || *size >= CHUNK_CHARS);
            if boundary
                && let Some((_, chunk, _)) = cur.take()
                && !f(store, chunk)?
            {
                return Ok(());
            }
            let (_, chunk, size) = cur.get_or_insert_with(|| {
                (
                    e.session_id.clone(),
                    Chunk {
                        events: Vec::new(),
                        last_id: e.id,
                    },
                    0,
                )
            });
            chunk.last_id = e.id;
            if shown(&e) {
                *size += rendered_len(&e);
                chunk.events.push(e);
            }
        }
    }
    if let Some((_, chunk, _)) = cur {
        f(store, chunk)?;
    }
    Ok(())
}

/// Consecutive failed calls after which a run gives up.
const MAX_FAILURE_STREAK: u32 = 3;

/// Where a run would start: the checkpoint, or 0 after a prompt change.
fn start_id(store: &Store) -> Result<i64, StoreError> {
    let (last, version) = store.llm_checkpoint()?;
    Ok(if version < PROMPT_VERSION { 0 } else { last })
}

/// What a run would cost, without calling anything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Plan {
    pub chunks: u64,
    pub events: u64,
    /// Rough prompt tokens summed over chunks (the CLI adds ~4k per call).
    pub approx_tokens: u64,
}

/// Counts the chunks a run would send.
///
/// # Errors
/// Any store failure.
pub fn plan(store: &mut Store) -> Result<Plan, StoreError> {
    let mut plan = Plan::default();
    let from = start_id(store)?;
    for_each_chunk(store, from, |_, chunk| {
        if chunk.worth_sending() {
            plan.chunks += 1;
            plan.events += chunk.events.len() as u64;
            plan.approx_tokens += prompt::approx_tokens(&prompt::build(&chunk.events));
        }
        Ok(true)
    })?;
    Ok(plan)
}

/// Run limits.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Stop after this many backend calls.
    pub max_chunks: Option<u64>,
}

/// Outcome of one run (partial when `stopped` is set).
#[derive(Debug, Clone, Default)]
pub struct LlmReport {
    pub chunks_sent: u64,
    pub chunks_failed: u64,
    pub proposed_rejected: BTreeMap<String, u64>,
    pub cost_usd: f64,
    /// Memory counts and conflict handling, as in a rules run.
    pub memories: Report,
    /// Why the run ended early (usage limit, CLI missing, `--max-chunks`).
    pub stopped: Option<String>,
}

/// Sends every pending chunk to `backend` and stores what validates.
///
/// A fatal backend error (usage limit, CLI missing) ends the run cleanly with
/// `stopped` set; the checkpoint is after the last finished chunk, so a rerun
/// continues. Other failures count the chunk and freeze the checkpoint before
/// it (a rerun retries it); three in a row end the run.
///
/// # Errors
/// Any store failure.
pub fn run(
    store: &mut Store,
    backend: &dyn Backend,
    opts: Options,
) -> Result<LlmReport, StoreError> {
    let mut report = LlmReport::default();
    let mut rules = RuleIndex::load(store)?;
    let from = start_id(store)?;
    // Calls made (failed ones count toward --max-chunks) and failures in a
    // row. After a failed chunk the checkpoint stays put, so a rerun retries
    // it; later chunks that succeed are deduplicated if sent again.
    let (mut attempts, mut streak, mut frozen) = (0_u64, 0_u32, false);
    for_each_chunk(store, from, |store, chunk| {
        if chunk.worth_sending() {
            if opts.max_chunks.is_some_and(|m| attempts >= m) {
                report.stopped = Some("reached --max-chunks".to_owned());
                return Ok(false);
            }
            attempts += 1;
            match backend.complete(&prompt::build(&chunk.events)) {
                Ok(done) => {
                    streak = 0;
                    report.chunks_sent += 1;
                    report.cost_usd += done.cost_usd;
                    store_chunk(store, &chunk, &done.answer, &mut rules, &mut report)?;
                }
                Err(e) if e.is_fatal() => {
                    report.stopped = Some(e.to_string());
                    return Ok(false);
                }
                Err(e) => {
                    log_failure(&e);
                    report.chunks_failed += 1;
                    frozen = true;
                    streak += 1;
                    if streak >= MAX_FAILURE_STREAK {
                        report.stopped = Some(format!(
                            "{MAX_FAILURE_STREAK} chunks in a row failed (last: {e}); rerun to retry"
                        ));
                        return Ok(false);
                    }
                }
            }
        }
        if !frozen {
            store.set_llm_checkpoint(chunk.last_id, PROMPT_VERSION)?;
        }
        Ok(true)
    })?;
    Ok(report)
}

fn log_failure(e: &BackendError) {
    eprintln!("warning: skipped one chunk: {e}");
}

fn store_chunk(
    store: &mut Store,
    chunk: &Chunk,
    answer: &serde_json::Value,
    rules: &mut RuleIndex,
    report: &mut LlmReport,
) -> Result<(), StoreError> {
    let cwd = chunk.events.iter().find_map(|e| e.cwd.as_deref());
    let project = cwd.map(project_key);
    let (accepted, rejected) = validate::validate(answer, &chunk.events, project.as_deref());
    for r in rejected {
        *report.proposed_rejected.entry(reject_name(r)).or_default() += 1;
    }
    for a in accepted {
        let event = &chunk.events[a.event];
        let outcome = store_candidate(
            store,
            event,
            &[],
            a.candidate,
            Mode {
                restoring: false,
                trust: Trust::Untrusted,
            },
            rules,
            &mut report.memories,
        )?;
        if let Insert::Inserted(uid) = &outcome {
            store.tag_extractor(uid, EXTRACTOR_TAG)?;
        }
    }
    Ok(())
}

fn reject_name(r: Reject) -> String {
    format!("{r:?}").to_lowercase()
}

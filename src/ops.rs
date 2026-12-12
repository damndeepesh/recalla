//! Operations shared by the CLI and the MCP server: building a pack,
//! explaining a memory, opening the store. Output is plain text; each
//! front end decides how to print it.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use thiserror::Error;

use crate::anchor;
use crate::extract::conflict::{Analyzed, detect};
use crate::model::{Kind, Memory, NewMemory, Origin, Provenance, Scope, Status};
use crate::pack;
use crate::paths;
use crate::redact::redact;
use crate::store::{DEFAULT_BUSY, Filter, NewInjection, Store, StoreError, Via};

#[derive(Clone)]
pub struct PackArgs {
    pub budget: usize,
    pub project: Option<String>,
    pub query: Option<String>,
    pub no_log: bool,
    pub via: Via,
    /// Harness session receiving the pack (hook only).
    pub session_id: Option<String>,
}

/// Builds the pack and, unless disabled, records it in the ledger. Nothing
/// is recorded when nothing was injected.
///
/// # Errors
/// A message naming the failure (missing DB, SQLite error, bad id).
pub fn pack_for(data_dir: &Path, args: &PackArgs) -> Result<pack::Pack, String> {
    pack_with(&mut open_existing(data_dir)?, args)
}

/// [`pack_for`] over an already-open store.
///
/// # Errors
/// A message naming the failure (SQLite error).
pub fn pack_with(store: &mut Store, args: &PackArgs) -> Result<pack::Pack, String> {
    pack_with_baseline(store, args).map(|(pack, _)| pack)
}

/// What a pack was chosen from: every active memory in scope.
#[derive(Debug, Clone, Copy)]
pub struct Baseline {
    pub candidate_count: usize,
    /// Tokens had every candidate been injected.
    pub candidate_tokens: usize,
}

/// [`pack_with`] that also reports the baseline the pack saves against.
///
/// # Errors
/// A message naming the failure (SQLite error).
pub fn pack_with_baseline(
    store: &mut Store,
    args: &PackArgs,
) -> Result<(pack::Pack, Baseline), String> {
    let project = args.project.as_deref();
    if let Some(key) = project.filter(|k| anchor::project_dir(k).is_some()) {
        anchor::check(store, key, Some(PACK_CHECK_BUDGET)).map_err(|e| e.to_string())?;
    }
    let (built, baseline) = build_pack(store, args)?;
    if !args.no_log && !built.included_uids.is_empty() {
        store
            .record_injection(&NewInjection {
                session_id: args.session_id.as_deref(),
                pack_text: Some(&built.markdown),
                candidate_count: Some(baseline.candidate_count),
                candidate_tokens: Some(baseline.candidate_tokens),
                ..NewInjection::new(
                    project,
                    args.budget,
                    built.est_tokens,
                    &built.included_uids,
                    args.via,
                )
            })
            .map_err(|e| e.to_string())?;
    }
    Ok((built, baseline))
}

/// A side-effect free pack: no staleness check (which writes) and no ledger
/// entry, whatever `args.no_log` says. Works on a read-only store. Memories
/// show the freshness the last real pack or `recalla check` stored.
///
/// # Errors
/// A message naming the failure (SQLite error).
pub fn pack_preview(store: &Store, args: &PackArgs) -> Result<(pack::Pack, Baseline), String> {
    build_pack(store, args)
}

fn build_pack(store: &Store, args: &PackArgs) -> Result<(pack::Pack, Baseline), String> {
    let project = args.project.as_deref();
    let memories = store
        .memories_for_project(project, &[Status::Active, Status::NeedsReverify])
        .map_err(|e| e.to_string())?;
    let (memories, boosts) = match args.query.as_deref() {
        Some(q) => {
            let hits = store
                .search_any(q, &Filter::default(), SEARCH_LIMIT)
                .map_err(|e| e.to_string())?;
            let scored: Vec<_> = hits.into_iter().map(|h| (h.memory.uid, h.score)).collect();
            let files = files_anchored(store, project, q)?;
            pack::focus(&memories, &scored, &files)
        }
        None => (memories, HashMap::new()),
    };
    let baseline = Baseline {
        candidate_count: memories.len(),
        candidate_tokens: pack::unbounded_tokens(&memories),
    };
    let memories = match project {
        Some(root) => pack::drop_documented(memories, &project_docs(Path::new(root))),
        None => memories,
    };
    let label = project.map_or("global", |p| {
        Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p)
    });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let built = pack::build(&memories, args.budget, label, &boosts, now);
    Ok((built, baseline))
}

/// Instruction files the agent loads on its own, concatenated. Missing or
/// unreadable files count as empty: a pack never fails over them.
const DOC_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md"];
/// Per-file read cap; instruction files are small, a huge one is not one.
const DOC_MAX_BYTES: u64 = 64 * 1024;

fn project_docs(root: &Path) -> String {
    use std::io::Read;
    let mut out = String::new();
    for name in DOC_FILES {
        let Ok(file) = std::fs::File::open(root.join(name)) else {
            continue;
        };
        let mut buf = String::new();
        if file.take(DOC_MAX_BYTES).read_to_string(&mut buf).is_ok() {
            out.push_str(&buf);
            out.push('\n');
        }
    }
    out
}

/// Time the staleness check may take before a pack is built.
pub const PACK_CHECK_BUDGET: Duration = Duration::from_millis(50);
/// Confidence floor a confirmed memory gets.
pub const CONFIRMED_CONFIDENCE: f32 = 0.9;

/// Confidence of a memory an agent saved through MCP `remember`. Below
/// [`CONFIRMED_CONFIDENCE`] on purpose: an agent may be prompt-injected, so
/// its memory decays like any unconfirmed one and is labelled `(agent)` in
/// the pack until a human runs `confirm`.
pub const AGENT_CONFIDENCE: f32 = 0.7;

/// Confirms a memory: re-anchors it against the code as it is now (from its
/// text and existing anchor paths), clears stale reasons, sets it active and
/// raises its confidence to at least [`CONFIRMED_CONFIDENCE`]. Returns how
/// many anchors it has afterwards. Global memories have no code to anchor.
///
/// # Errors
/// A message naming the failure (unknown id, SQLite error).
pub fn confirm(store: &mut Store, uid: &str) -> Result<usize, String> {
    let m = store
        .get(uid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No memory matches {uid}"))?;
    let root = match &m.scope {
        Scope::Project(k) | Scope::Module { project: k, .. } => anchor::project_dir(k),
        Scope::Global => None,
    };
    let anchors = if let Some(root) = root {
        // Path-only anchors stay path anchors; symbol anchors came from a
        // symbol match (often a session-window file), so re-resolve those as
        // symbol-only and never degrade them to a whole-file anchor.
        let (sym, plain): (Vec<_>, Vec<_>) = m.anchors.iter().partition(|a| a.symbol.is_some());
        let paths: Vec<String> = plain.iter().map(|a| a.path.clone()).collect();
        let symbol_only: Vec<String> = sym.iter().map(|a| a.path.clone()).collect();
        let fresh = anchor::resolve_with(&m.text, &paths, &symbol_only, root);
        store
            .replace_anchors(uid, &fresh)
            .map_err(|e| e.to_string())?;
        fresh.len()
    } else {
        store.clear_stale(uid).map_err(|e| e.to_string())?;
        m.anchors.len()
    };
    store
        .set_status(uid, Status::Active)
        .map_err(|e| e.to_string())?;
    store
        .set_confidence(uid, m.confidence.max(CONFIRMED_CONFIDENCE))
        .map_err(|e| e.to_string())?;
    Ok(anchors)
}

/// Best-matching memories considered for a `--query` boost.
const SEARCH_LIMIT: usize = 50;

/// Uids of memories anchored to a file the query names (`src/a.rs`, ...).
fn files_anchored(
    store: &Store,
    project: Option<&str>,
    query: &str,
) -> Result<std::collections::HashSet<String>, String> {
    let paths = crate::extract::text::path_tokens(query);
    let Some(project) = project.filter(|_| !paths.is_empty()) else {
        return Ok(std::collections::HashSet::new());
    };
    let rows = store
        .anchors_for_project(project)
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|(_, _, a, _)| paths.iter().any(|p| p == &a.path))
        .map(|(uid, ..)| uid)
        .collect())
}

/// Outcome of [`why`].
pub enum Why {
    Found(String),
    /// Candidate list for stderr.
    Ambiguous(String),
    Missing(String),
}

/// Longest source-event excerpt `why` prints.
const EVENT_CHARS: usize = 300;

/// A provenance row, its source file name and the event text it points at.
type ProvRow<'a> = (&'a Provenance, Option<String>, Vec<String>);

/// Each provenance row with its source file name and the event text it points at.
fn provenance_rows<'a>(
    store: &Store,
    m: &'a Memory,
    sources: bool,
) -> Result<Vec<ProvRow<'a>>, String> {
    let mut prov = Vec::new();
    for p in &m.provenance {
        let events = match (&p.source_path, p.line) {
            (Some(path), Some(line)) if sources => {
                store.event_text_at(path, line).map_err(|e| e.to_string())?
            }
            _ => Vec::new(),
        };
        let file = p.source_path.as_deref().filter(|_| sources).map(|s| {
            clean(
                &Path::new(s)
                    .file_name()
                    .map_or_else(|| s.to_owned(), |n| n.to_string_lossy().into_owned()),
            )
        });
        prov.push((p, file, events));
    }
    Ok(prov)
}

/// What a team provenance entry shows: who shared it, when, for which repo.
struct TeamInfo {
    author: String,
    shared: String,
    project: Option<String>,
}

impl TeamInfo {
    fn line(&self) -> String {
        format!(
            "  team: shared by {} on {} (project {})",
            self.author,
            self.shared,
            self.project.as_deref().unwrap_or("unknown")
        )
    }
}

/// One [`TeamInfo`] per `team` provenance entry of `m`, in order.
fn team_infos(store: &Store, m: &Memory) -> Result<Vec<TeamInfo>, String> {
    let project = match &m.scope {
        Scope::Project(key) | Scope::Module { project: key, .. } => key
            .strip_prefix(crate::team::DORMANT_PREFIX)
            .map(str::to_owned)
            .or_else(|| crate::team::portable_id(Path::new(key))),
        Scope::Global => None,
    };
    Ok(store
        .team_entries(&m.uid)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(author, at)| TeamInfo {
            author: clean(&author),
            shared: crate::harness::format_rfc3339_ms(at).map_or_else(
                || "unknown date".to_owned(),
                |d| d.chars().take(10).collect(),
            ),
            project: project.as_deref().map(clean),
        })
        .collect())
}

/// Provenance text for a memory id prefix (`json` selects the format).
///
/// # Errors
/// A message naming the failure (missing DB, SQLite error, bad id).
/// `sources`: include source file names and transcript excerpts. MCP passes
/// false for Global memories, whose sources may be another project's sessions.
pub fn why(store: &Store, id: &str, json: bool, sources: bool) -> Result<Why, String> {
    let mut found = store
        .memories_by_uid_prefix(id)
        .map_err(|e| e.to_string())?;
    let m = match found.len() {
        0 => return Ok(Why::Missing(clean(id))),
        1 => found.remove(0),
        _ => {
            let list = found
                .iter()
                .map(|m| {
                    let (uid, text) = (prefix(&m.uid, 12), truncate_chars(&m.text, 80));
                    format!("  {uid}  {}  {text}", m.kind)
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(Why::Ambiguous(format!(
                "error: {id} matches {} memories; use a longer prefix:\n{list}\n",
                found.len()
            )));
        }
    };
    let prov = provenance_rows(store, &m, sources)?;
    let rels = relation_lines(store, &m)?;
    let extractor = store.memory_extractor(&m.uid).map_err(|e| e.to_string())?;
    let mut team = team_infos(store, &m)?.into_iter();
    if json {
        return Ok(Why::Found(format!(
            "{}\n",
            json!({
                "relations": rels.iter().map(|l| json!({"relation": l.0, "other": l.1, "reason": l.2})).collect::<Vec<_>>(),
                "uid": clean(&m.uid), "kind": m.kind.to_string(),
                "text": truncate_chars(&m.text, 2000),
                "scope": clean(&m.scope.to_string()), "confidence": m.confidence,
                "seen_count": m.seen_count, "status": m.status.to_string(),
                "extractor": extractor,
                "provenance": prov.iter().map(|(p, file, events)| json!({
                    "origin": p.origin.to_string(),
                    "harness": p.harness.as_deref().map(clean).filter(|_| p.origin != Origin::Team),
                    "team": (p.origin == Origin::Team).then(|| team.next()).flatten().map(|t| json!({
                        "author": t.author, "shared_at": t.shared, "project": t.project,
                    })),
                    "session": p.session_id.as_deref().map(|s| prefix(s, 8)),
                    "source_file": file, "line": p.line,
                    "events": events.iter().map(|e| truncate_chars(e, EVENT_CHARS)).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "anchors": m.anchors.iter().map(|a| json!({
                    "path": clean(&a.path), "symbol": a.symbol.as_deref().map(clean),
                })).collect::<Vec<_>>(),
            })
        )));
    }
    let mut lines = vec![
        format!("{}  {}  {}", clean(&m.uid), m.kind, m.status),
        format!("  {}", truncate_chars(&m.text, 1000)),
        format!(
            "  scope {}  confidence {:.2}  seen {}",
            clean(&m.scope.to_string().replace('\u{1f}', " > ")),
            m.confidence,
            m.seen_count
        ),
    ];
    if extractor == "llm" {
        lines.push(
            "  extracted by the LLM extractor; unconfirmed until you `recalla confirm` it"
                .to_owned(),
        );
    }
    lines.push("provenance".to_owned());
    for (p, file, events) in &prov {
        if p.origin == Origin::Team {
            if let Some(t) = team.next() {
                lines.push(t.line());
                continue;
            }
        }
        let line = p.line.map_or_else(|| "?".to_owned(), |l| l.to_string());
        lines.push(format!(
            "  {} {} {} line {line} ({})",
            clean(p.harness.as_deref().unwrap_or("-")),
            prefix(p.session_id.as_deref().unwrap_or("-"), 8),
            file.as_deref().unwrap_or("-"),
            p.origin
        ));
        lines.extend(
            events
                .iter()
                .map(|e| format!("    > {}", truncate_chars(e, EVENT_CHARS))),
        );
    }
    lines.extend(relation_text(&rels));
    if !m.anchors.is_empty() {
        lines.push("anchors".to_owned());
        lines.extend(m.anchors.iter().map(|a| match &a.symbol {
            Some(sym) => format!("  {} ({})", clean(&a.path), clean(sym)),
            None => format!("  {}", clean(&a.path)),
        }));
    }
    Ok(Why::Found(lines.join("\n") + "\n"))
}

/// Moves a memory to another scope (promote to global, or pin to a project):
/// stores it in `target`, supersedes the original with it, and returns the
/// new uid. The uid is a function of scope, so this is a new memory (D-004).
/// Anchors are not carried over: they are relative to the old project.
/// Undo by archiving the new memory and `confirm`ing the original.
///
/// # Errors
/// A message when the memory is missing, is not live, is a task, or is
/// already in `target`.
pub fn promote(store: &mut Store, uid: &str, target: &Scope) -> Result<String, String> {
    let m = store
        .get(uid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No memory matches {uid}"))?;
    if !matches!(m.status, Status::Active | Status::NeedsReverify) {
        return Err(format!(
            "memory is {}; only live memories can move",
            m.status
        ));
    }
    if m.kind == Kind::Task {
        return Err("tasks are tied to one piece of work and cannot be promoted".to_owned());
    }
    if &m.scope == target {
        return Err("memory is already in that scope".to_owned());
    }
    let new = NewMemory {
        kind: m.kind,
        text: m.text.clone(),
        scope: target.clone(),
        confidence: m.confidence,
        importance: m.importance,
    };
    let prov = m
        .provenance
        .first()
        .cloned()
        .unwrap_or_else(|| Provenance::new(Origin::Remember));
    let moved = store.insert(&new, &prov).map_err(|e| e.to_string())?;
    store
        .supersede(&m.uid, moved.uid())
        .map_err(|e| e.to_string())?;
    Ok(moved.uid().to_owned())
}

/// Longest memory text an edit may carry (same cap as `remember`).
pub const MAX_EDIT_CHARS: usize = 1000;

/// Replaces a memory's text: the redacted new text is stored as a confirmed
/// memory in the same kind and scope, and supersedes the original. Returns
/// the new uid. Anchors are re-resolved from the new text when it has a
/// project; the original stays in history.
///
/// # Errors
/// A message when the memory is missing or not live, the text is empty,
/// too long or unchanged, or the store fails.
pub fn edit(store: &mut Store, uid: &str, text: &str) -> Result<String, String> {
    let m = store
        .get(uid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("No memory matches {uid}"))?;
    if !matches!(m.status, Status::Active | Status::NeedsReverify) {
        return Err(format!(
            "memory is {}; only live memories can be edited",
            m.status
        ));
    }
    let clean = redact(text.trim()).text.into_owned();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return Err("text is empty".to_owned());
    }
    if clean.chars().count() > MAX_EDIT_CHARS {
        return Err(format!(
            "text is over {MAX_EDIT_CHARS} characters; keep one short, atomic memory"
        ));
    }
    if clean == m.text {
        return Err("text is unchanged".to_owned());
    }
    let new = NewMemory {
        kind: m.kind,
        text: clean,
        scope: m.scope.clone(),
        confidence: m.confidence.max(CONFIRMED_CONFIDENCE),
        importance: m.importance,
    };
    let moved = store
        .insert(&new, &Provenance::new(Origin::Remember))
        .map_err(|e| e.to_string())?;
    let new_uid = moved.uid().to_owned();
    store
        .supersede(&m.uid, &new_uid)
        .map_err(|e| e.to_string())?;
    confirm(store, &new_uid)?;
    Ok(new_uid)
}

/// `(relation, other uid, reason)` for the memory's supersede/conflict links,
/// phrased from this memory's side. The reason is recomputed from the two
/// texts, so nothing but the link is stored.
///
/// # Errors
/// A message when the store cannot be read.
pub fn relation_lines(store: &Store, m: &Memory) -> Result<Vec<(String, String, String)>, String> {
    let mine = Analyzed::new(&m.text);
    let mut out = Vec::new();
    for (src, dst, kind) in store.relations_of(&m.uid).map_err(|e| e.to_string())? {
        let (other, outgoing) = if src == m.uid {
            (dst, true)
        } else {
            (src, false)
        };
        let label = match (kind.as_str(), outgoing) {
            ("supersedes", true) => "supersedes",
            ("supersedes", false) => "superseded-by",
            ("conflicts", true) => "contradicts",
            ("conflicts", false) => "contradicted-by",
            _ => continue,
        };
        let reason = store
            .get(&other)
            .map_err(|e| e.to_string())?
            .and_then(|o| detect(&mine, &Analyzed::new(&o.text)))
            .map_or_else(String::new, |c| c.reason());
        out.push((label.to_owned(), clean(&other), reason));
    }
    Ok(out)
}

fn relation_text(rels: &[(String, String, String)]) -> Vec<String> {
    if rels.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["relations".to_owned()];
    out.extend(
        rels.iter()
            .map(|(rel, other, reason)| format!("  {rel} {other}  {reason}")),
    );
    out
}

/// Opens the existing store; never creates one.
///
/// # Errors
/// A message naming the failure (missing DB, SQLite error, bad id).
pub fn open_existing(data_dir: &Path) -> Result<Store, String> {
    let db = paths::db_path(data_dir);
    if !db.is_file() {
        return Err(format!(
            "no database at {}; run `recalla backfill` first",
            db.display()
        ));
    }
    Store::open(&db).map_err(|e| format!("cannot open store: {e}"))
}

/// Why [`open_or_create`] failed.
#[derive(Debug, Error)]
pub enum OpenError {
    #[error("cannot prepare data dir {}: {source}", path.display())]
    DataDir { path: PathBuf, source: io::Error },
    #[error("cannot open store: {0}")]
    Store(#[from] StoreError),
}

/// Opens the store, creating the data dir (0700) and DB (0600) if missing.
///
/// # Errors
/// [`OpenError`] when the dir or DB can't be prepared or opened.
pub fn open_or_create(data_dir: &Path) -> Result<Store, OpenError> {
    open_or_create_with(data_dir, DEFAULT_BUSY)
}

/// [`open_or_create`] with a custom SQLite busy timeout.
///
/// # Errors
/// [`OpenError`] when the dir or DB can't be prepared or opened.
pub fn open_or_create_with(data_dir: &Path, busy: Duration) -> Result<Store, OpenError> {
    let dir_err = |source| OpenError::DataDir {
        path: data_dir.to_owned(),
        source,
    };
    paths::ensure_dir(data_dir).map_err(dir_err)?;
    let db = paths::db_path(data_dir);
    paths::ensure_private_file(&db).map_err(dir_err)?;
    let store = Store::open_with_busy(&db, busy)?;
    paths::restrict_file(&db).map_err(dir_err)?;
    Ok(store)
}

#[must_use]
pub fn truncate_chars(text: &str, max: usize) -> String {
    crate::pack::one_line(text, max)
}
/// First `n` chars of `s`.
#[must_use]
pub fn prefix(s: &str, n: usize) -> String {
    let head: String = s.chars().take(n).collect();
    clean(&head)
}

/// `s` made safe to print: one line, no control or invisible characters.
/// Everything that comes from logs, the database or a mirror goes through it.
#[must_use]
pub fn clean(s: &str) -> String {
    pack::one_line(s, CLEAN_MAX)
}

/// Longest cleaned field.
const CLEAN_MAX: usize = 500;

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "/work/app";

    fn team_store() -> (Store, String) {
        let mut store = Store::open_in_memory().unwrap();
        let new = NewMemory {
            kind: Kind::Decision,
            text: "Use sqlite for the index".into(),
            scope: Scope::Project(KEY.into()),
            confidence: 0.8,
            importance: 2,
        };
        let prov = Provenance {
            harness: Some("Alice".into()),
            ..Provenance::new(Origin::Team)
        };
        // 2026-03-04T05:06:07Z
        store
            .import_team(&new, &prov, 1_772_600_767_000, &[])
            .unwrap();
        let uid = store.search_any("sqlite", &Filter::default(), 5).unwrap()[0]
            .memory
            .uid
            .clone();
        (store, uid)
    }

    #[test]
    fn why_names_the_teammate_instead_of_a_transcript() {
        let (store, uid) = team_store();
        let Why::Found(text) = why(&store, &uid[..8], false, true).unwrap() else {
            panic!("not found");
        };
        assert!(
            text.contains("team: shared by Alice on 2026-03-04 (project"),
            "{text}"
        );
        assert!(!text.contains("line ?"), "{text}");
        let Why::Found(json) = why(&store, &uid[..8], true, true).unwrap() else {
            panic!("not found");
        };
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let p = &v["provenance"][0];
        assert_eq!(p["origin"], "team");
        assert_eq!(p["team"]["author"], "Alice");
        assert_eq!(p["team"]["shared_at"], "2026-03-04");
        assert!(p["harness"].is_null());
    }

    #[test]
    fn packs_label_team_memories_and_forget_removes_them() {
        let (mut store, uid) = team_store();
        let args = PackArgs {
            budget: 1000,
            project: Some(KEY.into()),
            query: None,
            no_log: true,
            via: Via::Cli,
            session_id: None,
        };
        let (p, _) = pack_preview(&store, &args).unwrap();
        assert!(p.markdown.contains("(team: Alice)"), "{}", p.markdown);
        store.archive(&uid).unwrap();
        let (p, _) = pack_preview(&store, &args).unwrap();
        assert!(p.markdown.is_empty());
    }
}

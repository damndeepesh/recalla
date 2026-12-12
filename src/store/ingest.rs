//! Ingest checkpoints, redacted events and archive segments (schema v2).
//!
//! Callers hand in text that has ALREADY been redacted and truncated; the
//! store persists it as given.

use rusqlite::types::Type;
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};

use super::{Store, StoreError};

/// One ingested log file and its resume checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub id: i64,
    pub harness: String,
    pub path: String,
    /// Hex blake3 of the file's first bytes (see `ingest`). Empty until the
    /// first batch commits.
    pub identity: String,
    /// Hex blake3 of the last complete line before `next_offset` (see
    /// `ingest`). Empty until the first batch commits.
    pub tail_hash: String,
    pub size: u64,
    pub next_offset: u64,
    pub events: u64,
}

/// Checkpoint written together with a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub identity: String,
    pub tail_hash: String,
    pub size: u64,
    pub next_offset: u64,
}

/// A raw-byte range of a source kept in the archive under `hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRow {
    pub start: u64,
    pub end: u64,
    pub hash: String,
}

/// What a stored event records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredKind {
    UserText,
    AssistantText,
    ToolCall,
    ToolResult,
    Summary,
}

impl StoredKind {
    /// Stable name, as stored in `events.kind`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserText => "user_text",
            Self::AssistantText => "assistant_text",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Summary => "summary",
        }
    }
}

impl StoredKind {
    /// Inverse of [`StoredKind::as_str`].
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "user_text" => Self::UserText,
            "assistant_text" => Self::AssistantText,
            "tool_call" => Self::ToolCall,
            "tool_result" => Self::ToolResult,
            "summary" => Self::Summary,
            _ => return None,
        })
    }
}

/// An event ready to persist. Content fields (`text`, `tool_name`, `cwd`,
/// `git_branch`) must already be redacted; ids are stored as-is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub harness: String,
    pub session_id: String,
    pub message_uuid: Option<String>,
    pub parent_uuid: Option<String>,
    /// 1-based line in the source.
    pub line: u64,
    /// Index of this event among those decoded from the same line.
    pub seq: u32,
    pub byte_offset: u64,
    pub ts: Option<i64>,
    pub cwd: Option<String>,
    pub git_branch: Option<String>,
    pub sidechain: bool,
    pub kind: StoredKind,
    pub tool_name: Option<String>,
    /// Tool-call id, or the `tool_use_id` a result answers.
    pub tool_id: Option<String>,
    pub is_error: bool,
    pub text: String,
    /// Sub-agent id; `None` is the main agent.
    pub agent_id: Option<String>,
    pub model: Option<String>,
    pub usage: Option<TokenUsage>,
    /// Provider message id; usage is kept on one event per `(session, msg_id)`.
    pub msg_id: Option<String>,
}

/// Token usage of one message; each field is `None` when the log omits it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_creation: Option<u64>,
}

/// Everything one agent did in one session (`agent_id` `None` is the main
/// agent). Token sums are `None` when no event of the agent reported usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTrace {
    pub session_id: String,
    pub agent_id: Option<String>,
    pub events: u64,
    pub tool_calls: u64,
    pub errors: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub first_ts: Option<i64>,
    pub last_ts: Option<i64>,
}

/// One agent of a session's tree, listed depth-first (parents before their
/// children). `parent` is `None` for the main agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNode {
    pub trace: AgentTrace,
    pub parent: Option<String>,
    pub depth: u32,
    pub model: Option<String>,
}

/// Every id a tool result announces as `agentId: <id>`. A result may quote
/// the marker elsewhere (a file read, say), so callers pick the known one.
fn announced_agents(text: &str) -> impl Iterator<Item = &str> {
    text.split("agentId:").skip(1).filter_map(|rest| {
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(rest.len());
        (end > 0).then(|| &rest[..end])
    })
}

/// Offsets and counts are `u64` in Rust and `INTEGER` (i64) in SQLite.
fn int(v: u64) -> rusqlite::Result<i64> {
    i64::try_from(v).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

pub(super) fn get_u64(r: &Row<'_>, idx: usize) -> rusqlite::Result<u64> {
    let v: i64 = r.get(idx)?;
    u64::try_from(v)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, Type::Integer, Box::new(e)))
}

const SOURCE_COLS: &str = "id, harness, path, identity, tail_hash, size, next_offset, events";

fn source_row(r: &Row<'_>) -> rusqlite::Result<SourceRow> {
    Ok(SourceRow {
        id: r.get(0)?,
        harness: r.get(1)?,
        path: r.get(2)?,
        identity: r.get(3)?,
        tail_hash: r.get(4)?,
        size: get_u64(r, 5)?,
        next_offset: get_u64(r, 6)?,
        events: get_u64(r, 7)?,
    })
}

impl Store {
    /// The source recorded for `path`, if any.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn source(&self, path: &str) -> Result<Option<SourceRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {SOURCE_COLS} FROM sources WHERE path = ?1"),
                [path],
                source_row,
            )
            .optional()?)
    }

    /// Every source, in path order.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn sources(&self) -> Result<Vec<SourceRow>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(&format!("SELECT {SOURCE_COLS} FROM sources ORDER BY path"))?
            .query_map([], source_row)?
            .collect::<Result<_, _>>()?)
    }

    /// Returns the id of the source for `path`, creating it (empty identity,
    /// offset 0) if missing. An existing source is left untouched.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn upsert_source(&mut self, harness: &str, path: &str) -> Result<i64, StoreError> {
        let now = (self.clock)();
        Ok(self.conn.query_row(
            "INSERT INTO sources (harness, path, identity, size, next_offset, updated_at)
             VALUES (?1, ?2, '', 0, 0, ?3)
             ON CONFLICT (path) DO UPDATE SET path = excluded.path
             RETURNING id",
            params![harness, path, now],
            |r| r.get(0),
        )?)
    }

    /// Inserts `events`, records `segment` and advances the checkpoint, all in
    /// one IMMEDIATE transaction. With `reset`, everything previously ingested
    /// from the source (events and segment rows) is forgotten first, in the
    /// same transaction, so a failed restart leaves the old data intact.
    /// Archive files are NOT removed: they are content-addressed and may be
    /// shared. Events already stored (same source, line
    /// and seq) are ignored, so replaying a batch is a no-op. Returns how many
    /// events were added.
    ///
    /// # Errors
    /// `NotFound` if the source doesn't exist; `Sqlite` on failure (nothing
    /// is written).
    pub fn ingest_batch(
        &mut self,
        source_id: i64,
        events: &[StoredEvent],
        checkpoint: &Checkpoint,
        segment: Option<&SegmentRow>,
        reset: bool,
    ) -> Result<u64, StoreError> {
        let now = (self.clock)();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if reset {
            tx.execute("DELETE FROM events WHERE source_id = ?1", [source_id])?;
            tx.execute("DELETE FROM segments WHERE source_id = ?1", [source_id])?;
            tx.execute("UPDATE sources SET events = 0 WHERE id = ?1", [source_id])?;
        }
        let added = Self::insert_events(&tx, source_id, events)?;
        if let Some(s) = segment {
            tx.execute(
                "INSERT OR IGNORE INTO segments (source_id, start_offset, end_offset, hash)
                 VALUES (?1, ?2, ?3, ?4)",
                params![source_id, int(s.start)?, int(s.end)?, s.hash],
            )?;
        }
        let n = tx.execute(
            "UPDATE sources SET identity = ?2, tail_hash = ?7, size = ?3, next_offset = ?4,
                 events = events + ?5, updated_at = ?6 WHERE id = ?1",
            params![
                source_id,
                checkpoint.identity,
                int(checkpoint.size)?,
                int(checkpoint.next_offset)?,
                int(added)?,
                now,
                checkpoint.tail_hash
            ],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("source {source_id}")));
        }
        tx.commit()?;
        Ok(added)
    }

    /// Inserts the events not yet stored (same source, line, seq) and returns
    /// how many were new; for the ones already stored, fills trace columns.
    fn insert_events(
        tx: &rusqlite::Transaction<'_>,
        source_id: i64,
        events: &[StoredEvent],
    ) -> Result<u64, StoreError> {
        let mut added = 0u64;
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO events (source_id, harness, session_id, message_uuid,
                     parent_uuid, line, seq, byte_offset, ts, cwd, git_branch, sidechain, kind,
                     tool_name, tool_id, is_error, text, agent_id, model, input_tokens,
                     output_tokens, cache_read_tokens, cache_creation_tokens, msg_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                     ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
            )?;
            // A replayed event keeps its row but fills trace columns it lacks
            // (backfill of events ingested before v11); never overwrites.
            let mut fill = tx.prepare_cached(
                "UPDATE events SET
                     agent_id = COALESCE(agent_id, ?4), model = COALESCE(model, ?5),
                     input_tokens = COALESCE(input_tokens, ?6),
                     output_tokens = COALESCE(output_tokens, ?7),
                     cache_read_tokens = COALESCE(cache_read_tokens, ?8),
                     cache_creation_tokens = COALESCE(cache_creation_tokens, ?9),
                     msg_id = COALESCE(msg_id, ?10)
                 WHERE source_id = ?1 AND line = ?2 AND seq = ?3
                   AND (?4 IS NOT NULL OR ?5 IS NOT NULL OR ?6 IS NOT NULL OR ?7 IS NOT NULL
                        OR ?8 IS NOT NULL OR ?9 IS NOT NULL OR ?10 IS NOT NULL)",
            )?;
            // Usage already stored on ANOTHER event of the same message.
            let mut taken = tx.prepare_cached(
                "SELECT 1 FROM events
                 WHERE session_id = ?1 AND msg_id = ?2
                   AND NOT (source_id = ?3 AND line = ?4 AND seq = ?5)
                   AND (input_tokens IS NOT NULL OR output_tokens IS NOT NULL
                        OR cache_read_tokens IS NOT NULL OR cache_creation_tokens IS NOT NULL)
                 LIMIT 1",
            )?;
            for e in events {
                let mut usage = e.usage;
                if let (Some(_), Some(m)) = (usage, &e.msg_id)
                    && taken.exists(params![e.session_id, m, source_id, int(e.line)?, e.seq])?
                {
                    usage = None;
                }
                let u = usage.unwrap_or_default();
                let tok = |v: Option<u64>| v.map(int).transpose();
                let (input, output) = (tok(u.input)?, tok(u.output)?);
                let (cache_read, cache_creation) = (tok(u.cache_read)?, tok(u.cache_creation)?);
                let inserted = insert.execute(params![
                    source_id,
                    e.harness,
                    e.session_id,
                    e.message_uuid,
                    e.parent_uuid,
                    int(e.line)?,
                    e.seq,
                    int(e.byte_offset)?,
                    e.ts,
                    e.cwd,
                    e.git_branch,
                    e.sidechain,
                    e.kind.as_str(),
                    e.tool_name,
                    e.tool_id,
                    e.is_error,
                    e.text,
                    e.agent_id,
                    e.model,
                    input,
                    output,
                    cache_read,
                    cache_creation,
                    e.msg_id,
                ])?;
                if inserted == 0 {
                    fill.execute(params![
                        source_id,
                        int(e.line)?,
                        e.seq,
                        e.agent_id,
                        e.model,
                        input,
                        output,
                        cache_read,
                        cache_creation,
                        e.msg_id,
                    ])?;
                }
                added += inserted as u64;
            }
        }
        Ok(added)
    }

    /// Archive segments of a source, in start order.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn segments(&self, source_id: i64) -> Result<Vec<SegmentRow>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT start_offset, end_offset, hash FROM segments
                 WHERE source_id = ?1 ORDER BY start_offset",
            )?
            .query_map([source_id], |r| {
                Ok(SegmentRow {
                    start: get_u64(r, 0)?,
                    end: get_u64(r, 1)?,
                    hash: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Per-session, per-agent aggregates of the stored events, ordered by
    /// session, then the main agent first, then sub-agents by first event.
    /// `session_id` limits it to one session.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn agent_traces(&self, session_id: Option<&str>) -> Result<Vec<AgentTrace>, StoreError> {
        let opt = |r: &Row<'_>, i| -> rusqlite::Result<Option<u64>> {
            r.get::<_, Option<i64>>(i)?
                .map(|v| {
                    u64::try_from(v).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(i, Type::Integer, Box::new(e))
                    })
                })
                .transpose()
        };
        Ok(self
            .conn
            .prepare_cached(
                "SELECT session_id, agent_id, count(*),
                        coalesce(sum(kind = 'tool_call'), 0), coalesce(sum(is_error), 0),
                        sum(input_tokens), sum(output_tokens), sum(cache_read_tokens),
                        sum(cache_creation_tokens), min(ts), max(ts)
                 FROM events WHERE ?1 IS NULL OR session_id = ?1
                 GROUP BY session_id, agent_id
                 ORDER BY session_id, agent_id IS NOT NULL, min(ts), agent_id",
            )?
            .query_map([session_id], |r| {
                Ok(AgentTrace {
                    session_id: r.get(0)?,
                    agent_id: r.get(1)?,
                    events: get_u64(r, 2)?,
                    tool_calls: get_u64(r, 3)?,
                    errors: get_u64(r, 4)?,
                    input_tokens: opt(r, 5)?,
                    output_tokens: opt(r, 6)?,
                    cache_read_tokens: opt(r, 7)?,
                    cache_creation_tokens: opt(r, 8)?,
                    first_ts: r.get(9)?,
                    last_ts: r.get(10)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The agent tree of one session: the main agent first, then each
    /// sub-agent under the agent whose Task/Agent tool result announced it
    /// (`agentId: <id>` in the result text). A sub-agent with no such result
    /// hangs flat under the main agent. Empty for an unknown session.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn agent_tree(&self, session_id: &str) -> Result<Vec<AgentNode>, StoreError> {
        let traces = self.agent_traces(Some(session_id))?;
        let ids: std::collections::HashSet<&str> = traces
            .iter()
            .filter_map(|t| t.agent_id.as_deref())
            .collect();
        let mut parent_of: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        let mut results = self.conn.prepare_cached(
            "SELECT agent_id, text FROM events
             WHERE session_id = ?1 AND kind = 'tool_result' AND instr(text, 'agentId:') > 0
             ORDER BY id",
        )?;
        for row in results.query_map([session_id], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })? {
            let (owner, text) = row?;
            if let Some(child) =
                announced_agents(&text).find(|c| ids.contains(c) && owner.as_deref() != Some(*c))
            {
                parent_of.entry(child.to_owned()).or_insert(owner);
            }
        }
        let mut models: std::collections::HashMap<Option<String>, String> =
            std::collections::HashMap::new();
        let mut m = self.conn.prepare_cached(
            "SELECT agent_id, model FROM events
             WHERE session_id = ?1 AND model IS NOT NULL ORDER BY id",
        )?;
        for row in m.query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (agent, model) = row?;
            models.insert(agent, model);
        }
        // Depth-first from the main agent; anything unreachable (a parent
        // cycle) is attached flat so no agent is dropped.
        let mut out: Vec<AgentNode> = Vec::with_capacity(traces.len());
        let mut placed = std::collections::HashSet::new();
        let mut stack: Vec<(usize, Option<String>, u32)> = Vec::new();
        let main = traces.iter().position(|t| t.agent_id.is_none());
        let flat_parent = |t: &AgentTrace| {
            t.agent_id
                .as_ref()
                .and_then(|a| parent_of.get(a))
                .cloned()
                .flatten()
        };
        let mut order: Vec<usize> = main.into_iter().collect();
        order.extend((0..traces.len()).filter(|i| Some(*i) != main));
        for root in order {
            if placed.contains(&root) {
                continue;
            }
            // Not reached from the main agent: flat under it.
            let depth = u32::from(main.is_some() && main != Some(root));
            stack.push((root, None, depth));
            while let Some((i, parent, depth)) = stack.pop() {
                if !placed.insert(i) {
                    continue;
                }
                let t = &traces[i];
                out.push(AgentNode {
                    model: models.get(&t.agent_id).cloned(),
                    trace: t.clone(),
                    parent,
                    depth,
                });
                let me = t.agent_id.clone();
                let mut kids: Vec<usize> = (0..traces.len())
                    .filter(|&j| !placed.contains(&j) && traces[j].agent_id.is_some())
                    .filter(|&j| {
                        let p = flat_parent(&traces[j]);
                        match (&me, p) {
                            (None, None) => true,
                            (_, Some(p)) => Some(&p) == me.as_ref(),
                            (Some(_), None) => false,
                        }
                    })
                    .collect();
                kids.reverse();
                for j in kids {
                    stack.push((j, me.clone(), depth + 1));
                }
            }
        }
        Ok(out)
    }

    /// Total stored events.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn event_count(&self) -> Result<u64, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM events", [], |r| get_u64(r, 0))?)
    }

    /// Every TEXT value of every ordinary table (FTS virtual and shadow
    /// tables excluded). For leak audits in tests and diagnostics; never
    /// log the result.
    ///
    /// # Errors
    /// `Sqlite` on failure.
    pub fn all_text_values(&self) -> Result<Vec<String>, StoreError> {
        let tables: Vec<String> = self
            .conn
            .prepare(
                "SELECT name FROM sqlite_schema
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
                   AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT LIKE '%_fts_%'",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for table in tables {
            let cols: Vec<String> = self
                .conn
                .prepare("SELECT name FROM pragma_table_info(?1)")?
                .query_map([&table], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for col in cols {
                // Identifiers come from sqlite_schema, quoted defensively.
                let sql = format!(
                    "SELECT \"{c}\" FROM \"{t}\" WHERE typeof(\"{c}\") = 'text'",
                    c = col.replace('"', "\"\""),
                    t = table.replace('"', "\"\"")
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let values = stmt.query_map([], |r| r.get::<_, String>(0))?;
                for v in values {
                    out.push(v?);
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(line: u64, seq: u32, text: &str) -> StoredEvent {
        StoredEvent {
            harness: "claude-code".into(),
            session_id: "s1".into(),
            message_uuid: Some(format!("m{line}")),
            parent_uuid: None,
            line,
            seq,
            byte_offset: line * 10,
            ts: Some(1),
            cwd: Some("/tmp/demo".into()),
            git_branch: Some("main".into()),
            sidechain: false,
            kind: StoredKind::UserText,
            tool_name: None,
            tool_id: None,
            is_error: false,
            text: text.into(),
            agent_id: None,
            model: None,
            usage: None,
            msg_id: None,
        }
    }

    fn cp(next: u64) -> Checkpoint {
        Checkpoint {
            identity: "id".into(),
            tail_hash: "tail".into(),
            size: next,
            next_offset: next,
        }
    }

    #[test]
    fn source_lifecycle_and_idempotent_batches() {
        let mut s = Store::open_in_memory().unwrap();
        assert!(s.source("/a").unwrap().is_none());
        let id = s.upsert_source("claude-code", "/a").unwrap();
        assert_eq!(s.upsert_source("claude-code", "/a").unwrap(), id);
        let fresh = s.source("/a").unwrap().unwrap();
        assert_eq!(s.sources().unwrap(), vec![fresh.clone()]);
        assert_eq!((fresh.identity.as_str(), fresh.next_offset), ("", 0));

        let batch = [event(1, 0, "a"), event(1, 1, "b"), event(2, 0, "c")];
        let seg = SegmentRow {
            start: 0,
            end: 30,
            hash: "h1".into(),
        };
        assert_eq!(
            s.ingest_batch(id, &batch, &cp(30), Some(&seg), false)
                .unwrap(),
            3
        );
        assert_eq!(
            s.ingest_batch(id, &batch, &cp(30), Some(&seg), false)
                .unwrap(),
            0
        );
        let row = s.source("/a").unwrap().unwrap();
        assert_eq!((row.next_offset, row.events, row.size), (30, 3, 30));
        assert_eq!(
            (row.identity.as_str(), row.tail_hash.as_str()),
            ("id", "tail")
        );
        assert_eq!(s.event_count().unwrap(), 3);
        assert_eq!(s.segments(id).unwrap(), vec![seg]);

        // A reset batch replaces everything in one transaction.
        let replacement = SegmentRow {
            start: 0,
            end: 5,
            hash: "h2".into(),
        };
        let added = s
            .ingest_batch(id, &[event(1, 0, "z")], &cp(5), Some(&replacement), true)
            .unwrap();
        assert_eq!(added, 1);
        let row = s.source("/a").unwrap().unwrap();
        assert_eq!((row.next_offset, row.events), (5, 1));
        assert_eq!(s.event_count().unwrap(), 1);
        assert_eq!(s.segments(id).unwrap(), vec![replacement]);
        s.ingest_batch(id, &[], &cp(5), None, true).unwrap();
        assert_eq!(s.event_count().unwrap(), 0);
        assert_eq!(s.source("/a").unwrap().unwrap().events, 0);
        // FTS rows follow the deletes.
        let fts: i64 = s
            .conn
            .query_row("SELECT count(*) FROM events_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts, 0);
    }

    #[test]
    fn unknown_source_is_not_found_and_writes_nothing() {
        let mut s = Store::open_in_memory().unwrap();
        assert!(matches!(
            s.ingest_batch(99, &[], &cp(1), None, true),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn all_text_values_covers_event_columns() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        let mut e = event(1, 0, "body");
        e.tool_name = Some("ToolX".into());
        s.ingest_batch(id, &[e], &cp(10), None, false).unwrap();
        let all = s.all_text_values().unwrap();
        for want in ["body", "ToolX", "/tmp/demo", "main", "/a", "s1"] {
            assert!(all.iter().any(|v| v == want), "{want}");
        }
    }

    fn traced(line: u64, agent: Option<&str>, input: Option<u64>) -> StoredEvent {
        StoredEvent {
            agent_id: agent.map(str::to_owned),
            model: input.map(|_| "m1".to_owned()),
            usage: input.map(|n| TokenUsage {
                input: Some(n),
                output: Some(n * 2),
                cache_read: None,
                cache_creation: Some(1),
            }),
            ts: Some(i64::try_from(line).unwrap() * 100),
            ..event(line, 0, "x")
        }
    }

    #[test]
    fn replay_backfills_trace_without_duplicating() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        let old = [event(1, 0, "a"), event(2, 0, "b")];
        s.ingest_batch(id, &old, &cp(10), None, false).unwrap();
        let t = s.agent_traces(None).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].agent_id.clone(), t[0].input_tokens), (None, None));

        let new = [traced(1, Some("ag1"), Some(5)), traced(2, None, Some(7))];
        let added = s.ingest_batch(id, &new, &cp(10), None, false).unwrap();
        assert_eq!(added, 0);
        assert_eq!(s.event_count().unwrap(), 2);
        let t = s.agent_traces(Some("s1")).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].agent_id, None);
        assert_eq!(t[0].input_tokens, Some(7));
        assert_eq!(t[1].agent_id.as_deref(), Some("ag1"));
        assert_eq!(t[1].output_tokens, Some(10));
    }

    fn with_msg(line: u64, msg: &str, input: u64) -> StoredEvent {
        StoredEvent {
            msg_id: Some(msg.into()),
            ..traced(line, None, Some(input))
        }
    }

    #[test]
    fn usage_counts_once_per_message_across_batches_and_replays() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        s.ingest_batch(id, &[with_msg(1, "m1", 10)], &cp(5), None, false)
            .unwrap();
        // Same message id repeated in a later batch (and a fresh one).
        let second = [with_msg(2, "m1", 10), with_msg(3, "m2", 3)];
        s.ingest_batch(id, &second, &cp(10), None, false).unwrap();
        let sum = |s: &Store| s.agent_traces(None).unwrap()[0].input_tokens;
        assert_eq!(sum(&s), Some(13));
        // Backfill rerun of everything is idempotent.
        let all = [
            with_msg(1, "m1", 10),
            with_msg(2, "m1", 10),
            with_msg(3, "m2", 3),
        ];
        s.ingest_batch(id, &all, &cp(10), None, false).unwrap();
        s.ingest_batch(id, &all, &cp(10), None, false).unwrap();
        assert_eq!(sum(&s), Some(13));
        assert_eq!(s.event_count().unwrap(), 3);
    }

    #[test]
    fn agent_traces_aggregate_per_agent() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        let mut call = traced(3, Some("ag1"), None);
        call.kind = StoredKind::ToolCall;
        let mut err = traced(4, Some("ag1"), None);
        err.kind = StoredKind::ToolResult;
        err.is_error = true;
        let evs = [
            traced(1, None, Some(10)),
            traced(2, Some("ag1"), Some(4)),
            call,
            err,
            traced(5, None, None),
        ];
        s.ingest_batch(id, &evs, &cp(10), None, false).unwrap();
        let t = s.agent_traces(None).unwrap();
        assert_eq!(t.len(), 2);
        let (main, sub) = (&t[0], &t[1]);
        assert_eq!((main.agent_id.as_deref(), main.events), (None, 2));
        assert_eq!(main.input_tokens, Some(10));
        assert_eq!(main.cache_read_tokens, None);
        assert_eq!(main.cache_creation_tokens, Some(1));
        assert_eq!((main.first_ts, main.last_ts), (Some(100), Some(500)));
        assert_eq!(sub.agent_id.as_deref(), Some("ag1"));
        assert_eq!((sub.events, sub.tool_calls, sub.errors), (3, 1, 1));
        assert_eq!(sub.input_tokens, Some(4));
        assert!(s.agent_traces(Some("nope")).unwrap().is_empty());
    }

    #[test]
    fn agent_tree_nests_by_announcing_tool_result() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        let mut res = traced(2, None, None);
        res.kind = StoredKind::ToolResult;
        res.text = "done\nagentId: ag1 (for resuming)".into();
        let mut res2 = traced(4, Some("ag1"), None);
        res2.kind = StoredKind::ToolResult;
        res2.text = "agentId: ag2".into();
        let mut err = traced(6, Some("ag3"), None);
        err.kind = StoredKind::ToolResult;
        err.is_error = true;
        let evs = [
            traced(1, None, Some(10)),
            res,
            traced(3, Some("ag1"), Some(4)),
            res2,
            traced(5, Some("ag2"), Some(6)),
            err,
        ];
        s.ingest_batch(id, &evs, &cp(10), None, false).unwrap();
        let t = s.agent_tree("s1").unwrap();
        let got: Vec<_> = t
            .iter()
            .map(|n| (n.trace.agent_id.as_deref(), n.parent.as_deref(), n.depth))
            .collect();
        assert_eq!(
            got,
            [
                (None, None, 0),
                (Some("ag1"), None, 1),
                (Some("ag2"), Some("ag1"), 2),
                (Some("ag3"), None, 1),
            ]
        );
        assert_eq!(t[0].model.as_deref(), Some("m1"));
        assert_eq!(t[3].trace.errors, 1);
        assert_eq!(t[2].trace.input_tokens, Some(6));
        assert!(s.agent_tree("nope").unwrap().is_empty());
    }

    #[test]
    fn quoted_marker_does_not_hide_the_real_announcement() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.upsert_source("claude-code", "/a").unwrap();
        let mut res = traced(2, Some("ag1"), None);
        res.kind = StoredKind::ToolResult;
        res.text = "src says agentId: <id>\nagentId: ag2 (resume)".into();
        let evs = [
            traced(1, None, None),
            traced(3, Some("ag1"), None),
            res,
            traced(4, Some("ag2"), None),
        ];
        s.ingest_batch(id, &evs, &cp(10), None, false).unwrap();
        let t = s.agent_tree("s1").unwrap();
        let got: Vec<_> = t
            .iter()
            .map(|n| (n.trace.agent_id.as_deref(), n.parent.as_deref(), n.depth))
            .collect();
        assert_eq!(got[2], (Some("ag2"), Some("ag1"), 2));
    }

    #[test]
    fn announced_agent_parses_the_id() {
        let ids = |t| announced_agents(t).collect::<Vec<_>>();
        assert_eq!(ids("x agentId: a1_b-2 (y)"), ["a1_b-2"]);
        assert_eq!(ids("agentId: <id> and agentId: real9"), ["real9"]);
        assert!(ids("agentId:").is_empty() && ids("none").is_empty());
    }
}

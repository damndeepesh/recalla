//! Schema, pragmas and migrations. Hand-rolled: an ordered list of SQL
//! scripts, with `PRAGMA user_version` recording how many have been applied.

use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

use super::StoreError;

/// Ordered migrations. Append only: never edit a shipped entry.
const MIGRATIONS: &[&str] = &[
    // v1
    "
    CREATE TABLE memories (
        id             INTEGER PRIMARY KEY,
        uid            TEXT NOT NULL UNIQUE,
        kind           TEXT NOT NULL,
        text           TEXT NOT NULL,
        scope_key      TEXT NOT NULL,
        scope_project  TEXT,
        scope_path     TEXT,
        confidence     REAL NOT NULL CHECK (confidence BETWEEN 0 AND 1),
        importance     INTEGER NOT NULL CHECK (importance BETWEEN 0 AND 3),
        status         TEXT NOT NULL DEFAULT 'active'
                       CHECK (status IN ('active','needs_reverify','superseded','archived')),
        superseded_by  TEXT REFERENCES memories(uid),
        seen_count     INTEGER NOT NULL DEFAULT 1,
        created_at     INTEGER NOT NULL,
        updated_at     INTEGER NOT NULL,
        valid_from     INTEGER NOT NULL,
        valid_to       INTEGER
    );
    CREATE INDEX memories_scope_status ON memories (scope_key, status);

    CREATE TABLE provenance (
        id            INTEGER PRIMARY KEY,
        memory_id     INTEGER NOT NULL REFERENCES memories(id),
        origin        TEXT NOT NULL,
        harness       TEXT,
        session_id    TEXT,
        message_uuid  TEXT,
        source_path   TEXT,
        line          INTEGER,
        git_commit    TEXT,
        created_at    INTEGER NOT NULL
    );
    CREATE UNIQUE INDEX provenance_source ON provenance (
        memory_id,
        COALESCE(harness, ''),
        COALESCE(session_id, ''),
        COALESCE(message_uuid, ''),
        COALESCE(line, -1)
    );

    CREATE TABLE anchors (
        id            INTEGER PRIMARY KEY,
        memory_id     INTEGER NOT NULL REFERENCES memories(id),
        path          TEXT NOT NULL,
        symbol        TEXT,
        lang          TEXT,
        content_hash  TEXT,
        git_commit    TEXT
    );
    CREATE UNIQUE INDEX anchors_target ON anchors (memory_id, path, COALESCE(symbol, ''));

    CREATE TABLE relations (
        src         TEXT NOT NULL REFERENCES memories(uid),
        dst         TEXT NOT NULL REFERENCES memories(uid),
        kind        TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        PRIMARY KEY (src, dst, kind)
    );

    CREATE VIRTUAL TABLE memories_fts USING fts5(
        text, content='memories', content_rowid='id'
    );
    CREATE TRIGGER memories_ai AFTER INSERT ON memories BEGIN
        INSERT INTO memories_fts (rowid, text) VALUES (new.id, new.text);
    END;
    CREATE TRIGGER memories_ad AFTER DELETE ON memories BEGIN
        INSERT INTO memories_fts (memories_fts, rowid, text)
        VALUES ('delete', old.id, old.text);
    END;
    CREATE TRIGGER memories_au AFTER UPDATE OF text ON memories BEGIN
        INSERT INTO memories_fts (memories_fts, rowid, text)
        VALUES ('delete', old.id, old.text);
        INSERT INTO memories_fts (rowid, text) VALUES (new.id, new.text);
    END;
    ",
    // v2: ingest checkpoints, redacted events, archive segments.
    "
    CREATE TABLE sources (
        id           INTEGER PRIMARY KEY,
        harness      TEXT NOT NULL,
        path         TEXT NOT NULL UNIQUE,
        identity     TEXT NOT NULL,
        tail_hash    TEXT NOT NULL DEFAULT '',
        size         INTEGER NOT NULL,
        next_offset  INTEGER NOT NULL,
        events       INTEGER NOT NULL DEFAULT 0,
        updated_at   INTEGER NOT NULL
    );

    CREATE TABLE events (
        id            INTEGER PRIMARY KEY,
        source_id     INTEGER NOT NULL REFERENCES sources(id),
        harness       TEXT NOT NULL,
        session_id    TEXT NOT NULL,
        message_uuid  TEXT,
        parent_uuid   TEXT,
        line          INTEGER NOT NULL,
        seq           INTEGER NOT NULL,
        byte_offset   INTEGER NOT NULL,
        ts            INTEGER,
        cwd           TEXT,
        git_branch    TEXT,
        sidechain     INTEGER NOT NULL,
        kind          TEXT NOT NULL
                      CHECK (kind IN ('user_text','assistant_text','tool_call','tool_result','summary')),
        tool_name     TEXT,
        tool_id       TEXT,
        is_error      INTEGER NOT NULL DEFAULT 0,
        text          TEXT NOT NULL,
        UNIQUE (source_id, line, seq)
    );
    CREATE INDEX events_session ON events (session_id);

    CREATE VIRTUAL TABLE events_fts USING fts5(
        text, content='events', content_rowid='id'
    );
    CREATE TRIGGER events_ai AFTER INSERT ON events BEGIN
        INSERT INTO events_fts (rowid, text) VALUES (new.id, new.text);
    END;
    CREATE TRIGGER events_ad AFTER DELETE ON events BEGIN
        INSERT INTO events_fts (events_fts, rowid, text)
        VALUES ('delete', old.id, old.text);
    END;

    CREATE TABLE segments (
        source_id     INTEGER NOT NULL REFERENCES sources(id),
        start_offset  INTEGER NOT NULL,
        end_offset    INTEGER NOT NULL CHECK (end_offset > start_offset),
        hash          TEXT NOT NULL,
        PRIMARY KEY (source_id, start_offset)
    );

    DROP INDEX provenance_source;
    CREATE UNIQUE INDEX provenance_source ON provenance (
        memory_id,
        COALESCE(harness, ''),
        COALESCE(session_id, ''),
        COALESCE(message_uuid, ''),
        COALESCE(source_path, ''),
        COALESCE(line, -1)
    );
    ",
    // v3: extractor checkpoint (single row).
    "
    CREATE TABLE extract_state (
        id                INTEGER PRIMARY KEY CHECK (id = 1),
        last_event_id     INTEGER NOT NULL DEFAULT 0,
        extractor_version INTEGER NOT NULL DEFAULT 0
    );
    ",
    // v4: injection ledger (what was served to agents, and what it cost).
    "
    CREATE TABLE injections (
        id          INTEGER PRIMARY KEY,
        at          INTEGER NOT NULL,
        project     TEXT,
        budget      INTEGER NOT NULL,
        est_tokens  INTEGER NOT NULL,
        memory_uids TEXT NOT NULL,
        via         TEXT NOT NULL CHECK (via IN ('cli','hook','mcp'))
    );
    ",
    // v5: why an anchor went stale (NULL = fresh).
    "ALTER TABLE anchors ADD COLUMN stale_reason TEXT;",
    // v6: pack path (`memories_for_project`, `anchors_for_project`) filters on
    // scope_project and status; without this it scans the whole table.
    "CREATE INDEX memories_project_status ON memories (scope_project, status);",
    // v7: markdown mirror dirty set. Triggers mark a memory dirty whenever it
    // or its anchors/provenance change; the mirror sync clears marks it has
    // written. `seq` is a fresh number on every (re)mark, so a sync only clears
    // the exact marks it saw and a change made meanwhile stays dirty. No clock
    // is involved. Seeded with every existing memory.
    "CREATE TABLE mirror_dirty (
        seq        INTEGER PRIMARY KEY AUTOINCREMENT,
        memory_id  INTEGER NOT NULL UNIQUE
    );
    INSERT INTO mirror_dirty (memory_id) SELECT id FROM memories;
    CREATE TRIGGER mirror_memories_ai AFTER INSERT ON memories BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.id);
    END;
    CREATE TRIGGER mirror_memories_au AFTER UPDATE ON memories BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.id);
    END;
    CREATE TRIGGER mirror_memories_ad AFTER DELETE ON memories BEGIN
        DELETE FROM mirror_dirty WHERE memory_id = old.id;
    END;
    CREATE TRIGGER mirror_anchors_ai AFTER INSERT ON anchors BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.memory_id);
    END;
    CREATE TRIGGER mirror_anchors_au AFTER UPDATE ON anchors BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.memory_id);
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (old.memory_id);
    END;
    CREATE TRIGGER mirror_anchors_ad AFTER DELETE ON anchors BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (old.memory_id);
    END;
    CREATE TRIGGER mirror_provenance_ai AFTER INSERT ON provenance BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.memory_id);
    END;
    CREATE TRIGGER mirror_provenance_au AFTER UPDATE ON provenance BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (new.memory_id);
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (old.memory_id);
    END;
    CREATE TRIGGER mirror_provenance_ad AFTER DELETE ON provenance BEGIN
        INSERT OR REPLACE INTO mirror_dirty (memory_id) VALUES (old.memory_id);
    END;",
    // v8: dashboard. An injection now also records which session received it,
    // the exact pack text, and the "dump everything" baseline (candidate
    // count and tokens). All nullable: rows from before v8 stay valid.
    "ALTER TABLE injections ADD COLUMN session_id TEXT;
    ALTER TABLE injections ADD COLUMN pack_text TEXT;
    ALTER TABLE injections ADD COLUMN candidate_count INTEGER;
    ALTER TABLE injections ADD COLUMN candidate_tokens INTEGER;
    CREATE INDEX injections_session ON injections (session_id);
    -- Dashboard sorts: the exact ORDER BY (col DESC, id ASC) is index-ordered.
    CREATE INDEX memories_updated ON memories (updated_at DESC, id);
    CREATE INDEX memories_created ON memories (created_at DESC, id);
    CREATE INDEX memories_seen ON memories (seen_count DESC, id);
    CREATE INDEX memories_confidence ON memories (confidence DESC, id);
    CREATE INDEX provenance_session ON provenance (session_id, harness);",
    // v9: opt-in LLM extractor checkpoint (single row) and provenance tag, so
    // `why` and rebuild can tell LLM memories from rule memories.
    "
    CREATE TABLE llm_extract_state (
        id             INTEGER PRIMARY KEY CHECK (id = 1),
        last_event_id  INTEGER NOT NULL DEFAULT 0,
        prompt_version INTEGER NOT NULL DEFAULT 0
    );
    ALTER TABLE provenance ADD COLUMN extractor TEXT NOT NULL DEFAULT 'rules';",
    // v10: opt-in team sharing. NULL = private; otherwise when it was shared.
    "ALTER TABLE memories ADD COLUMN shared_at INTEGER;",
    // v11: agent trace. Which agent (NULL = the main agent) produced an event,
    // plus the model and per-message token usage. All nullable: rows from
    // before v11 stay valid. Claude sources are reset to be re-read so the
    // next ingest backfills them (events are matched by source+line+seq).
    "ALTER TABLE events ADD COLUMN agent_id TEXT;
    ALTER TABLE events ADD COLUMN model TEXT;
    ALTER TABLE events ADD COLUMN input_tokens INTEGER;
    ALTER TABLE events ADD COLUMN output_tokens INTEGER;
    ALTER TABLE events ADD COLUMN cache_read_tokens INTEGER;
    ALTER TABLE events ADD COLUMN cache_creation_tokens INTEGER;
    CREATE INDEX events_agent ON events (session_id, agent_id);
    UPDATE sources SET identity = '' WHERE harness = 'claude-code';",
    // v12: the provider message id, so usage counts once per (session, msg_id)
    // across ingest batches. v11 usage may be double counted across batches:
    // clear it for Claude and rescan so it is re-attached once.
    "ALTER TABLE events ADD COLUMN msg_id TEXT;
    -- Rebuilt to widen the via CHECK (session-start, file-recall).
    CREATE TABLE injections_v12 (
        id          INTEGER PRIMARY KEY,
        at          INTEGER NOT NULL,
        project     TEXT,
        budget      INTEGER NOT NULL,
        est_tokens  INTEGER NOT NULL,
        memory_uids TEXT NOT NULL,
        via         TEXT NOT NULL
            CHECK (via IN ('cli','hook','session-start','file-recall','mcp')),
        session_id  TEXT,
        pack_text   TEXT,
        candidate_count  INTEGER,
        candidate_tokens INTEGER
    );
    INSERT INTO injections_v12 (id, at, project, budget, est_tokens, memory_uids, via,
        session_id, pack_text, candidate_count, candidate_tokens)
        SELECT id, at, project, budget, est_tokens, memory_uids, via,
            session_id, pack_text, candidate_count, candidate_tokens FROM injections;
    DROP TABLE injections;
    ALTER TABLE injections_v12 RENAME TO injections;
    CREATE INDEX injections_session ON injections (session_id);
    CREATE INDEX events_msg ON events (session_id, msg_id) WHERE msg_id IS NOT NULL;
    UPDATE events SET input_tokens = NULL, output_tokens = NULL,
        cache_read_tokens = NULL, cache_creation_tokens = NULL
        WHERE harness = 'claude-code';
    UPDATE sources SET identity = '' WHERE harness = 'claude-code';",
    // v13: stem memory text (porter) so `cached` finds `caching`. The
    // triggers write by table name, so they keep working on the new table.
    "DROP TABLE memories_fts;
    CREATE VIRTUAL TABLE memories_fts USING fts5(
        text, content='memories', content_rowid='id',
        tokenize='porter unicode61'
    );
    INSERT INTO memories_fts (memories_fts) VALUES ('rebuild');",
    // v14: line signature of a whole-file anchor, so a rewrite of the file
    // can flag the memory. NULL until the next check fills it.
    "ALTER TABLE anchors ADD COLUMN lines TEXT;",
];

/// Schema version this build produces.
#[must_use]
pub fn version() -> u32 {
    u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX)
}

/// Per-connection settings. WAL is skipped for in-memory databases.
pub(super) fn configure(conn: &Connection, wal: bool, busy: Duration) -> Result<(), StoreError> {
    conn.busy_timeout(busy)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    if wal {
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    }
    Ok(())
}

/// Applies pending migrations in one write transaction. Safe to call
/// repeatedly and from concurrent processes.
pub(super) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    migrate_to(conn, version())
}

/// Applies migrations up to `target` (tests build older schemas with it).
fn migrate_to(conn: &mut Connection, target: u32) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current > target {
        return Err(StoreError::Invalid(format!(
            "database schema v{current} is newer than this build (v{})",
            version()
        )));
    }
    for sql in &MIGRATIONS[current as usize..target as usize] {
        tx.execute_batch(sql)?;
    }
    if current < target {
        tx.pragma_update(None, "user_version", target)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_version(conn: &Connection) -> u32 {
        conn.pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn migrate_twice_is_a_noop() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
    }

    #[test]
    fn newer_database_is_rejected() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", version() + 1)
            .unwrap();
        assert!(matches!(migrate(&mut conn), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn fts5_is_available() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM memories_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn v13_reindexes_existing_memories_with_stemming() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 12).unwrap();
        conn.execute_batch(
            "INSERT INTO memories (uid, kind, text, scope_key, confidence, importance,
                 created_at, updated_at, valid_from)
             VALUES ('u1', 'gotcha', 'caching breaks retries', 'global', 0.5, 1, 1, 1, 1);",
        )
        .unwrap();
        let count = |conn: &Connection, q: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count(&conn, "cached"), 0);

        migrate_to(&mut conn, 13).unwrap();
        assert_eq!(count(&conn, "cached"), 1);
        // Later writes still reach the index through the old triggers.
        conn.execute("UPDATE memories SET text = 'pooled sockets leak'", [])
            .unwrap();
        assert_eq!(count(&conn, "cached"), 0);
        assert_eq!(count(&conn, "pooling"), 1);
    }

    #[test]
    fn v1_data_survives_v2_migration() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 1).unwrap();
        assert_eq!(user_version(&conn), 1);
        conn.execute_batch(
            "INSERT INTO memories (uid, kind, text, scope_key, confidence, importance,
                 created_at, updated_at, valid_from)
             VALUES ('u1', 'fact', 'kept across v2', 'global', 0.5, 1, 1, 1, 1);
             INSERT INTO provenance (memory_id, origin, harness, session_id, source_path,
                 line, created_at)
             VALUES (1, 'backfill', 'claude-code', 's1', '/a.jsonl', 3, 1);",
        )
        .unwrap();

        migrate_to(&mut conn, 2).unwrap();
        assert_eq!(user_version(&conn), 2);
        let text: String = conn
            .query_row("SELECT text FROM memories WHERE uid = 'u1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(text, "kept across v2");
        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH 'kept'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);

        // Same session and line from another file (a subagent log) is now a
        // distinct provenance; the exact same source is still deduped.
        let add = |path: &str| {
            conn.execute(
                "INSERT OR IGNORE INTO provenance (memory_id, origin, harness, session_id,
                     source_path, line, created_at)
                 VALUES (1, 'backfill', 'claude-code', 's1', ?1, 3, 2)",
                [path],
            )
            .unwrap()
        };
        assert_eq!(add("/a.jsonl"), 0);
        assert_eq!(add("/sub/agent.jsonl"), 1);
    }

    #[test]
    fn events_fts_follows_insert_and_delete() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        conn.execute_batch(
            "INSERT INTO sources (harness, path, identity, size, next_offset, updated_at)
             VALUES ('h', '/p', 'i', 1, 1, 0);
             INSERT INTO events (source_id, harness, session_id, line, seq, byte_offset,
                 sidechain, kind, text)
             VALUES (1, 'h', 's', 1, 0, 0, 0, 'user_text', 'zebra crossing');",
        )
        .unwrap();
        let count = |c: &Connection| -> i64 {
            c.query_row(
                "SELECT count(*) FROM events_fts WHERE events_fts MATCH 'zebra'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count(&conn), 1);
        conn.execute("DELETE FROM events", []).unwrap();
        assert_eq!(count(&conn), 0);
    }

    #[test]
    fn v2_data_survives_v3_migration() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 2).unwrap();
        conn.execute_batch(
            "INSERT INTO sources (harness, path, identity, size, next_offset, updated_at)
             VALUES ('h', '/p', 'i', 1, 1, 0);
             INSERT INTO events (source_id, harness, session_id, line, seq, byte_offset,
                 sidechain, kind, text)
             VALUES (1, 'h', 's', 1, 0, 0, 0, 'user_text', 'kept across v3');",
        )
        .unwrap();
        migrate_to(&mut conn, 3).unwrap();
        assert_eq!(user_version(&conn), 3);
        let text: String = conn
            .query_row("SELECT text FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(text, "kept across v3");
        let n: i64 = conn
            .query_row("SELECT count(*) FROM extract_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        assert!(
            conn.execute("INSERT INTO extract_state (id) VALUES (2)", [])
                .is_err()
        );
    }

    #[test]
    fn v3_data_survives_v4_migration() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 3).unwrap();
        conn.execute(
            "INSERT INTO extract_state (id, last_event_id) VALUES (1, 9)",
            [],
        )
        .unwrap();
        migrate_to(&mut conn, 4).unwrap();
        assert_eq!(user_version(&conn), 4);
        let last: i64 = conn
            .query_row("SELECT last_event_id FROM extract_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(last, 9);
        conn.execute(
            "INSERT INTO injections (at, budget, est_tokens, memory_uids, via)
             VALUES (1, 10, 5, '[]', 'cli')",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO injections (at, budget, est_tokens, memory_uids, via)
                 VALUES (1, 10, 5, '[]', 'bogus')",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn v4_data_survives_v5_migration() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 4).unwrap();
        conn.execute_batch(
            "INSERT INTO memories (uid, kind, text, scope_key, confidence, importance,
                 created_at, updated_at, valid_from)
             VALUES ('u', 'fact', 't', 'global', 0.5, 1, 0, 0, 0);
             INSERT INTO anchors (memory_id, path, symbol) VALUES (1, 'a.rs', 'f');",
        )
        .unwrap();
        migrate_to(&mut conn, 5).unwrap();
        assert_eq!(user_version(&conn), 5);
        let (path, reason): (String, Option<String>) = conn
            .query_row("SELECT path, stale_reason FROM anchors", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((path.as_str(), reason), ("a.rs", None));
        conn.execute("UPDATE anchors SET stale_reason = 'symbol changed'", [])
            .unwrap();
    }

    #[test]
    fn v6_index_serves_project_lookups() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 5).unwrap();
        conn.execute_batch(
            "INSERT INTO memories (uid, kind, text, scope_key, scope_project, confidence,
                 importance, created_at, updated_at, valid_from)
             VALUES ('u', 'fact', 't', 'project:/p', '/p', 0.5, 1, 0, 0, 0);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
        let plan: String = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT id FROM memories
                 WHERE (scope_project IS NULL OR scope_project = ?1) AND status = 'active'",
            )
            .unwrap()
            .query_map(["/p"], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join(" | ");
        assert!(plan.contains("memories_project_status"), "{plan}");
    }

    fn dirty(conn: &Connection) -> Vec<i64> {
        conn.prepare("SELECT memory_id FROM mirror_dirty ORDER BY memory_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn v7_triggers_track_changed_memories() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let ins = "INSERT INTO memories (uid, kind, text, scope_key, confidence, importance,
            status, seen_count, created_at, updated_at, valid_from)
            VALUES (?1, 'fact', ?1, 'g', 0.5, 1, 'active', 1, 0, 0, 0)";
        conn.execute(ins, ["a"]).unwrap();
        conn.execute(ins, ["b"]).unwrap();
        assert_eq!(dirty(&conn), vec![1, 2]);
        conn.execute("DELETE FROM mirror_dirty", []).unwrap();
        conn.execute("INSERT INTO anchors (memory_id, path) VALUES (2, 'x')", [])
            .unwrap();
        assert_eq!(dirty(&conn), vec![2]);
        conn.execute("DELETE FROM mirror_dirty", []).unwrap();
        conn.execute("UPDATE anchors SET memory_id = 1", [])
            .unwrap();
        assert_eq!(dirty(&conn), vec![1, 2]);
        conn.execute("DELETE FROM mirror_dirty", []).unwrap();
        conn.execute("DELETE FROM anchors", []).unwrap();
        assert_eq!(dirty(&conn), vec![1]);
        conn.execute("DELETE FROM mirror_dirty", []).unwrap();
        conn.execute(
            "INSERT INTO provenance (memory_id, origin, created_at) VALUES (2, 'backfill', 0)",
            [],
        )
        .unwrap();
        assert_eq!(dirty(&conn), vec![2]);
        conn.execute("DELETE FROM provenance", []).unwrap();
        conn.execute("DELETE FROM memories WHERE id = 2", [])
            .unwrap();
        assert_eq!(dirty(&conn), Vec::<i64>::new());
    }

    #[test]
    fn v7_seeds_existing_memories() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 6).unwrap();
        conn.execute(
            "INSERT INTO memories (uid, kind, text, scope_key, confidence, importance,
                status, seen_count, created_at, updated_at, valid_from)
             VALUES ('a', 'fact', 'a', 'g', 0.5, 1, 'active', 1, 0, 0, 0)",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(dirty(&conn), vec![1]);
    }

    #[test]
    fn v7_injections_survive_v8_with_null_new_columns() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 7).unwrap();
        conn.execute(
            "INSERT INTO injections (at, project, budget, est_tokens, memory_uids, via)
             VALUES (5, '/p', 1500, 100, '[\"a\"]', 'hook')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
        let row: (
            i64,
            i64,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<i64>,
        ) = conn
            .query_row(
                "SELECT at, est_tokens, session_id, pack_text, candidate_count, candidate_tokens
                 FROM injections",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, (5, 100, None, None, None, None));
    }

    #[test]
    fn v10_events_survive_v11_with_null_trace_and_claude_sources_rescan() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 10).unwrap();
        conn.execute(
            "INSERT INTO sources (harness, path, identity, size, next_offset, updated_at)
             VALUES ('claude-code', '/c', 'id', 1, 1, 0), ('codex', '/x', 'id', 1, 1, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO events (source_id, harness, session_id, line, seq, byte_offset,
                 sidechain, kind, text) VALUES (1, 'claude-code', 's', 1, 0, 0, 0, 'user_text', 't')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
        let row: (Option<String>, Option<String>, Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT agent_id, model, input_tokens, cache_creation_tokens FROM events",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(row, (None, None, None, None));
        let ids: Vec<String> = conn
            .prepare("SELECT identity FROM sources ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ids, ["", "id"]);
    }

    #[test]
    fn v11_usage_is_cleared_for_claude_and_rescanned_in_v12() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_to(&mut conn, 11).unwrap();
        conn.execute(
            "INSERT INTO sources (harness, path, identity, size, next_offset, updated_at)
             VALUES ('claude-code', '/c', 'id', 1, 1, 0), ('codex', '/x', 'id', 1, 1, 0)",
            [],
        )
        .unwrap();
        for (src, h) in [(1, "claude-code"), (2, "codex")] {
            conn.execute(
                "INSERT INTO events (source_id, harness, session_id, line, seq, byte_offset,
                     sidechain, kind, text, input_tokens) VALUES (?1, ?2, 's', 1, 0, 0, 0, 'user_text', 't', 9)",
                rusqlite::params![src, h],
            )
            .unwrap();
        }
        migrate(&mut conn).unwrap();
        assert_eq!(user_version(&conn), version());
        let rows: Vec<(Option<String>, Option<i64>)> = conn
            .prepare("SELECT msg_id, input_tokens FROM events ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, [(None, None), (None, Some(9))]);
        let ids: Vec<String> = conn
            .prepare("SELECT identity FROM sources ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ids, ["", "id"]);
    }
}

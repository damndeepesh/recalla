//! Codex and `OpenCode` token usage and model (synthetic records only).

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use recalla::harness::TokenUsage;
use recalla::harness::codex::parse_bytes;
use recalla::ingest::{Options, run};
use recalla::paths;
use recalla::store::Store;
use serde_json::{Value, json};

fn line(v: &Value) -> String {
    format!("{v}\n")
}

fn codex_meta() -> String {
    line(&json!({"type":"session_meta","payload":{"id":"s1","cwd":"/w"}}))
        + &line(&json!({"type":"turn_context","payload":{"cwd":"/w","model":"gpt-test"}}))
}

fn assistant(text: &str) -> String {
    line(
        &json!({"type":"response_item","payload":{"type":"message","role":"assistant",
        "content":[{"type":"output_text","text":text}]}}),
    )
}

fn token_count(info: &Value) -> String {
    line(&json!({"type":"event_msg","payload":{"type":"token_count","info":info}}))
}

fn info(input: u64, cached: u64, output: u64) -> Value {
    let u = json!({"input_tokens":input,"cached_input_tokens":cached,
        "cache_write_input_tokens":0,"output_tokens":output,
        "reasoning_output_tokens":0,"total_tokens":input+output});
    // The cumulative total must never be what is stored.
    json!({"total_token_usage":{"input_tokens":999_999,"output_tokens":999_999},
           "last_token_usage":u})
}

fn parse(text: &str) -> Vec<recalla::harness::Event> {
    parse_bytes(text.as_bytes(), 0, 0, Path::new("/x/rollout-s1.jsonl")).0
}

#[test]
fn codex_usage_is_per_call_net_of_cache_and_on_one_event() {
    let text = codex_meta() + &assistant("a") + &assistant("b") + &token_count(&info(100, 60, 7));
    let events = parse(&text);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0].usage,
        Some(TokenUsage {
            input: Some(40),
            output: Some(7),
            cache_read: Some(60),
            cache_creation: Some(0),
        })
    );
    assert!(events[1].usage.is_none());
    assert!(
        events
            .iter()
            .all(|e| e.model.as_deref() == Some("gpt-test"))
    );
}

#[test]
fn codex_null_info_and_repeated_token_count_do_not_double_count() {
    let text = codex_meta()
        + &assistant("a")
        + &token_count(&info(10, 0, 1))
        + &token_count(&Value::Null)
        + &token_count(&info(10, 0, 1))
        + &assistant("b")
        + &token_count(&info(20, 0, 2));
    let events = parse(&text);
    let sum: u64 = events.iter().filter_map(|e| e.usage?.input).sum();
    assert_eq!(sum, 30);
    assert_eq!(events[1].usage.unwrap().input, Some(20));
}

#[test]
fn codex_missing_fields_stay_null_and_no_model_means_null() {
    let text = line(&json!({"type":"session_meta","payload":{"id":"s1"}}))
        + &assistant("a")
        + &token_count(&json!({"last_token_usage":{"output_tokens":5}}))
        + &token_count(&json!({"last_token_usage":{}}));
    let events = parse(&text);
    let u = events[0].usage.unwrap();
    assert_eq!((u.input, u.output, u.cache_read), (None, Some(5), None));
    assert_eq!(events[0].model, None);
}

#[test]
fn codex_user_events_carry_no_usage_or_model() {
    let user = line(
        &json!({"type":"response_item","payload":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":"hi"}]}}),
    );
    let text = codex_meta() + &user + &assistant("a") + &token_count(&info(5, 0, 1));
    let events = parse(&text);
    assert!(events[0].usage.is_none() && events[0].model.is_none());
    assert!(events[1].usage.is_some());
}

fn options(data: &Path, codex: Option<&Path>, opencode: Option<&Path>) -> Options {
    Options {
        claude_root: None,
        codex_root: codex.map(Path::to_path_buf),
        opencode_root: opencode.map(Path::to_path_buf),
        data_dir: data.to_path_buf(),
        archive: true,
        dry_run: false,
    }
}

fn totals(data: &Path) -> (Option<u64>, usize) {
    let store = Store::open(paths::db_path(data)).unwrap();
    let t = store.agent_traces(None).unwrap();
    (
        t.iter().filter_map(|a| a.input_tokens).reduce(|a, b| a + b),
        t.len(),
    )
}

#[test]
fn rerun_fills_usage_on_already_stored_codex_events() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap().join("codex");
    let dir = root.join("sessions/2026/12/05");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("rollout-s1.jsonl");
    // First pass: the usage record is a rate-limit-only update (null info).
    let head = codex_meta() + &assistant("a");
    fs::write(&file, head.clone() + &token_count(&Value::Null)).unwrap();
    let data = tmp.path().join("data");
    run(&options(&data, Some(&root), None)).unwrap();
    assert_eq!(totals(&data).0, None);
    let before = Store::open(paths::db_path(&data))
        .unwrap()
        .event_count()
        .unwrap();

    // Later the same line holds real usage; the backfill fills the columns.
    fs::write(&file, head + &token_count(&info(50, 10, 3))).unwrap();
    run(&options(&data, Some(&root), None)).unwrap();
    assert_eq!(totals(&data).0, Some(40));
    let after = Store::open(paths::db_path(&data))
        .unwrap()
        .event_count()
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn opencode_usage_flows_to_the_store_and_rerun_fills_old_events() {
    let tmp = tempfile::tempdir().unwrap();
    let oc = tmp.path().join("oc");
    fs::create_dir_all(&oc).unwrap();
    let db = oc.join("opencode.db");
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT NOT NULL, parent_id TEXT, time_created INTEGER NOT NULL);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, data TEXT NOT NULL);
         INSERT INTO session VALUES ('ses_1', '/w', NULL, 1);
         INSERT INTO message VALUES ('msg_1', 'ses_1', 10, '{\"role\":\"assistant\"}');
         INSERT INTO part VALUES ('prt_1', 'msg_1', 'ses_1', 11, '{\"type\":\"text\",\"text\":\"hello there\"}');
         INSERT INTO part VALUES ('prt_2', 'msg_1', 'ses_1', 12, '{\"type\":\"text\",\"text\":\"second part\"}');",
    )
    .unwrap();
    let data = tmp.path().join("data");
    run(&options(&data, None, Some(&oc))).unwrap();
    assert_eq!(totals(&data).0, None);
    let before = Store::open(paths::db_path(&data))
        .unwrap()
        .event_count()
        .unwrap();

    c.execute(
        "UPDATE message SET data = ?1 WHERE id = 'msg_1'",
        [
            json!({"role":"assistant","modelID":"m-x","tokens":{"input":9,"output":2,"reasoning":1,
            "cache":{"read":4,"write":0}}})
            .to_string(),
        ],
    )
    .unwrap();
    run(&options(&data, None, Some(&oc))).unwrap();
    assert_eq!(totals(&data).0, Some(9));
    let after = Store::open(paths::db_path(&data))
        .unwrap()
        .event_count()
        .unwrap();
    assert_eq!(before, after);
}

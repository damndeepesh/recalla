//! Agent identity and token usage captured at ingest (synthetic records).

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use recalla::harness::claude::parse_bytes;
use recalla::ingest::{Options, run};
use recalla::paths;
use recalla::store::Store;
use serde_json::json;

fn line(v: &serde_json::Value) -> String {
    format!("{v}\n")
}

fn assistant(agent: Option<&str>, usage: bool) -> serde_json::Value {
    let mut message = json!({
        "model": "m-test",
        "content": [
            {"type": "text", "text": "hello"},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}
        ],
    });
    if usage {
        message["usage"] = json!({
            "input_tokens": 10, "output_tokens": 20,
            "cache_read_input_tokens": 30, "cache_creation_input_tokens": 40
        });
    }
    let mut rec = json!({
        "type": "assistant", "sessionId": "sess", "uuid": "u1",
        "timestamp": "2026-01-01T00:00:00Z", "isSidechain": agent.is_some(),
        "message": message
    });
    if let Some(a) = agent {
        rec["agentId"] = json!(a);
    }
    rec
}

const MAIN: &str = "/c/projects/p/sess.jsonl";
const SUB: &str = "/c/projects/p/sess/subagents/agent-fromfile.jsonl";

#[test]
fn tokens_and_model_land_on_first_event_only() {
    let bytes = line(&assistant(None, true));
    let (events, _, _) = parse_bytes(bytes.as_bytes(), 0, 0, Path::new(MAIN));
    assert_eq!(events.len(), 2);
    let u = events[0].usage.unwrap();
    assert_eq!(
        (u.input, u.output, u.cache_read, u.cache_creation),
        (Some(10), Some(20), Some(30), Some(40))
    );
    assert!(events[1].usage.is_none());
    assert!(events.iter().all(|e| e.model.as_deref() == Some("m-test")));
    assert!(events.iter().all(|e| e.agent_id.is_none()));
}

#[test]
fn missing_usage_and_user_records_stay_null() {
    let user = json!({"type": "user", "sessionId": "sess", "message": {"content": "hi"}});
    let bytes = format!("{}{}", line(&assistant(None, false)), line(&user));
    let (events, _, _) = parse_bytes(bytes.as_bytes(), 0, 0, Path::new(MAIN));
    assert!(events.iter().all(|e| e.usage.is_none()));
    assert_eq!(events.last().unwrap().model, None);
}

#[test]
fn agent_id_prefers_record_field_then_file_name() {
    let field = line(&assistant(Some("fromfield"), true));
    let (events, _, _) = parse_bytes(field.as_bytes(), 0, 0, Path::new(SUB));
    assert!(
        events
            .iter()
            .all(|e| e.agent_id.as_deref() == Some("fromfield"))
    );

    let plain = line(&assistant(None, true));
    let (events, _, _) = parse_bytes(plain.as_bytes(), 0, 0, Path::new(SUB));
    assert!(
        events
            .iter()
            .all(|e| e.agent_id.as_deref() == Some("fromfile"))
    );

    // Sidechain record in the main file: the field alone identifies it.
    let (events, _, _) = parse_bytes(field.as_bytes(), 0, 0, Path::new(MAIN));
    assert_eq!(events[0].agent_id.as_deref(), Some("fromfield"));
}

#[test]
fn ingest_stores_trace_and_rerun_does_not_duplicate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap().join("claude");
    let dir = root.join("projects/-tmp-p");
    fs::create_dir_all(dir.join("sess/subagents")).unwrap();
    fs::write(dir.join("sess.jsonl"), line(&assistant(None, true))).unwrap();
    fs::write(
        dir.join("sess/subagents/agent-ag1.jsonl"),
        line(&assistant(None, true)),
    )
    .unwrap();
    let data = tmp.path().join("data");
    let opts = Options {
        claude_root: Some(root),
        codex_root: None,
        opencode_root: None,
        data_dir: data.clone(),
        archive: true,
        dry_run: false,
    };
    run(&opts).unwrap();
    let store = Store::open(paths::db_path(&data)).unwrap();
    let traces = store.agent_traces(None).unwrap();
    assert_eq!(traces.len(), 2);
    assert_eq!(traces[0].agent_id, None);
    assert_eq!(traces[1].agent_id.as_deref(), Some("ag1"));
    assert_eq!(traces[1].input_tokens, Some(10));
    assert_eq!(traces[1].tool_calls, 1);
    let before = store.event_count().unwrap();
    drop(store);

    run(&opts).unwrap();
    let store = Store::open(paths::db_path(&data)).unwrap();
    assert_eq!(store.event_count().unwrap(), before);
    assert_eq!(store.agent_traces(None).unwrap().len(), 2);
}

//! `recalla trace` end to end on a synthetic Claude session.

#![allow(clippy::unwrap_used, clippy::assert_is_empty)]

mod common;

use common::Env;
use serde_json::{Value, json};

fn fail(cmd: &str) -> Value {
    json!({"tool": "Bash", "input": {"command": cmd}, "result": "Exit code 1\nboom", "error": true})
}

fn setup() -> Env {
    let env = Env::new();
    env.write_session(&json!({
        "id": "sess-1", "cwd": "/tmp/eval/tr",
        "turns": [
            {"user": "build it"},
            fail("make check"), fail("make check"), fail("make check"),
        ],
    }));
    env.backfill();
    env
}

#[test]
fn text_report_lists_agents_and_findings() {
    let env = setup();
    let (code, out, err) = env.cli(&["trace", "eval-sess-1"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("session claude-code eval-sess-1"), "{out}");
    assert!(out.contains("main"), "{out}");
    assert!(out.contains("injections: 0"), "{out}");
    assert!(out.contains("repeated_failure"), "{out}");
}

#[test]
fn json_schema_fields() {
    let env = setup();
    let (code, out, err) = env.cli(&["trace", "eval-sess-1", "--harness", "claude-code", "--json"]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["session"]["id"], "eval-sess-1");
    let a = &v["agents"][0];
    for k in [
        "id",
        "parent",
        "depth",
        "model",
        "events",
        "tool_calls",
        "errors",
        "tokens",
        "first_ts",
        "last_ts",
        "findings",
    ] {
        assert!(a.get(k).is_some(), "missing {k}: {out}");
    }
    for k in ["input", "output", "cache_read", "cache_creation"] {
        assert!(a["tokens"].get(k).is_some(), "missing tokens.{k}");
    }
    assert!(a["id"].is_null());
    assert_eq!(a["findings"][0]["kind"], "repeated_failure");
    assert!(v["injections"].as_array().unwrap().is_empty());
}

#[test]
fn unknown_session_fails() {
    let env = setup();
    let (code, _, err) = env.cli(&["trace", "nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("unknown session nope"), "{err}");
}

#[test]
fn otlp_file_has_ids_and_nanos() {
    let env = setup();
    let file = env.data.join("t.otlp.json");
    let (code, _, err) = env.cli(&["trace", "eval-sess-1", "--otlp", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let spans = v["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap();
    assert_eq!(spans.len(), 2);
    let root = &spans[0];
    assert_eq!(root["traceId"].as_str().unwrap().len(), 32);
    assert_eq!(root["spanId"].as_str().unwrap().len(), 16);
    assert_eq!(spans[1]["parentSpanId"], root["spanId"]);
    assert_eq!(spans[1]["traceId"], root["traceId"]);
    assert!(
        root["startTimeUnixNano"]
            .as_str()
            .unwrap()
            .parse::<u128>()
            .is_ok()
    );
    assert_eq!(spans[1]["events"][0]["name"], "recalla.finding");
    // Rewriting an existing regular file is allowed.
    let (code, _, err) = env.cli(&["trace", "eval-sess-1", "--otlp", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
}

#[cfg(unix)]
#[test]
fn otlp_refuses_symlink_target() {
    let env = setup();
    let victim = env.data.join("victim.txt");
    std::fs::write(&victim, "keep").unwrap();
    let link = env.data.join("link.json");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let (code, _, err) = env.cli(&["trace", "eval-sess-1", "--otlp", link.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
}

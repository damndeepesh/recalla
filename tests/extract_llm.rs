//! Opt-in LLM extraction end to end with a scripted backend: storage and
//! tagging, dedup against rule memories, resume after a usage limit, and the
//! promise that only redacted text reaches the backend.

#![allow(clippy::unwrap_used)]

mod common;

use std::cell::RefCell;

use common::Env;
use recalla::extract::llm::backend::{Backend, BackendError, Completion};
use recalla::extract::llm::run::{self, Options};
use recalla::model::Status;
use serde_json::{Value, json};

const CWD: &str = "/tmp/eval/llm";

/// Replays `script` one answer per call and records every prompt.
struct Fake {
    script: RefCell<Vec<Result<Completion, BackendError>>>,
    prompts: RefCell<Vec<String>>,
}

impl Fake {
    fn new(script: Vec<Result<Completion, BackendError>>) -> Self {
        Self {
            script: RefCell::new(script),
            prompts: RefCell::default(),
        }
    }
    fn calls(&self) -> usize {
        self.prompts.borrow().len()
    }
}

impl Backend for Fake {
    fn complete(&self, prompt: &str) -> Result<Completion, BackendError> {
        self.prompts.borrow_mut().push(prompt.to_owned());
        self.script.borrow_mut().remove(0)
    }
}

#[allow(clippy::unnecessary_wraps)]
fn answer(items: &Value) -> Result<Completion, BackendError> {
    Ok(Completion {
        answer: json!({ "memories": items }),
        cost_usd: 0.001,
    })
}

fn padding() -> String {
    "We talked through the build setup, the release flow and the layout of the repo. ".repeat(12)
}

fn session(id: &str, first: &str) -> Value {
    json!({"id": id, "cwd": CWD, "turns": [
        {"user": format!("{first} {}", padding())},
        {"assistant": "Understood, I will keep that in mind for the rest of the work."},
    ]})
}

fn llm_memories(env: &Env) -> Vec<recalla::model::Memory> {
    env.active()
        .into_iter()
        .filter(|m| m.text.contains("LLM-"))
        .collect()
}

#[test]
fn proposed_memories_are_stored_capped_and_tagged() {
    let env = Env::new();
    env.write_session(&session("a", "Let's settle the storage layer."));
    env.ingest();
    let fake = Fake::new(vec![answer(&json!([
        {"kind": "decision", "text": "LLM-1 Use SQLite with FTS5 because the engine must stay daemonless.",
         "event": 0, "confidence": 0.99},
        {"kind": "nonsense", "text": "LLM-2 dropped for its kind.", "event": 0},
    ]))]);
    let mut store = env.store();
    let r = run::run(&mut store, &fake, Options::default()).unwrap();
    assert_eq!((r.chunks_sent, r.chunks_failed), (1, 0), "{r:?}");
    assert_eq!(r.proposed_rejected.get("kind"), Some(&1));
    assert!(r.stopped.is_none());

    let found = llm_memories(&env);
    assert_eq!(found.len(), 1);
    assert!(found[0].confidence <= 0.6, "capped until confirmed");
    let (code, why, _) = env.cli(&["why", &found[0].uid[..8]]);
    assert_eq!(code, 0);
    assert!(why.contains("extracted by the LLM extractor"), "{why}");
    let (_, json, _) = env.cli(&["why", &found[0].uid[..8], "--json"]);
    assert!(json.contains(r#""extractor":"llm""#), "{json}");
}

#[test]
fn proposing_what_the_rules_already_found_adds_nothing() {
    let env = Env::new();
    let rule = "Decision for this project: use spaces for indentation.";
    env.write_session(&session("a", rule));
    env.backfill();
    let before = env.active().len();
    assert!(env.active().iter().any(|m| m.text.contains("spaces")));
    let fake = Fake::new(vec![answer(&json!([
        {"kind": "decision", "text": rule, "event": 0},
    ]))]);
    let r = run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(r.memories.new_total(), 0, "{r:?}");
    assert_eq!(r.memories.duplicate_total(), 1);
    assert_eq!(env.active().len(), before);
}

#[test]
fn a_usage_limit_stops_cleanly_and_a_rerun_resumes() {
    let env = Env::new();
    env.write_session(&session("a", "First topic: caching."));
    env.write_session(&session("b", "Second topic: logging."));
    env.ingest();
    let fake = Fake::new(vec![
        answer(
            &json!([{"kind": "fact", "text": "LLM-1 The cache lives in memory only.", "event": 0}]),
        ),
        Err(BackendError::UsageLimit("5-hour limit".into())),
    ]);
    let r = run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(r.chunks_sent, 1);
    assert!(
        r.stopped.as_deref().unwrap().contains("usage limit"),
        "{r:?}"
    );
    assert_eq!(llm_memories(&env).len(), 1);

    let fake = Fake::new(vec![answer(&json!([
        {"kind": "fact", "text": "LLM-2 Logging goes to stderr as plain lines.", "event": 0},
    ]))]);
    let r = run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(fake.calls(), 1, "only the unfinished chunk is sent again");
    assert!(r.stopped.is_none());
    assert_eq!(llm_memories(&env).len(), 2);

    let fake = Fake::new(vec![]);
    run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(fake.calls(), 0, "nothing left to do");
}

#[test]
fn max_chunks_bounds_the_spend() {
    let env = Env::new();
    env.write_session(&session("a", "Topic one."));
    env.write_session(&session("b", "Topic two."));
    env.ingest();
    let plan = run::plan(&mut env.store()).unwrap();
    assert_eq!(plan.chunks, 2);
    let fake = Fake::new(vec![answer(&json!([]))]);
    let r = run::run(
        &mut env.store(),
        &fake,
        Options {
            max_chunks: Some(1),
        },
    )
    .unwrap();
    assert_eq!(fake.calls(), 1);
    assert!(r.stopped.as_deref().unwrap().contains("max-chunks"));
    assert_eq!(run::plan(&mut env.store()).unwrap().chunks, 1);
}

#[test]
fn a_failed_chunk_is_retried_and_counts_toward_max_chunks() {
    let env = Env::new();
    env.write_session(&session("a", "Topic one."));
    env.write_session(&session("b", "Topic two."));
    env.ingest();
    let fake = Fake::new(vec![
        Err(BackendError::Timeout),
        answer(
            &json!([{"kind": "fact", "text": "LLM-B The queue is bounded at 100.", "event": 0}]),
        ),
    ]);
    let r = run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!((r.chunks_sent, r.chunks_failed), (1, 1));
    // The checkpoint stayed before the failed chunk, so a rerun retries it.
    let fake = Fake::new(vec![answer(&json!([])), answer(&json!([]))]);
    run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(fake.calls(), 2, "failed chunk and the one after it");

    let env = Env::new();
    for id in ["a", "b", "c"] {
        env.write_session(&session(id, "Topic."));
    }
    env.ingest();
    let fake = Fake::new(vec![Err(BackendError::Timeout), Err(BackendError::Timeout)]);
    let r = run::run(
        &mut env.store(),
        &fake,
        Options {
            max_chunks: Some(2),
        },
    )
    .unwrap();
    assert_eq!(fake.calls(), 2, "failures count toward the cap");
    assert!(r.stopped.as_deref().unwrap().contains("max-chunks"));
}

#[test]
fn three_failures_in_a_row_end_the_run() {
    let env = Env::new();
    for id in ["a", "b", "c", "d"] {
        env.write_session(&session(id, "Topic."));
    }
    env.ingest();
    let fake = Fake::new(vec![Err(BackendError::Timeout); 4]);
    let r = run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(fake.calls(), 3);
    assert!(r.stopped.as_deref().unwrap().contains("in a row"), "{r:?}");
}

#[test]
fn a_planted_secret_never_reaches_the_backend() {
    let env = Env::new();
    let secret = format!("AKIA{}", "IOSFODNN7EXAMPLE");
    env.write_session(&session(
        "a",
        &format!("Use the key {secret} for the deploy."),
    ));
    env.ingest();
    let fake = Fake::new(vec![answer(&json!([]))]);
    run::run(&mut env.store(), &fake, Options::default()).unwrap();
    assert_eq!(fake.calls(), 1);
    assert!(!fake.prompts.borrow()[0].contains(&secret));
}

#[test]
fn a_rules_rebuild_leaves_llm_memories_alone() {
    let env = Env::new();
    env.write_session(&session("a", "Let's settle the storage layer."));
    env.ingest();
    let fake = Fake::new(vec![answer(&json!([
        {"kind": "decision", "text": "LLM-1 Keep every command a short-lived process.", "event": 0},
    ]))]);
    run::run(&mut env.store(), &fake, Options::default()).unwrap();
    env.extract(true);
    let m = llm_memories(&env);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].status, Status::Active);
}

mod command {
    use std::io::Cursor;

    use recalla::llm_cmd::{Args, execute};

    use super::*;

    fn seeded() -> Env {
        let env = Env::new();
        env.write_session(&session("a", "Let's settle the storage layer."));
        env.ingest();
        env
    }

    fn go(env: &Env, args: &Args, tty: bool, input: &str, fake: &Fake) -> (u8, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = execute(
            &mut env.store(),
            args,
            tty,
            &mut Cursor::new(input.to_owned()),
            fake,
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn refuses_without_yes_when_not_a_terminal() {
        let env = seeded();
        let fake = Fake::new(vec![]);
        let (code, _, err) = go(&env, &Args::default(), false, "y\n", &fake);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("--yes"), "{err}");
        assert_eq!(fake.calls(), 0);
    }

    #[test]
    fn an_interactive_no_cancels_and_a_yes_runs() {
        let env = seeded();
        let fake = Fake::new(vec![answer(&json!([]))]);
        let (code, _, err) = go(&env, &Args::default(), true, "n\n", &fake);
        assert_eq!(code, 0);
        assert!(
            err.contains("cancelled") && err.contains("Only redacted text is sent"),
            "{err}"
        );
        assert_eq!(fake.calls(), 0);
        let (code, out, _) = go(&env, &Args::default(), true, "y\n", &fake);
        assert_eq!((code, fake.calls()), (0, 1), "{out}");
        assert!(out.contains("1 chunks sent"), "{out}");
    }

    #[test]
    fn dry_run_calls_nothing_and_json_reports() {
        let env = seeded();
        let fake = Fake::new(vec![answer(&json!([]))]);
        let args = Args {
            dry_run: true,
            json: true,
            ..Args::default()
        };
        let (code, out, _) = go(&env, &args, false, "", &fake);
        assert_eq!(code, 0);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["chunks"], 1);
        assert_eq!(fake.calls(), 0);
        let args = Args {
            yes: true,
            json: true,
            ..Args::default()
        };
        let (code, out, _) = go(&env, &args, false, "", &fake);
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap()["chunks_sent"],
            1
        );
    }

    #[test]
    fn a_usage_limit_exits_nonzero_with_a_resume_hint() {
        let env = seeded();
        let fake = Fake::new(vec![Err(BackendError::UsageLimit("limit".into()))]);
        let (code, out, _) = go(
            &env,
            &Args {
                yes: true,
                ..Args::default()
            },
            false,
            "",
            &fake,
        );
        assert_eq!(code, 1);
        assert!(out.contains("rerun to continue"), "{out}");
    }

    #[test]
    fn the_cli_dry_run_needs_no_claude() {
        let env = seeded();
        let (code, out, _) = env.cli(&["extract", "--llm", "--dry-run"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("1 chunks"), "{out}");
    }
}

#[test]
fn a_contradicting_proposal_flags_itself_and_never_demotes_an_existing_memory() {
    let env = Env::new();
    env.write_session(&session(
        "a",
        "Decision for this project: use tabs for indentation.",
    ));
    env.backfill();
    let fake = Fake::new(vec![answer(&json!([
        {"kind": "decision", "text": "Decision for this project: use spaces for indentation.", "event": 0},
    ]))]);
    run::run(&mut env.store(), &fake, Options::default()).unwrap();
    let all = env
        .store()
        .all_memories(&[Status::Active, Status::NeedsReverify, Status::Superseded])
        .unwrap();
    let status = |needle: &str| {
        all.iter()
            .find(|m| m.text.contains(needle))
            .map(|m| m.status)
    };
    assert_eq!(
        status("tabs"),
        Some(Status::Active),
        "existing memory untouched"
    );
    assert_eq!(
        status("spaces"),
        Some(Status::NeedsReverify),
        "newcomer flagged"
    );
}

/// One-shot HTTP server that answers like an OpenAI-compatible model server
/// and returns the request it got.
fn fake_model_server(content: &Value) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let body = json!({"choices": [{"message": {"content": content.to_string()}}]}).to_string();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let (mut head, mut len) = (String::new(), 0);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut req = vec![0; len];
        reader.read_exact(&mut req).unwrap();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        reader.get_mut().write_all(reply.as_bytes()).unwrap();
        head + &String::from_utf8(req).unwrap()
    });
    (url, handle)
}

#[test]
fn cli_runs_the_pass_on_a_local_model_server() {
    let env = Env::new();
    env.write_session(&session("a", "Let's settle the storage layer."));
    env.ingest();
    let (url, server) = fake_model_server(&json!({"memories": [
        {"kind": "decision", "text": "LLM-local Keep the index in SQLite so nothing runs as a daemon.",
         "event": 0},
    ]}));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_recalla"))
        .args([
            "extract",
            "--llm",
            "--yes",
            "--no-mirror",
            "--endpoint",
            &url,
        ])
        .args(["--model", "qwen2.5:7b", "--data-dir"])
        .arg(&env.data)
        .output()
        .unwrap();
    let request = server.join().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("on this machine"), "{stderr}");
    assert!(!stderr.contains("subscription"), "{stderr}");
    assert!(request.contains("\"model\":\"qwen2.5:7b\""));
    let stored = llm_memories(&env);
    assert_eq!(stored.len(), 1);
    assert!(stored[0].confidence <= 0.6);
}

#[test]
fn cli_refuses_a_remote_endpoint_before_reading_anything() {
    let env = Env::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_recalla"))
        .args([
            "extract",
            "--llm",
            "--yes",
            "--endpoint",
            "http://10.1.2.3:11434/v1",
        ])
        .args(["--model", "m", "--data-dir"])
        .arg(&env.data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a loopback address"));
    let missing_model = std::process::Command::new(env!("CARGO_BIN_EXE_recalla"))
        .args(["extract", "--llm", "--endpoint", "http://localhost:1/v1"])
        .output()
        .unwrap();
    assert!(!missing_model.status.success());
}

//! Ship gate for the opt-in LLM extractor (plan: extract-llm step 7).
//!
//! The labeled synthetic sessions run through the rules, then through the LLM
//! pass. Labels are matched by stemmed-word containment, because a model
//! paraphrases. The gate: the LLM pass never loses a label the rules found
//! (it only adds), and it produces nothing from the sessions that expect
//! nothing (chit-chat, questions without a mark).
//!
//! - CI replays `tests/fixtures/extract/llm_recorded.json` (deterministic).
//! - `RECORD=1 cargo test --test extract_eval_llm -- --ignored --nocapture`
//!   calls the real `claude` CLI (your subscription, ~1 cent) and rewrites it.

#![allow(clippy::unwrap_used, clippy::cast_precision_loss)]

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;

use common::Env;
use recalla::extract::llm::backend::{Backend, BackendError, ClaudeCli, Completion};
use recalla::extract::llm::run::{self, Options};
use recalla::model::Memory;
use serde_json::{Value, json};

const RECORDED: &str = "tests/fixtures/extract/llm_recorded.json";
/// Sessions whose labels are empty: anything from them is noise.
const NEGATIVE: [&str; 2] = ["chit-chat", "question-no-mark"];

/// The first event of a chunk identifies it (sessions here are one chunk each).
fn key(prompt: &str) -> String {
    let at = prompt.find("\n[0] ").expect("chunk has an event 0") + 5;
    prompt[at..].chars().take(80).collect()
}

struct Replay(BTreeMap<String, Value>);

impl Backend for Replay {
    fn complete(&self, prompt: &str) -> Result<Completion, BackendError> {
        let answer = self.0.get(&key(prompt)).unwrap_or_else(|| {
            panic!(
                "no recorded answer for {:?}; re-record with RECORD=1",
                key(prompt)
            )
        });
        Ok(Completion {
            answer: answer.clone(),
            cost_usd: 0.0,
        })
    }
}

struct Record<'a> {
    live: &'a ClaudeCli,
    log: RefCell<BTreeMap<String, Value>>,
}

impl Backend for Record<'_> {
    fn complete(&self, prompt: &str) -> Result<Completion, BackendError> {
        let done = self.live.complete(prompt)?;
        self.log
            .borrow_mut()
            .insert(key(prompt), done.answer.clone());
        Ok(done)
    }
}

fn stems(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(|w| w.chars().take(4).flat_map(char::to_lowercase).collect())
        .collect()
}

/// A label is found when some memory holds at least 60% of its stemmed words.
fn found(label: &str, memories: &[Memory]) -> bool {
    let want = stems(label);
    !want.is_empty()
        && memories
            .iter()
            .any(|m| stems(&m.text).intersection(&want).count() as f64 >= want.len() as f64 * 0.6)
}

fn labels(sessions: &[Value]) -> Vec<String> {
    sessions
        .iter()
        .flat_map(|s| s["expected"].as_array().unwrap())
        .map(|l| l["contains"].as_str().unwrap().to_owned())
        .collect()
}

fn recall(labels: &[String], memories: &[Memory]) -> (usize, Vec<String>) {
    let missed: Vec<String> = labels
        .iter()
        .filter(|l| !found(l, memories))
        .cloned()
        .collect();
    (labels.len() - missed.len(), missed)
}

fn gate(backend: &dyn Backend) {
    let env = Env::new();
    let sessions = env.write_all();
    env.backfill();
    let labels = labels(&sessions);
    let rules = env.active();
    let (rules_found, _) = recall(&labels, &rules);

    let report = run::run(&mut env.store(), backend, Options::default()).unwrap();
    assert!(report.stopped.is_none(), "{report:?}");
    let all = env.active();
    let (both_found, missed) = recall(&labels, &all);
    let rule_uids: HashSet<&str> = rules.iter().map(|m| m.uid.as_str()).collect();
    let added: Vec<&Memory> = all
        .iter()
        .filter(|m| !rule_uids.contains(m.uid.as_str()))
        .collect();

    println!(
        "labels {}  rules found {rules_found}  rules+llm found {both_found}",
        labels.len()
    );
    println!(
        "llm added {} memories, rejected {:?}",
        added.len(),
        report.proposed_rejected
    );
    for m in &added {
        println!("  + {}: {}", m.kind, m.text);
    }
    for l in &missed {
        println!("  still missing: {l}");
    }

    assert!(both_found >= rules_found, "the LLM pass must only add");
    let noise: Vec<&str> = added
        .iter()
        .filter(|m| {
            m.provenance.iter().any(|p| {
                p.session_id
                    .as_deref()
                    .is_some_and(|s| NEGATIVE.contains(&s))
            })
        })
        .map(|m| m.text.as_str())
        .collect();
    assert!(
        noise.is_empty(),
        "memories from sessions that expect none: {noise:?}"
    );
    assert!(added.iter().all(|m| m.confidence <= 0.6));
}

#[test]
fn recorded_llm_pass_meets_the_ship_gate() {
    let doc: Value = serde_json::from_str(&fs::read_to_string(RECORDED).unwrap()).unwrap();
    let map = doc["answers"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    gate(&Replay(map));
}

#[test]
#[ignore = "calls the real claude CLI; RECORD=1 rewrites the fixture"]
fn live_llm_pass_meets_the_ship_gate() {
    let live = ClaudeCli::new();
    let rec = Record {
        live: &live,
        log: RefCell::default(),
    };
    gate(&rec);
    if std::env::var_os("RECORD").is_some() {
        let doc = json!({"_doc": "Recorded claude answers for tests/extract_eval_llm.rs, keyed by the first event of each chunk. Rewrite with RECORD=1.", "answers": *rec.log.borrow()});
        fs::write(RECORDED, serde_json::to_string_pretty(&doc).unwrap() + "\n").unwrap();
    }
}

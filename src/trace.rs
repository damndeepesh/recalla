//! `recalla trace`: one session's agent tree, injections and findings, as
//! text, stable JSON (`schema: 1`) or OTLP/JSON traces.
//!
//! Only counts, ids, tool-free metadata, uid prefixes and diagnose's redacted
//! samples leave this module; raw transcript text never does. No network.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;

use serde_json::{Value, json};

use crate::diagnose::{self, Finding};
use crate::ops::clean;
use crate::store::{AgentNode, SessionInjection, Store};

/// Harness names a session id is looked up under when none is given.
pub const HARNESSES: [&str; 3] = ["claude-code", "codex", "opencode"];

/// Version of the `--json` document.
pub const SCHEMA: u32 = 1;

/// Everything `trace` reports for one session.
#[derive(Debug)]
pub struct Trace {
    pub harness: String,
    pub session_id: String,
    pub events: u64,
    pub first_ts: i64,
    pub last_ts: i64,
    pub agents: Vec<AgentNode>,
    pub injections: Vec<SessionInjection>,
    /// Findings of this session, all agents.
    pub findings: Vec<Finding>,
}

/// Loads the trace of an exact session id.
///
/// # Errors
/// A message when the session is unknown or the store cannot be read.
pub fn load(store: &Store, session_id: &str, harness: Option<&str>) -> Result<Trace, String> {
    let err = |e: crate::store::StoreError| e.to_string();
    let candidates: &[&str] = match harness {
        Some(h) => &[h],
        None => &HARNESSES,
    };
    for h in candidates {
        let Some(detail) = store.ui_session_detail(h, session_id).map_err(err)? else {
            continue;
        };
        let opts = diagnose::Options {
            session: Some(session_id.to_owned()),
            ..diagnose::Options::default()
        };
        let findings = diagnose::run(store, &opts, 0)
            .map_err(err)?
            .into_iter()
            .filter(|f| f.session_id == session_id && f.harness == *h)
            .collect();
        return Ok(Trace {
            harness: (*h).to_owned(),
            session_id: session_id.to_owned(),
            events: detail.session.event_count,
            first_ts: detail.session.first_ts,
            last_ts: detail.session.last_ts,
            agents: store.agent_tree(session_id).map_err(err)?,
            injections: store.session_injections(session_id).map_err(err)?,
            findings,
        });
    }
    Err(format!("unknown session {}", clean(session_id)))
}

fn agent_label(id: Option<&str>) -> String {
    id.map_or_else(|| "main".to_owned(), clean)
}

fn uid8(uid: &str) -> String {
    uid.chars().take(8).collect()
}

fn findings_of<'a>(t: &'a Trace, agent: Option<&str>) -> impl Iterator<Item = &'a Finding> {
    let agent = agent.map(str::to_owned);
    t.findings.iter().filter(move |f| f.agent_id == agent)
}

fn finding_json(f: &Finding) -> Value {
    json!({
        "kind": f.kind.as_str(),
        "count": f.count,
        "signature": clean(&f.signature),
        "sample": clean(&f.sample),
        "first_line": f.first_line,
        "last_line": f.last_line,
        "resolved": f.resolved,
    })
}

/// The `--json` document.
///
/// ```text
/// { schema: 1, session: {harness, id, events, first_ts, last_ts},
///   agents: [{id|null (main), parent|null (main or root), depth, model|null,
///             events, tool_calls, errors,
///             tokens: {input, output, cache_read, cache_creation} (null = unreported),
///             first_ts, last_ts, findings: [{kind, count, signature, sample,
///             first_line, last_line, resolved}]}],
///   injections: [{at, via, est_tokens, memories: [{uid8, kind, used}]}] }
/// ```
/// Timestamps are unix milliseconds; `used` is `true` or `null`, never `false`.
#[must_use]
pub fn json(t: &Trace) -> Value {
    let agents: Vec<Value> = t
        .agents
        .iter()
        .map(|n| {
            let a = &n.trace;
            json!({
                "id": a.agent_id.as_deref().map(clean),
                "parent": n.parent.as_deref().map(clean),
                "depth": n.depth,
                "model": n.model.as_deref().map(clean),
                "events": a.events,
                "tool_calls": a.tool_calls,
                "errors": a.errors,
                "tokens": {
                    "input": a.input_tokens,
                    "output": a.output_tokens,
                    "cache_read": a.cache_read_tokens,
                    "cache_creation": a.cache_creation_tokens,
                },
                "first_ts": a.first_ts,
                "last_ts": a.last_ts,
                "findings": findings_of(t, a.agent_id.as_deref()).map(finding_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    let injections: Vec<Value> = t
        .injections
        .iter()
        .map(|i| {
            json!({
                "at": i.at,
                "via": clean(&i.via),
                "est_tokens": i.est_tokens,
                "memories": i.memories.iter().map(|m| json!({
                    "uid8": uid8(&m.uid),
                    "kind": m.kind.as_str(),
                    "used": m.used,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "session": {
            "harness": t.harness,
            "id": clean(&t.session_id),
            "events": t.events,
            "first_ts": t.first_ts,
            "last_ts": t.last_ts,
        },
        "agents": agents,
        "injections": injections,
    })
}

fn tok(v: Option<u64>) -> String {
    v.map_or_else(|| "-".to_owned(), |n| n.to_string())
}

fn duration(first: Option<i64>, last: Option<i64>) -> String {
    let Some(ms) = first.zip(last).map(|(a, b)| (b - a).max(0)) else {
        return "-".to_owned();
    };
    match ms {
        0..1000 => format!("{ms}ms"),
        1000..60_000 => format!("{}.{}s", ms / 1000, ms % 1000 / 100),
        _ => format!("{}m{:02}s", ms / 60_000, ms / 1000 % 60),
    }
}

/// Compact human report.
#[must_use]
pub fn text(t: &Trace) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "session {} {} ({} events, {})",
        t.harness,
        clean(&t.session_id),
        t.events,
        duration(Some(t.first_ts), Some(t.last_ts)),
    );
    let _ = writeln!(out, "agents ({})", t.agents.len());
    for n in &t.agents {
        let a = &n.trace;
        let _ = writeln!(
            out,
            "{}{}  {}  events {}  tools {}  errors {}  tokens in {} out {} cache {}/{}  {}",
            "  ".repeat(n.depth as usize + 1),
            agent_label(a.agent_id.as_deref()),
            n.model.as_deref().map_or_else(|| "-".to_owned(), clean),
            a.events,
            a.tool_calls,
            a.errors,
            tok(a.input_tokens),
            tok(a.output_tokens),
            tok(a.cache_read_tokens),
            tok(a.cache_creation_tokens),
            duration(a.first_ts, a.last_ts),
        );
    }
    let mems: usize = t.injections.iter().map(|i| i.memories.len()).sum();
    let used = t
        .injections
        .iter()
        .flat_map(|i| &i.memories)
        .filter(|m| m.used == Some(true))
        .count();
    let est: u64 = t.injections.iter().map(|i| i.est_tokens).sum();
    let _ = writeln!(
        out,
        "injections: {} (~{est} tokens, {mems} memories, {used} used)",
        t.injections.len(),
    );
    if t.findings.is_empty() {
        out.push_str("findings: none\n");
    } else {
        let _ = writeln!(out, "findings ({})", t.findings.len());
        for f in &t.findings {
            let _ = writeln!(
                out,
                "  [{}] {} {} ({}x, {})",
                agent_label(f.agent_id.as_deref()),
                f.kind.as_str(),
                clean(&f.signature),
                f.count,
                if f.resolved { "resolved" } else { "unresolved" },
            );
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Stable `n`-byte hex id derived from `parts`.
fn stable_id(parts: &[&str], n: usize) -> String {
    let mut h = blake3::Hasher::new();
    for p in parts {
        h.update(&u64::try_from(p.len()).unwrap_or(0).to_le_bytes());
        h.update(p.as_bytes());
    }
    hex(&h.finalize().as_bytes()[..n])
}

fn nanos(ms: i64) -> String {
    (i128::from(ms.max(0)) * 1_000_000).to_string()
}

fn attr(key: &str, value: &Value) -> Value {
    json!({"key": key, "value": value})
}

fn s(key: &str, v: &str) -> Value {
    attr(key, &json!({"stringValue": v}))
}

/// OTLP int64 values are JSON strings.
fn i(key: &str, v: u64) -> Value {
    attr(key, &json!({"intValue": v.to_string()}))
}

/// The root span: the session, with one event per injection.
fn root_span(t: &Trace, trace_id: &str, root_id: &str) -> Value {
    let sid = t.session_id.as_str();
    let mut root_events: Vec<Value> = t
        .injections
        .iter()
        .map(|inj| {
            json!({
                "timeUnixNano": nanos(inj.at),
                "name": "recalla.injection",
                "attributes": [
                    s("recalla.via", &clean(&inj.via)),
                    i("recalla.est_tokens", inj.est_tokens),
                    i("recalla.memories", inj.memories.len() as u64),
                ],
            })
        })
        .collect();
    root_events.sort_by_key(|e| {
        e["timeUnixNano"]
            .as_str()
            .and_then(|v| v.parse::<u128>().ok())
    });
    json!({
        "traceId": trace_id,
        "spanId": root_id,
        "name": "recalla.session",
        "kind": 1,
        "startTimeUnixNano": nanos(t.first_ts),
        "endTimeUnixNano": nanos(t.last_ts),
        "attributes": [
            s("recalla.harness", &t.harness),
            s("recalla.session_id", &clean(sid)),
            i("recalla.events", t.events),
        ],
        "events": root_events,
    })
}

/// OTLP/JSON `ExportTraceServiceRequest`: one trace, a root span for the
/// session, one child span per agent. Injections are events on the root,
/// findings are events on their agent's span.
#[must_use]
pub fn otlp(t: &Trace) -> Value {
    let sid = t.session_id.as_str();
    let trace_id = stable_id(&[sid], 16);
    let root_id = stable_id(&[sid, "root"], 8);
    let span_id = |agent: Option<&str>| stable_id(&[sid, "agent", agent.unwrap_or("")], 8);
    let has_main = t.agents.iter().any(|n| n.trace.agent_id.is_none());
    let main_id = span_id(None);

    let mut spans = Vec::with_capacity(t.agents.len() + 1);
    spans.push(root_span(t, &trace_id, &root_id));
    for n in &t.agents {
        let a = &n.trace;
        let start = a.first_ts.unwrap_or(t.first_ts);
        let end = a.last_ts.unwrap_or(t.last_ts);
        let parent = match (&n.parent, &a.agent_id) {
            (Some(p), _) => span_id(Some(p)),
            (None, Some(_)) if has_main => main_id.clone(),
            _ => root_id.clone(),
        };
        let name = agent_label(a.agent_id.as_deref());
        let mut attrs = vec![
            s("gen_ai.agent.id", &name),
            s("gen_ai.agent.name", &name),
            i("recalla.events", a.events),
            i("recalla.tool_calls", a.tool_calls),
            i("recalla.errors", a.errors),
            i("recalla.depth", u64::from(n.depth)),
        ];
        if let Some(m) = &n.model {
            attrs.push(s("gen_ai.request.model", &clean(m)));
        }
        for (key, v) in [
            ("gen_ai.usage.input_tokens", a.input_tokens),
            ("gen_ai.usage.output_tokens", a.output_tokens),
            ("recalla.usage.cache_read_tokens", a.cache_read_tokens),
            (
                "recalla.usage.cache_creation_tokens",
                a.cache_creation_tokens,
            ),
        ] {
            if let Some(v) = v {
                attrs.push(i(key, v));
            }
        }
        let events: Vec<Value> = findings_of(t, a.agent_id.as_deref())
            .map(|f| {
                json!({
                    "timeUnixNano": nanos(end),
                    "name": "recalla.finding",
                    "attributes": [
                        s("recalla.finding.kind", f.kind.as_str()),
                        i("recalla.finding.count", u64::from(f.count)),
                        s("recalla.finding.signature", &clean(&f.signature)),
                        s("recalla.finding.resolved", if f.resolved { "true" } else { "false" }),
                    ],
                })
            })
            .collect();
        spans.push(json!({
            "traceId": trace_id,
            "spanId": span_id(a.agent_id.as_deref()),
            "parentSpanId": parent,
            "name": format!("agent {name}"),
            "kind": 1,
            "startTimeUnixNano": nanos(start),
            "endTimeUnixNano": nanos(end.max(start)),
            "attributes": attrs,
            "events": events,
        }));
    }
    json!({
        "resourceSpans": [{
            "resource": {"attributes": [s("service.name", "recalla")]},
            "scopeSpans": [{
                "scope": {"name": "recalla", "version": env!("CARGO_PKG_VERSION")},
                "spans": spans,
            }],
        }],
    })
}

/// Writes `bytes` to `path` via a sibling temp file and a rename. Refuses a
/// symlink or a non-regular file at `path`; the rename replaces the directory
/// entry itself, so a link planted later is never followed.
///
/// # Errors
/// A message naming the problem.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: io::Error| format!("cannot write {}: {e}", path.display());
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "refusing to write through symlink {}",
                path.display()
            ));
        }
        Ok(m) if !m.is_file() => {
            return Err(format!(
                "{} exists and is not a regular file",
                path.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} is not a file path", path.display()))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".tmp{}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let result = opts
        .open(&tmp)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .and_then(|()| fs::rename(&tmp, path));
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(fail(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_hex() {
        let a = stable_id(&["s1"], 16);
        assert_eq!(a.len(), 32);
        assert_eq!(a, stable_id(&["s1"], 16));
        assert_ne!(a, stable_id(&["s2"], 16));
        assert_eq!(stable_id(&["s1", "x"], 8).len(), 16);
    }

    #[test]
    fn nanos_scale_milliseconds() {
        assert_eq!(nanos(1_500), "1500000000");
        assert_eq!(nanos(-5), "0");
    }

    #[test]
    fn duration_formats() {
        assert_eq!(duration(Some(0), Some(250)), "250ms");
        assert_eq!(duration(Some(0), Some(61_000)), "1m01s");
        assert_eq!(duration(None, Some(1)), "-");
    }

    fn node(id: Option<&str>, parent: Option<&str>, depth: u32) -> AgentNode {
        AgentNode {
            trace: crate::store::AgentTrace {
                session_id: "s".into(),
                agent_id: id.map(str::to_owned),
                events: 1,
                tool_calls: 0,
                errors: 0,
                input_tokens: Some(5),
                output_tokens: None,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                first_ts: Some(1000),
                last_ts: Some(2000),
            },
            parent: parent.map(str::to_owned),
            depth,
            model: Some("m".into()),
        }
    }

    #[test]
    fn otlp_parent_links_follow_the_tree() {
        let t = Trace {
            harness: "claude-code".into(),
            session_id: "s".into(),
            events: 3,
            first_ts: 1000,
            last_ts: 2000,
            agents: vec![
                node(None, None, 0),
                node(Some("a"), None, 1),
                node(Some("b"), Some("a"), 2),
            ],
            injections: vec![],
            findings: vec![],
        };
        let v = otlp(&t);
        let spans = v["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .unwrap();
        assert_eq!(spans.len(), 4);
        assert!(spans[0].get("parentSpanId").is_none());
        assert_eq!(spans[1]["parentSpanId"], spans[0]["spanId"]);
        assert_eq!(spans[2]["parentSpanId"], spans[1]["spanId"]);
        assert_eq!(spans[3]["parentSpanId"], spans[2]["spanId"]);
        assert_eq!(spans[2]["startTimeUnixNano"], "1000000000");
        let j = json(&t);
        assert_eq!(j["agents"][1]["parent"], Value::Null);
        assert_eq!(j["agents"][2]["parent"], "a");
        assert_eq!(j["agents"][0]["tokens"]["input"], 5);
    }
}

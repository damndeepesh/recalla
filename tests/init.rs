//! `recalla init` end to end on synthetic data, with a fake `claude` CLI.

#![allow(clippy::unwrap_used, clippy::assert_is_empty)]

mod common;

use std::ffi::OsString;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use common::Env;
use recalla::init_cmd::{self, Args, ClaudeFinder};
use serde_json::json;

struct Finder(Option<PathBuf>);

impl ClaudeFinder for Finder {
    fn find(&self) -> Option<PathBuf> {
        self.0.clone()
    }
}

struct Setup {
    env: Env,
    settings: PathBuf,
}

fn setup() -> Setup {
    let env = Env::new();
    env.write_session(&json!({
        "id": "init", "cwd": "/tmp/eval/init",
        "turns": [{"user": "Never use unwrap in library code."}],
    }));
    let settings = env.data.with_file_name("settings.json");
    Setup { env, settings }
}

fn args(s: &Setup) -> Args {
    Args {
        yes: true,
        settings: Some(s.settings.clone()),
        root: Some(s.env.root.clone()),
        codex_root: Some(s.env.codex_root.clone()),
        opencode_root: Some(s.env.codex_root.clone()), // no opencode.db there
        data_dir: s.env.data.clone(),
        ..Args::default()
    }
}

fn init(a: &Args, tty: bool, input: &str, finder: Option<PathBuf>) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = init_cmd::execute(
        a,
        tty,
        &mut Cursor::new(input.to_owned()),
        &Finder(finder),
        &mut |argv: Vec<OsString>, mut o: &mut dyn Write, mut e: &mut dyn Write| {
            recalla::cli::run(argv, &mut o, &mut e)
        },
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
fn refuses_without_consent_and_changes_nothing() {
    let s = setup();
    let mut a = args(&s);
    a.yes = false;
    let (code, out, err) = init(&a, false, "", None);
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("without --yes"), "{err}");
    assert!(!s.settings.exists() && !s.env.data.exists());

    let (code, _, _) = init(&a, true, "n\n", None);
    assert_eq!(code, 2);
    assert!(!s.settings.exists() && !s.env.data.exists());
}

#[test]
fn dry_run_prints_the_plan_and_writes_nothing() {
    let s = setup();
    let mut a = args(&s);
    a.dry_run = true;
    a.yes = false;
    let (code, out, _) = init(&a, false, "", None);
    assert_eq!(code, 0);
    assert!(out.contains("recalla init will:"), "{out}");
    assert!(out.contains("dry run: nothing changed"), "{out}");
    assert!(!s.settings.exists() && !s.env.data.exists());
}

#[test]
fn an_interactive_yes_proceeds() {
    let s = setup();
    let mut a = args(&s);
    a.yes = false;
    a.no_mcp = true;
    let (code, out, err) = init(&a, true, "y\n", None);
    assert!(code <= 1, "{out}{err}");
    assert!(out.contains("Proceed? [y/N]"), "{out}");
    assert!(s.settings.exists());
}

/// Runs the real `recalla` binary (hook entries are only recognized when the
/// executable is named `recalla`). `HOME` is a scratch dir, so nothing real is read.
fn init_process(s: &Setup, home: &Path) -> (i32, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_recalla"))
        .args(["init", "--yes", "--no-mcp"])
        .args(["--settings", s.settings.to_str().unwrap()])
        .args(["--root", s.env.root.to_str().unwrap()])
        .args(["--codex-root", s.env.codex_root.to_str().unwrap()])
        .args(["--opencode-root", s.env.codex_root.to_str().unwrap()])
        .args(["--data-dir", s.env.data.to_str().unwrap()])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn full_run_installs_hooks_imports_history_and_is_idempotent() {
    let s = setup();
    let home = tempfile::tempdir().unwrap();
    let (code, out) = init_process(&s, home.path());
    assert!(code <= 1, "{out}");
    for heading in ["== hooks", "== import history", "== check"] {
        assert!(out.contains(heading), "{heading}: {out}");
    }
    assert!(!out.contains("== MCP"), "--no-mcp skips it: {out}");
    let settings = fs::read_to_string(&s.settings).unwrap();
    assert_eq!(
        settings.matches("hook session-start").count(),
        1,
        "{settings}"
    );
    let memories = s.env.active();
    assert!(
        memories.iter().any(|m| m.text.contains("Never use unwrap")),
        "history not imported: {memories:?}"
    );

    let (code, out) = init_process(&s, home.path());
    assert!(code <= 1, "{out}");
    assert_eq!(
        fs::read_to_string(&s.settings).unwrap(),
        settings,
        "hooks duplicated"
    );
    assert_eq!(s.env.active().len(), memories.len());
}

#[test]
fn missing_claude_cli_prints_the_registration_command() {
    let s = setup();
    let mut a = args(&s);
    a.no_hooks = true;
    a.no_backfill = true;
    // Hooks are skipped, so doctor (the last step) rightly reports a problem.
    let (code, out, _) = init(&a, false, "", None);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("claude CLI not found"), "{out}");
    assert!(
        out.contains("claude mcp add --scope user recalla --"),
        "{out}"
    );
    assert!(
        out.contains("[mcp_servers.recalla]"),
        "codex snippet: {out}"
    );
}

#[test]
fn skip_flags_skip_their_steps() {
    let s = setup();
    let mut a = args(&s);
    (a.no_hooks, a.no_backfill, a.no_mcp) = (true, true, true);
    let (_, out, _) = init(&a, false, "", None);
    for heading in ["== hooks", "== import history", "== MCP"] {
        assert!(!out.contains(heading), "{heading}: {out}");
    }
    assert!(!s.settings.exists());
}

#[cfg(unix)]
mod fake_claude {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("claude");
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn registers_the_mcp_server_through_the_claude_cli() {
        let s = setup();
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("args.txt");
        let claude = script(bin.path(), &format!("echo \"$@\" > '{}'", log.display()));
        let mut a = args(&s);
        a.no_hooks = true;
        a.no_backfill = true;
        let (_, out, err) = init(&a, false, "", Some(claude));
        assert!(out.contains("registered with Claude Code"), "{out}{err}");
        let got = fs::read_to_string(&log).unwrap();
        assert!(got.starts_with("mcp add --scope user recalla -- "), "{got}");
        assert!(got.trim_end().ends_with(" mcp"), "{got}");
    }

    #[test]
    fn already_registered_counts_as_done_and_failure_prints_the_command() {
        let s = setup();
        let bin = tempfile::tempdir().unwrap();
        let mut a = args(&s);
        a.no_hooks = true;
        a.no_backfill = true;

        let claude = script(
            bin.path(),
            "echo 'MCP server recalla already exists' >&2; exit 1",
        );
        let (_, out, _) = init(&a, false, "", Some(claude));
        assert!(out.contains("already registered"), "{out}");

        let claude = script(bin.path(), "echo boom >&2; exit 3");
        let (code, out, err) = init(&a, false, "", Some(claude));
        assert_eq!(code, 1);
        assert!(out.contains("FAILED MCP server"), "{out}");
        assert!(
            err.contains("claude mcp add --scope user recalla --"),
            "{err}"
        );
    }
}

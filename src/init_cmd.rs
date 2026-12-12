//! `recalla init`: one command from a fresh install to a verified setup (D-039).
//!
//! It composes the existing commands (`hooks install`, `backfill`, MCP
//! registration, `doctor`) behind one consent prompt. Local only: nothing here
//! touches the network, and Codex's config is never edited (the snippet is
//! printed instead).

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::hooks_cfg;

const OK: u8 = 0;
const SOME_FAILED: u8 = 1;
const USAGE: u8 = 2;
/// Longest `claude mcp add` may run before it is killed.
const MCP_TIMEOUT: Duration = Duration::from_secs(20);

/// What the user asked for.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)] // one bool per CLI flag
pub struct Args {
    pub yes: bool,
    pub dry_run: bool,
    pub no_hooks: bool,
    pub no_backfill: bool,
    pub no_mcp: bool,
    pub file_recall: bool,
    pub settings: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
    pub opencode_root: Option<PathBuf>,
    pub data_dir: PathBuf,
}

/// Runs one `recalla` subcommand (the CLI entry point) with the given output sinks.
pub type RunFn<'a> = dyn FnMut(Vec<OsString>, &mut dyn Write, &mut dyn Write) -> u8 + 'a;

/// Where `claude` is found, if anywhere. Injected so tests never spawn the real CLI.
pub trait ClaudeFinder {
    fn find(&self) -> Option<PathBuf>;
}

/// Looks `claude` up on `PATH`.
pub struct OnPath;

impl ClaudeFinder for OnPath {
    fn find(&self) -> Option<PathBuf> {
        find_on_path("claude", std::env::var_os("PATH")?.as_os_str())
    }
}

fn find_on_path(name: &str, path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    let candidates: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(path_var)
        .flat_map(|d| candidates.iter().map(move |c| d.join(c)))
        .find(|p| p.is_file())
}

/// Runs the setup. `run` executes one `recalla` subcommand (the CLI entry
/// point), so each step is exactly the command a user could type.
pub fn execute(
    args: &Args,
    tty: bool,
    stdin: &mut dyn BufRead,
    finder: &dyn ClaudeFinder,
    run: &mut RunFn<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let exe = match crate::paths::current_exe() {
        Ok(e) => e,
        Err(e) => {
            let _ = writeln!(err, "error: cannot locate the recalla binary: {e}");
            return USAGE;
        }
    };
    let claude = finder.find();
    let _ = write!(out, "{}", plan_text(args, claude.as_deref()));
    if args.dry_run {
        let _ = writeln!(out, "\ndry run: nothing changed");
        return OK;
    }
    if !args.yes && !confirmed(tty, stdin, out, err) {
        return USAGE;
    }

    let mut failed = false;
    let data = args.data_dir.as_os_str();
    if !args.no_hooks {
        let _ = writeln!(out, "\n== hooks");
        let mut a = vec![os("recalla"), os("hooks"), os("install")];
        if let Some(s) = &args.settings {
            a.extend([os("--settings"), s.as_os_str().to_owned()]);
        }
        if args.file_recall {
            a.push(os("--file-recall"));
        }
        let code = run(a, out, err);
        step(out, &mut failed, "Claude Code hooks", code);
    }
    if !args.no_backfill {
        let _ = writeln!(out, "\n== import history");
        let mut a = vec![
            os("recalla"),
            os("backfill"),
            os("--data-dir"),
            data.to_owned(),
        ];
        for (flag, p) in [
            ("--root", &args.root),
            ("--codex-root", &args.codex_root),
            ("--opencode-root", &args.opencode_root),
        ] {
            if let Some(p) = p {
                a.extend([os(flag), p.as_os_str().to_owned()]);
            }
        }
        let code = run(a, out, err);
        step(out, &mut failed, "session history imported", code);
    }
    if !args.no_mcp {
        let _ = writeln!(out, "\n== MCP");
        let code = register_mcp(claude.as_deref(), &exe, out, err);
        step(out, &mut failed, "MCP server", code);
    }
    let _ = writeln!(out, "\n== check");
    let mut a = vec![
        os("recalla"),
        os("doctor"),
        os("--data-dir"),
        data.to_owned(),
    ];
    if let Some(s) = &args.settings {
        a.extend([os("--settings"), s.as_os_str().to_owned()]);
    }
    let code = run(a, out, err);
    step(out, &mut failed, "doctor", code);

    let _ = writeln!(
        out,
        "\n{}\nStart a new Claude Code session: its first prompt gets your memory pack.\nOpen the dashboard with `recalla ui`.",
        if failed {
            "Setup finished with problems (see FAILED above)."
        } else {
            "Setup complete."
        }
    );
    if failed { SOME_FAILED } else { OK }
}

/// Prints one step's outcome and records a failure.
fn step(out: &mut dyn Write, failed: &mut bool, name: &str, code: u8) {
    let _ = writeln!(
        out,
        "{} {name}",
        if code == OK { "ok    " } else { "FAILED" }
    );
    *failed |= code != OK;
}

fn os(s: &str) -> OsString {
    OsString::from(s)
}

fn plan_text(args: &Args, claude: Option<&Path>) -> String {
    let mut t = String::from("recalla init will:\n");
    let mut n = 0;
    let mut line = |s: String| {
        n += 1;
        let _ = writeln!(t, "  {n}. {s}");
    };
    if !args.no_hooks {
        let target = args.settings.as_ref().map_or_else(
            || "~/.claude/settings.json".to_owned(),
            |p| p.display().to_string(),
        );
        line(format!(
            "install Claude Code hooks in {target} (a backup is kept; recalla hooks uninstall removes them)"
        ));
    }
    if !args.no_backfill {
        line("import your Claude Code, Codex and opencode session history and extract memories (raw sessions are archived locally; nothing leaves this machine)".to_owned());
    }
    if !args.no_mcp {
        line(match claude {
            Some(_) => {
                "register the MCP server with Claude Code (`claude mcp add --scope user recalla`)"
                    .to_owned()
            }
            None => {
                "print the MCP registration command (the `claude` CLI is not on PATH)".to_owned()
            }
        });
    }
    line("check the result with `recalla doctor`".to_owned());
    t
}

fn confirmed(tty: bool, stdin: &mut dyn BufRead, out: &mut dyn Write, err: &mut dyn Write) -> bool {
    if !tty {
        let _ = writeln!(
            err,
            "error: refusing to change your setup without --yes (not a terminal)"
        );
        return false;
    }
    let _ = write!(out, "\nProceed? [y/N] ");
    let _ = out.flush();
    let mut line = String::new();
    stdin.read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

/// Registers the MCP server with Claude Code, or prints how. Codex gets the
/// snippet only.
fn register_mcp(claude: Option<&Path>, exe: &Path, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let cmd_text = hooks_cfg::mcp_claude_command(exe);
    let code = match claude {
        None => {
            let _ = writeln!(
                out,
                "claude CLI not found; register the MCP server yourself:\n  {cmd_text}"
            );
            OK
        }
        Some(claude) => match run_mcp_add(claude, exe) {
            Ok(McpResult::Added) => {
                let _ = writeln!(out, "registered with Claude Code");
                OK
            }
            Ok(McpResult::AlreadyThere) => {
                let _ = writeln!(out, "already registered with Claude Code");
                OK
            }
            Err(e) => {
                let _ = writeln!(
                    err,
                    "error: `claude mcp add` failed: {e}\nrun it yourself:\n  {cmd_text}"
                );
                SOME_FAILED
            }
        },
    };
    let _ = writeln!(
        out,
        "Codex (optional): add this to ~/.codex/config.toml\n{}",
        hooks_cfg::mcp_codex_toml(exe)
    );
    code
}

enum McpResult {
    Added,
    AlreadyThere,
}

fn run_mcp_add(claude: &Path, exe: &Path) -> Result<McpResult, String> {
    let mut child = Command::new(claude)
        .args(["mcp", "add", "--scope", "user", "recalla", "--"])
        .arg(exe)
        .arg("mcp")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if start.elapsed() > MCP_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".to_owned());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if status.success() {
        Ok(McpResult::Added)
    } else if text.to_lowercase().contains("already exists") {
        Ok(McpResult::AlreadyThere)
    } else {
        Err(text.lines().next().unwrap_or("unknown error").to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_lists_only_the_requested_steps() {
        let mut a = Args {
            data_dir: PathBuf::from("/d"),
            ..Args::default()
        };
        let all = plan_text(&a, Some(Path::new("/bin/claude")));
        assert!(all.contains("1. install Claude Code hooks"));
        assert!(all.contains("2. import your Claude Code, Codex and opencode"));
        assert!(all.contains("3. register the MCP server with Claude Code"));
        assert!(all.contains("4. check the result"));
        a.no_hooks = true;
        a.no_mcp = true;
        let some = plan_text(&a, None);
        assert!(!some.contains("hooks"));
        assert!(!some.contains("MCP"));
        assert!(some.contains("1. import"));
    }

    #[test]
    fn plan_says_when_claude_is_missing() {
        let a = Args::default();
        assert!(plan_text(&a, None).contains("`claude` CLI is not on PATH"));
    }

    #[test]
    fn find_on_path_picks_the_first_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        std::fs::write(dir.path().join(name), "").unwrap();
        let path = std::env::join_paths([Path::new("/nonexistent-dir"), dir.path()]).unwrap();
        assert_eq!(find_on_path("claude", &path), Some(dir.path().join(name)));
        assert_eq!(find_on_path("nope", &path), None);
    }
}

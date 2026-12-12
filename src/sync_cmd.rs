//! `recalla sync`: exchange team memories through a plain git repo.
//!
//! `git pull --rebase`, import, retract, export, commit, `git push`. Git is
//! reached through the [`Git`] trait so tests can run against local bare
//! repos (or a fake) without a network. A failed rebase is aborted and its
//! conflicting files are listed; nothing is ever resolved automatically.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::store::Store;
use crate::team::{self, TEAM_DIR};

const OK: u8 = 0;
const SOME_FAILED: u8 = 1;
const USAGE: u8 = 2;

/// What the user asked for.
#[derive(Debug, Clone)]
pub struct Args {
    pub repo: PathBuf,
    pub dry_run: bool,
    /// Portable project ids the user approved for import (see `team::allow`).
    /// Projects the user shares from are approved implicitly.
    pub allowed: Vec<String>,
}

/// Result of one git invocation.
#[derive(Debug, Clone)]
pub struct GitOut {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `git <args>` inside a repo. Injected so tests control what git does.
pub trait Git {
    /// # Errors
    /// The process could not be started.
    fn run(&self, repo: &Path, args: &[&str]) -> io::Result<GitOut>;
}

/// The real `git` on `PATH`; never prompts for credentials.
pub struct SystemGit;

impl Git for SystemGit {
    fn run(&self, repo: &Path, args: &[&str]) -> io::Result<GitOut> {
        let o = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()?;
        Ok(GitOut {
            ok: o.status.success(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        })
    }
}

/// Runs `sync`. `author` is the `git config user.name` recorded in exported files.
pub fn execute(
    args: &Args,
    git: &dyn Git,
    store: &mut Store,
    author: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    match run(args, git, store, author, out, err) {
        Ok(code) => code,
        Err(msg) => {
            let _ = writeln!(err, "error: {msg}");
            SOME_FAILED
        }
    }
}

fn g(git: &dyn Git, repo: &Path, args: &[&str]) -> Result<GitOut, String> {
    git.run(repo, args)
        .map_err(|e| format!("cannot run git: {e}"))
}

/// Like [`g`] but a non-zero exit is an error carrying git's message.
fn g_ok(git: &dyn Git, repo: &Path, args: &[&str]) -> Result<GitOut, String> {
    let o = g(git, repo, args)?;
    if o.ok {
        Ok(o)
    } else {
        Err(format!("git {} failed: {}", args[0], o.stderr.trim()))
    }
}

/// Paths git reports as changed outside the team directory.
fn unrelated_changes(status: &str) -> Vec<String> {
    let prefix = format!("{TEAM_DIR}/");
    status
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.rsplit(" -> ").next().unwrap_or(p).trim_matches('"'))
        .filter(|p| !p.starts_with(&prefix))
        .map(str::to_owned)
        .collect()
}

fn count_files(repo: &Path) -> usize {
    team::team_files(repo).map_or(0, |(f, _)| f.len())
}

/// Brings the repo up to date. `Ok(false)` means the rebase failed and was
/// aborted (already reported on `err`).
fn pull(git: &dyn Git, repo: &Path, err: &mut dyn Write) -> Result<bool, String> {
    let has_head = g(git, repo, &["rev-parse", "--verify", "-q", "HEAD"])?.ok;
    let has_upstream = has_head
        && g(
            git,
            repo,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        )?
        .ok;
    let branch = g(git, repo, &["symbolic-ref", "--short", "HEAD"])?
        .stdout
        .trim()
        .to_owned();
    let pull: Option<Vec<&str>> = if has_upstream {
        Some(vec!["pull", "--rebase", "--autostash"])
    } else if !branch.is_empty()
        && g(
            git,
            repo,
            &["ls-remote", "--exit-code", "--heads", "origin", &branch],
        )?
        .ok
    {
        // A clone made while the remote was empty has no upstream yet.
        Some(vec!["pull", "--rebase", "--autostash", "origin", &branch])
    } else {
        None
    };
    if let Some(pull_args) = pull {
        let pull = g(git, repo, &pull_args)?;
        if !pull.ok {
            let files = g(git, repo, &["diff", "--name-only", "--diff-filter=U"])?.stdout;
            let _ = g(git, repo, &["rebase", "--abort"]);
            let _ = writeln!(
                err,
                "error: git pull --rebase failed; rebase aborted, nothing changed."
            );
            let files: Vec<&str> = files.lines().filter(|l| !l.is_empty()).collect();
            if files.is_empty() {
                let _ = writeln!(err, "{}", pull.stderr.trim());
            } else {
                let _ = writeln!(err, "conflicting files (resolve them in the repo by hand):");
                for f in files {
                    let _ = writeln!(err, "  {f}");
                }
            }
            return Ok(false);
        }
    }
    Ok(true)
}

/// `sync: N memories` for the staged paths, or `None` when nothing is staged.
/// Only `.md` files are memories; anything else is the team directory's own
/// settings (`.gitattributes`, D-047).
fn commit_message(staged: &str) -> Option<String> {
    let files: Vec<&str> = staged.lines().filter(|l| !l.is_empty()).collect();
    if files.is_empty() {
        return None;
    }
    let n = files
        .iter()
        .filter(|f| {
            std::path::Path::new(f)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        })
        .count();
    Some(if n == files.len() {
        format!("sync: {n} memories")
    } else {
        format!("sync: {n} memories, team settings")
    })
}

fn run(
    args: &Args,
    git: &dyn Git,
    store: &mut Store,
    author: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, String> {
    let repo = args.repo.as_path();
    if !repo.is_dir() {
        let _ = writeln!(err, "error: {} is not a directory", repo.display());
        return Ok(USAGE);
    }
    if !g(git, repo, &["rev-parse", "--is-inside-work-tree"])?.ok {
        let _ = writeln!(err, "error: {} is not a git repository", repo.display());
        return Ok(USAGE);
    }
    let dirty = unrelated_changes(&g_ok(git, repo, &["status", "--porcelain"])?.stdout);
    if !dirty.is_empty() {
        let _ = writeln!(
            err,
            "error: the repo has uncommitted changes outside {TEAM_DIR}/; commit or stash them first:"
        );
        for p in &dirty {
            let _ = writeln!(err, "  {p}");
        }
        return Ok(SOME_FAILED);
    }

    if args.dry_run {
        let shared = store.shared_docs().map_err(|e| e.to_string())?.len();
        let gone = team::retract_candidates(store, repo, author).map_err(|e| e.to_string())?;
        let _ = writeln!(
            out,
            "dry run (no pull, no writes):\n  would import: up to {} team file(s) now in {TEAM_DIR}/ (more may arrive with the pull)\n  would export: up to {shared} shared memor{}\n  would remove: {} team file(s) for unshared memories\n  would then commit and push",
            count_files(repo),
            if shared == 1 { "y" } else { "ies" },
            gone.len()
        );
        for f in &gone {
            let _ = writeln!(out, "    - {}", f.display());
        }
        return Ok(OK);
    }

    if !pull(git, repo, err)? {
        return Ok(SOME_FAILED);
    }

    let mut allowed: std::collections::BTreeSet<String> = args.allowed.iter().cloned().collect();
    allowed.extend(team::shared_pids(store).map_err(|e| e.to_string())?);
    let imp = team::import(store, repo, &allowed).map_err(|e| e.to_string())?;
    let _ = writeln!(
        out,
        "imported {} new, {} dormant, {} already known",
        imp.imported, imp.dormant, imp.existing
    );
    if imp.adopted > 0 {
        let _ = writeln!(out, "adopted {} dormant into a local project", imp.adopted);
    }
    for id in &imp.held {
        let _ = writeln!(
            err,
            "held {id}: matches a local checkout but is not approved; \
             run `recalla sync --repo <dir> --allow {id}` to accept its team memories"
        );
    }
    for s in &imp.skipped {
        let _ = writeln!(err, "skipped {}: {}", s.what, s.reason);
    }
    let removed = team::retract(store, repo, author).map_err(|e| e.to_string())?;
    let exp = team::export(store, repo, author).map_err(|e| e.to_string())?;
    let _ = writeln!(
        out,
        "exported {} written, {} unchanged, {} removed",
        exp.written.len(),
        exp.unchanged,
        removed.len()
    );
    for s in &exp.skipped {
        let _ = writeln!(err, "not exported {}: {}", s.what, s.reason);
    }

    // Everything outside the team directory was verified clean above.
    g_ok(git, repo, &["add", "-A"])?;
    let staged = g_ok(git, repo, &["diff", "--cached", "--name-only"])?.stdout;
    if let Some(msg) = commit_message(&staged) {
        g_ok(git, repo, &["commit", "-q", "-m", &msg])?;
        let _ = writeln!(out, "committed: {msg}");
    }
    if g(git, repo, &["rev-parse", "--verify", "-q", "HEAD"])?.ok {
        let p = g(git, repo, &["push", "-q", "-u", "origin", "HEAD"])?;
        if !p.ok {
            let _ = writeln!(
                err,
                "error: git push failed ({}); run `recalla sync` again",
                p.stderr.trim()
            );
            return Ok(SOME_FAILED);
        }
        let _ = writeln!(out, "pushed");
    } else {
        let _ = writeln!(out, "nothing to share yet");
    }
    Ok(OK)
}

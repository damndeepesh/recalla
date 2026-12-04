//! Team sharing helpers: a project id that means the same thing on every
//! teammate's machine.
//!
//! Local project keys are absolute paths, which are meaningless elsewhere.
//! The portable id is the normalized `origin` remote, e.g. `github.com/org/app`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use crate::mirror::{self, format, taint};
use crate::model::{self, Anchor, Kind, NewMemory, Origin, Provenance, Scope, Status};
use crate::pack::one_line;
use crate::redact::{redact, redact_path};
use crate::store::{FullMemory, Store, StoreError};

/// Directory under the shared repo that holds team files.
pub const TEAM_DIR: &str = "recalla";
/// Longest echoed parse message in a report.
const MSG_MAX: usize = 120;

/// Normalizes a git remote URL to `host/path` (lowercase, no
/// credentials, port, `.git` suffix or trailing slash). `None` if it isn't a
/// recognizable remote.
#[must_use]
pub fn normalize_remote(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        // Drop an explicit port (`host:22`); IPv6 literals are not supported.
        (host.split(':').next()?, path)
    } else {
        // scp-like: [user@]host:path
        let (authority, path) = url.split_once(':')?;
        if authority.contains('/') {
            return None;
        }
        (authority.rsplit('@').next()?, path)
    };
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if host.is_empty() || path.is_empty() || path.split('/').any(|p| p.is_empty() || p == "..") {
        return None;
    }
    // Hosting services treat the whole path case-insensitively.
    Some(format!("{host}/{path}").to_ascii_lowercase())
}

/// Portable id of the repository at `dir`, from its `origin` remote. `None`
/// if `dir` isn't a git checkout, has no `origin`, or git isn't available.
#[must_use]
pub fn portable_id(dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    normalize_remote(std::str::from_utf8(&out.stdout).ok()?)
}

/// The local project key (an absolute path) whose repository matches the
/// portable `id`, among `known` project keys. First match in order wins.
#[must_use]
pub fn local_project_for<'a>(id: &str, known: &'a [String]) -> Option<&'a str> {
    known
        .iter()
        .find(|k| portable_id(Path::new(k)).as_deref() == Some(id))
        .map(String::as_str)
}

/// Why a team operation failed as a whole (single bad files are reported, not
/// raised).
#[derive(Debug, Error)]
pub enum TeamError {
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> TeamError {
    let path = path.to_owned();
    move |source| TeamError::Io { path, source }
}

/// A memory or file left out, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Memory uid (export) or file path (import).
    pub what: String,
    pub reason: String,
}

/// Result of [`export`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// Team files created or changed.
    pub written: Vec<PathBuf>,
    /// Files already up to date.
    pub unchanged: usize,
    pub skipped: Vec<Skipped>,
}

/// Result of [`import`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// New memories mapped to a local project.
    pub imported: usize,
    /// New memories whose project has no local checkout yet (kept under the
    /// portable id, never injected).
    pub dormant: usize,
    /// Memories already present (only their team provenance may have grown).
    pub existing: usize,
    pub skipped: Vec<Skipped>,
}

/// `git config user.name` in `dir`, or `unknown`.
#[must_use]
pub fn git_author(dir: &Path) -> String {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "user.name"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn skip(what: impl Into<String>, reason: impl Into<String>) -> Skipped {
    Skipped {
        what: what.into(),
        reason: reason.into(),
    }
}

/// A repo-relative anchor path: absolute paths under the project are made
/// relative, any other absolute or escaping path is dropped.
fn portable_path(path: &str, project: &str) -> Option<String> {
    let rel = Path::new(path)
        .strip_prefix(project)
        .map_or(path, |p| p.to_str().unwrap_or(""));
    let p = Path::new(rel);
    let ok = !rel.is_empty()
        && !p.is_absolute()
        && !rel.starts_with(['/', '\\'])
        && !rel.contains(':')
        && p.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    ok.then(|| rel.to_owned())
}

/// The text as it appears in a team file: project path made relative, redacted.
fn team_text(text: &str, key: &str) -> String {
    redact(&text.replace(key, ".")).text.into_owned()
}

/// The shareable form of one memory: no transcript traces, redacted, scoped
/// to the portable project id, with one `team` provenance entry.
fn team_doc(
    doc: &FullMemory,
    shared_at: i64,
    key: &str,
    pid: &str,
    author: &str,
) -> Result<FullMemory, &'static str> {
    let m = &doc.memory;
    let text = team_text(&m.text, key);
    let scope = Scope::Project(pid.to_owned());
    let clean = |s: &Option<String>| s.as_deref().map(|s| redact(s).text.into_owned());
    let anchors = m
        .anchors
        .iter()
        .filter_map(|a| {
            Some(Anchor {
                path: redact_path(&portable_path(&a.path, key)?).text.into_owned(),
                symbol: clean(&a.symbol),
                lang: clean(&a.lang),
                content_hash: clean(&a.content_hash),
                git_commit: clean(&a.git_commit),
            })
        })
        .collect::<Vec<_>>();
    let out = FullMemory {
        memory: model::Memory {
            uid: model::uid(m.kind, &scope, &text),
            kind: m.kind,
            text,
            scope,
            confidence: m.confidence,
            importance: m.importance,
            status: Status::Active,
            superseded_by: None,
            seen_count: 1,
            created_at: m.created_at,
            updated_at: m.created_at,
            valid_from: m.created_at,
            valid_to: None,
            provenance: vec![Provenance {
                harness: Some(redact(author).text.into_owned()),
                ..Provenance::new(Origin::Team)
            }],
            stale_reason: None,
            anchors,
        },
        provenance_at: vec![shared_at],
        stale: vec![None; m.anchors.len()],
    };
    // Same gate as `rebuild`: what we write must survive `redact` unchanged.
    match taint(&out) {
        Some(_) => Err("redaction would still alter the file"),
        None => Ok(out),
    }
}

/// Writes one team file per shared, live memory under
/// `<repo>/recalla/<project-slug>/<uid>.md`. Files whose content is already
/// current are left untouched. Memories whose project has no git `origin`,
/// and non-project scopes, are skipped with a reason.
///
/// # Errors
/// Store or file-system failure.
pub fn export(store: &Store, repo: &Path, author: &str) -> Result<ExportReport, TeamError> {
    let mut report = ExportReport::default();
    let mut ids: HashMap<String, Option<String>> = HashMap::new();
    for (doc, at) in store.shared_docs()? {
        let m = &doc.memory;
        let uid8 = m.uid.chars().take(8).collect::<String>();
        let Scope::Project(key) = &m.scope else {
            report.skipped.push(skip(uid8, "not project-scoped"));
            continue;
        };
        let pid = ids
            .entry(key.clone())
            .or_insert_with(|| portable_id(Path::new(key)))
            .clone();
        let Some(pid) = pid else {
            report.skipped.push(skip(
                uid8,
                "project has no git origin remote (no portable id)",
            ));
            continue;
        };
        let team = match team_doc(&doc, at, key, &pid, author) {
            Ok(t) => t,
            Err(why) => {
                report.skipped.push(skip(uid8, why));
                continue;
            }
        };
        let dir = repo.join(TEAM_DIR).join(mirror::project_slug(&pid));
        let path = dir.join(format!("{}.md", team.memory.uid));
        let body = format::render(&team);
        if fs::read_to_string(&path).is_ok_and(|old| old == body) {
            report.unchanged += 1;
            continue;
        }
        fs::create_dir_all(&dir).map_err(io_err(&dir))?;
        fs::write(&path, body).map_err(io_err(&path))?;
        report.written.push(path);
    }
    Ok(report)
}

/// Team files this machine wrote for memories that are no longer shared
/// (unshared, archived or superseded). Files that came from teammates are
/// never listed: memories that exist only through an import have no local provenance.
///
/// # Errors
/// Store failure.
pub fn retract_candidates(store: &Store, repo: &Path) -> Result<Vec<PathBuf>, TeamError> {
    let mut ids: HashMap<String, Option<String>> = HashMap::new();
    let mut found = Vec::new();
    for doc in store.retractable_docs()? {
        let m = &doc.memory;
        let Scope::Project(key) = &m.scope else {
            continue;
        };
        let pid = ids
            .entry(key.clone())
            .or_insert_with(|| portable_id(Path::new(key)))
            .clone();
        let Some(pid) = pid else { continue };
        let uid = model::uid(
            m.kind,
            &Scope::Project(pid.clone()),
            &team_text(&m.text, key),
        );
        let path = repo
            .join(TEAM_DIR)
            .join(mirror::project_slug(&pid))
            .join(format!("{uid}.md"));
        if path.is_file() && !found.contains(&path) {
            found.push(path);
        }
    }
    Ok(found)
}

/// Deletes the files [`retract_candidates`] lists; returns them. Local
/// memories are untouched.
///
/// # Errors
/// Store or file-system failure.
pub fn retract(store: &Store, repo: &Path) -> Result<Vec<PathBuf>, TeamError> {
    let files = retract_candidates(store, repo)?;
    for f in &files {
        fs::remove_file(f).map_err(io_err(f))?;
    }
    Ok(files)
}

/// Why a parsed team file is refused, as a message that never echoes content.
fn check_team_file(doc: &FullMemory) -> Option<&'static str> {
    let m = &doc.memory;
    if !matches!(m.scope, Scope::Project(_)) {
        Some("team files must be project-scoped")
    } else if !matches!(
        m.kind,
        Kind::Decision | Kind::Fact | Kind::Procedure | Kind::Gotcha
    ) {
        Some("this kind is never shared")
    } else if model::uid(m.kind, &m.scope, &m.text) != m.uid {
        Some("uid does not match the memory's kind, project and text (edited?)")
    } else if m.provenance.len() != 1 || m.provenance[0].origin != Origin::Team {
        Some("provenance must be a single team entry")
    } else if m.provenance[0].source_path.is_some()
        || m.provenance[0].session_id.is_some()
        || m.provenance[0].message_uuid.is_some()
    {
        Some("contains transcript references")
    } else if m
        .anchors
        .iter()
        .any(|a| portable_path(&a.path, "\0").as_deref() != Some(a.path.as_str()))
    {
        Some("anchor path is absolute or escapes the repository")
    } else {
        taint(doc)
    }
}

/// Imports every team file under `<repo>/recalla/`. Each file is parsed and
/// verified like a mirror file (stable under `redact`, uid matches content);
/// refused files are reported and skipped, the rest go in. The portable
/// project id maps to a known local project; with no match the memory is
/// kept dormant under the portable id. Existing memories (same uid) keep
/// their `seen_count` and `updated_at`; they only gain the team provenance
/// entry. Nothing is ever deleted.
///
/// # Errors
/// Store or file-system failure.
pub fn import(store: &mut Store, repo: &Path) -> Result<ImportReport, TeamError> {
    let mut report = ImportReport::default();
    let root = repo.join(TEAM_DIR);
    if !root.is_dir() {
        return Ok(report);
    }
    let known = store.project_keys()?;
    let mut mapped: HashMap<String, Option<String>> = HashMap::new();
    for path in mirror::md_files(&root).map_err(io_err(&root))? {
        let name = one_line(&path.display().to_string(), 200);
        let parsed = fs::read_to_string(&path)
            .map_err(|e| format!("unreadable: {:?}", e.kind()))
            .and_then(|t| format::parse(&t).map_err(|e| one_line(&e.to_string(), MSG_MAX)));
        let doc = match parsed {
            Ok(d) => d,
            Err(msg) => {
                report.skipped.push(skip(name, msg));
                continue;
            }
        };
        if let Some(why) = check_team_file(&doc) {
            report.skipped.push(skip(name, why));
            continue;
        }
        let m = &doc.memory;
        let Scope::Project(pid) = &m.scope else {
            continue;
        };
        let local = mapped
            .entry(pid.clone())
            .or_insert_with(|| local_project_for(pid, &known).map(str::to_owned))
            .clone();
        let new = NewMemory {
            kind: m.kind,
            text: m.text.clone(),
            scope: Scope::Project(local.clone().unwrap_or_else(|| pid.clone())),
            confidence: m.confidence,
            importance: m.importance,
        };
        let prov = m.provenance[0].clone();
        match store.import_team(&new, &prov, doc.provenance_at[0], &m.anchors) {
            Ok(true) if local.is_some() => report.imported += 1,
            Ok(true) => report.dormant += 1,
            Ok(false) => report.existing += 1,
            Err(StoreError::Invalid(msg)) => report.skipped.push(skip(name, msg)),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_common_remote_shapes() {
        for url in [
            "https://github.com/Org/app.git",
            "https://user:tok@GitHub.com/Org/app",
            "ssh://git@github.com:22/Org/app.git/",
            "git@github.com:Org/app.git",
            "github.com:Org/app",
        ] {
            assert_eq!(
                normalize_remote(url).as_deref(),
                Some("github.com/org/app"),
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_unusable_remotes() {
        for url in [
            "",
            "   ",
            "/srv/git/app.git",
            "https://github.com",
            "git@host:",
            "https://h/a/../b",
        ] {
            assert_eq!(normalize_remote(url), None, "{url}");
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success(), "git {args:?}");
    }

    #[test]
    fn portable_id_reads_origin_and_maps_back() {
        let tmp = std::env::temp_dir().join(format!("recalla-team-{}", std::process::id()));
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
            git(d, &["init", "-q"]);
        }
        assert_eq!(portable_id(&a), None, "no origin yet");
        git(
            &a,
            &["remote", "add", "origin", "git@github.com:org/app.git"],
        );
        git(
            &b,
            &["remote", "add", "origin", "https://github.com/org/other"],
        );
        assert_eq!(portable_id(&a).as_deref(), Some("github.com/org/app"));
        let known = vec![
            b.to_string_lossy().into_owned(),
            a.to_string_lossy().into_owned(),
        ];
        assert_eq!(
            local_project_for("github.com/org/app", &known),
            Some(known[1].as_str())
        );
        assert_eq!(local_project_for("github.com/org/none", &known), None);
        assert_eq!(portable_id(&tmp.join("missing")), None);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    // ---- export / import ----

    fn repo_with_origin(tmp: &Path, name: &str, url: &str) -> PathBuf {
        let d = tmp.join(name);
        std::fs::create_dir_all(&d).unwrap();
        git(&d, &["init", "-q"]);
        git(&d, &["remote", "add", "origin", url]);
        d
    }

    fn share(store: &mut Store, project: &Path, kind: Kind, text: &str) -> String {
        let new = NewMemory {
            kind,
            text: text.into(),
            scope: Scope::Project(project.to_string_lossy().into_owned()),
            confidence: 0.8,
            importance: 2,
        };
        let prov = Provenance {
            session_id: Some("sess-1".into()),
            message_uuid: Some("msg-1".into()),
            source_path: Some("/home/alice/.claude/projects/x.jsonl".into()),
            line: Some(7),
            ..Provenance::new(Origin::Backfill)
        };
        let uid = store.insert(&new, &prov).unwrap().uid().to_owned();
        store.set_shared(&uid, true).unwrap();
        uid
    }

    fn files(repo: &Path) -> Vec<PathBuf> {
        mirror::md_files(&repo.join(TEAM_DIR)).unwrap()
    }

    #[test]
    fn roundtrip_strips_traces_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (
            repo_with_origin(tmp.path(), "alice-app", "git@github.com:org/app.git"),
            repo_with_origin(tmp.path(), "bob-app", "https://github.com/Org/app"),
        );
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        let uid = share(&mut alice, &a, Kind::Decision, "Use sqlite for the index");
        alice
            .add_anchor(&uid, &Anchor::new(a.join("src/db.rs").to_string_lossy()))
            .unwrap();
        alice
            .add_anchor(&uid, &Anchor::new("/etc/elsewhere.rs"))
            .unwrap();
        let private = share(&mut alice, &a, Kind::Fact, "private one");
        alice.set_shared(&private, false).unwrap();

        let rep = export(&alice, &shared, "Alice").unwrap();
        assert_eq!(rep.written.len(), 1, "{rep:?}");
        let body = std::fs::read_to_string(&rep.written[0]).unwrap();
        for bad in ["sess-1", "msg-1", "/home/alice", &*a.to_string_lossy()] {
            assert!(!body.contains(bad), "{bad} leaked:\n{body}");
        }
        assert!(body.contains("origin: team") && body.contains("project: github.com/org/app"));
        assert!(body.contains("harness: Alice") && body.contains("path: src/db.rs"));
        assert!(!body.contains("elsewhere"));
        let again = export(&alice, &shared, "Alice").unwrap();
        assert_eq!((again.written.len(), again.unchanged), (0, 1));

        let mut bob = Store::open_in_memory().unwrap();
        // Bob knows his checkout through an unrelated memory.
        share(&mut bob, &b, Kind::Gotcha, "bob's own");
        let r = import(&mut bob, &shared).unwrap();
        assert_eq!((r.imported, r.dormant, r.existing), (1, 0, 0), "{r:?}");
        let key = b.to_string_lossy().into_owned();
        let local = model::uid(
            Kind::Decision,
            &Scope::Project(key),
            "Use sqlite for the index",
        );
        let got = bob.get(&local).unwrap().unwrap();
        assert_eq!(got.anchors.len(), 1);
        let team = got.provenance.iter().position(|p| p.origin == Origin::Team);
        assert_eq!(
            got.provenance[team.unwrap()].harness.as_deref(),
            Some("Alice")
        );
        assert!(bob.shared_at(&local).unwrap().is_none());

        // Idempotent; local counters are not clobbered.
        bob.set_clock(Box::new(|| 9_999));
        let before = bob.get(&local).unwrap().unwrap();
        let r = import(&mut bob, &shared).unwrap();
        assert_eq!((r.imported, r.dormant, r.existing), (0, 0, 1));
        let after = bob.get(&local).unwrap().unwrap();
        assert_eq!(
            (
                before.seen_count,
                before.updated_at,
                before.provenance.len()
            ),
            (after.seen_count, after.updated_at, after.provenance.len())
        );
    }

    #[test]
    fn unmatched_project_is_dormant_under_the_portable_id() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        share(&mut alice, &a, Kind::Procedure, "Run make check first");
        export(&alice, &shared, "A").unwrap();
        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared).unwrap();
        assert_eq!((r.imported, r.dormant), (0, 1));
        assert_eq!(bob.project_keys().unwrap(), vec!["github.com/org/app"]);
    }

    #[test]
    fn secrets_are_redacted_on_export() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        let secret = format!("AKIA{}", "IOSFODNN7EXAMPLE");
        share(
            &mut alice,
            &a,
            Kind::Gotcha,
            &format!("The key is {secret} here"),
        );
        let rep = export(&alice, &shared, "A").unwrap();
        for f in &rep.written {
            assert!(!std::fs::read_to_string(f).unwrap().contains(&secret));
        }
        let mut bob = Store::open_in_memory().unwrap();
        assert!(import(&mut bob, &shared).unwrap().skipped.is_empty());
    }

    #[test]
    fn unportable_memories_are_skipped_with_a_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("no-remote");
        std::fs::create_dir_all(&d).unwrap();
        git(&d, &["init", "-q"]);
        let mut s = Store::open_in_memory().unwrap();
        share(&mut s, &d, Kind::Fact, "something");
        let rep = export(&s, &tmp.path().join("shared"), "A").unwrap();
        assert!(rep.written.is_empty());
        assert!(rep.skipped[0].reason.contains("no portable id"));
    }

    #[test]
    fn malformed_and_tampered_files_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        share(&mut alice, &a, Kind::Decision, "Keep functions small");
        let rep = export(&alice, &shared, "A").unwrap();
        let good = std::fs::read_to_string(&rep.written[0]).unwrap();
        let dir = rep.written[0].parent().unwrap().to_owned();
        std::fs::write(dir.join("junk.md"), "not a memory").unwrap();
        std::fs::write(
            dir.join("edited.md"),
            good.replace("Keep functions small", "Keep functions huge"),
        )
        .unwrap();
        let leak = good.replace(
            "provenance:\n  - origin: team",
            "provenance:\n  - origin: backfill",
        );
        std::fs::write(dir.join("origin.md"), leak).unwrap();
        let secret = format!("AKIA{}", "IOSFODNN7EXAMPLE");
        let dirty = good.replace("Keep functions small", &format!("Keep {secret}"));
        std::fs::write(dir.join("dirty.md"), dirty).unwrap();
        assert_eq!(files(&shared).len(), 5);

        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared).unwrap();
        assert_eq!(r.skipped.len(), 4, "{:?}", r.skipped);
        assert_eq!(r.dormant, 1);
        assert_eq!(
            import(&mut bob, &tmp.path().join("empty")).unwrap(),
            ImportReport::default()
        );
    }
}

//! Team sharing helpers: a project id that means the same thing on every
//! teammate's machine.
//!
//! Local project keys are absolute paths, which are meaningless elsewhere.
//! The portable id is the normalized `origin` remote, e.g. `github.com/org/app`.

use std::collections::{BTreeSet, HashMap};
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
/// Prefix of the project key a team memory is stored under while no local
/// checkout matches its portable id. Local keys are absolute paths, so a
/// dormant key can never collide with (or be injected into) a local project.
pub const DORMANT_PREFIX: &str = "team:";
/// Reason reported for a symlink found among team files.
const SYMLINK: &str = "symlink (not followed)";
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
/// portable `id`, among `known` project keys. First match in order wins;
/// non-absolute keys (dormant team keys included) never match.
#[must_use]
pub fn local_project_for<'a>(id: &str, known: &'a [String]) -> Option<&'a str> {
    known
        .iter()
        .filter(|k| Path::new(k).is_absolute())
        .find(|k| portable_id(Path::new(k)).as_deref() == Some(id))
        .map(String::as_str)
}

/// Whether `id` is exactly what [`normalize_remote`] produces for a remote:
/// `host/path`, lowercase, printable ASCII, no `:`, `\`, `.`/`..` segments.
#[must_use]
pub fn is_portable_id(id: &str) -> bool {
    id.bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b':' | b'\\' | b'@'))
        && !id.starts_with('/')
        && id
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
        && normalize_remote(&format!("https://{id}")).as_deref() == Some(id)
}

/// Project key for a team memory whose portable id has no local checkout.
#[must_use]
pub fn dormant_key(id: &str) -> String {
    format!("{DORMANT_PREFIX}{id}")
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
    /// Dormant memories moved to a local project whose checkout appeared.
    pub adopted: usize,
    /// Portable ids that match a local checkout but are not approved: their
    /// memories stay dormant until `recalla sync --allow <id>`.
    pub held: BTreeSet<String>,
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

fn shown(path: &Path) -> String {
    one_line(&path.display().to_string(), 200)
}

/// State of `<repo>/recalla/<slug>`.
enum TeamDir {
    /// A real directory (no symlink at either level) inside `repo`.
    Ready(PathBuf),
    /// Not there (and not asked to create it).
    Missing,
    Refused(&'static str),
}

/// Checks `<repo>/recalla/<slug>` level by level without following symlinks,
/// creating missing levels when `create`, and confirms it resolves inside
/// the canonical `repo`.
fn team_dir(repo: &Path, slug: &str, create: bool) -> Result<TeamDir, TeamError> {
    if create {
        fs::create_dir_all(repo).map_err(io_err(repo))?;
    }
    let base = match repo.canonicalize() {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(TeamDir::Missing),
        Err(e) => return Err(io_err(repo)(e)),
    };
    let mut dir = repo.to_owned();
    for part in [TEAM_DIR, slug] {
        dir.push(part);
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() => {
                return Ok(TeamDir::Refused(
                    "team directory is a symlink (not followed)",
                ));
            }
            Ok(m) if !m.is_dir() => {
                return Ok(TeamDir::Refused("team directory is not a directory"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                fs::create_dir(&dir).map_err(io_err(&dir))?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(TeamDir::Missing),
            Err(e) => return Err(io_err(&dir)(e)),
        }
    }
    let real = dir.canonicalize().map_err(io_err(&dir))?;
    Ok(if real.starts_with(&base) {
        TeamDir::Ready(dir)
    } else {
        TeamDir::Refused("team directory resolves outside the repository")
    })
}

/// Every `.md` file under `<repo>/recalla/`, sorted, never following a
/// symlink: symlinks (including a symlinked `recalla/`) are reported instead.
///
/// # Errors
/// Any I/O failure except `recalla/` not existing (that gives empty lists).
pub fn team_files(repo: &Path) -> io::Result<(Vec<PathBuf>, Vec<Skipped>)> {
    let root = repo.join(TEAM_DIR);
    let (mut files, mut skipped) = (Vec::new(), Vec::new());
    match fs::symlink_metadata(&root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((files, skipped)),
        Err(e) => return Err(e),
        Ok(m) if m.file_type().is_symlink() => {
            skipped.push(skip(shown(&root), SYMLINK));
            return Ok((files, skipped));
        }
        Ok(m) if !m.is_dir() => return Ok((files, skipped)),
        Ok(_) => {}
    }
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_symlink() {
                skipped.push(skip(shown(&path), SYMLINK));
            } else if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|e| e == "md") {
                files.push(path);
            }
        }
    }
    files.sort();
    skipped.sort_by(|a, b| a.what.cmp(&b.what));
    Ok((files, skipped))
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
                lines: None,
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
    let mut dirs: HashMap<String, Result<PathBuf, &'static str>> = HashMap::new();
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
        let dir = if let Some(d) = dirs.get(&pid) {
            d.clone()
        } else {
            let d = match team_dir(repo, &mirror::project_slug(&pid), true)? {
                TeamDir::Ready(d) => {
                    keep_line_endings(repo)?;
                    Ok(d)
                }
                TeamDir::Refused(why) => Err(why),
                TeamDir::Missing => Err("team directory could not be created"),
            };
            dirs.insert(pid.clone(), d.clone());
            d
        };
        let dir = match dir {
            Ok(d) => d,
            Err(why) => {
                report.skipped.push(skip(uid8, why));
                continue;
            }
        };
        let path = dir.join(format!("{}.md", team.memory.uid));
        let body = format::render(&team);
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.file_type().is_file() => {
                report
                    .skipped
                    .push(skip(uid8, "team file is a symlink or not a regular file"));
                continue;
            }
            Ok(_) if fs::read_to_string(&path).is_ok_and(|old| old == body) => {
                report.unchanged += 1;
                continue;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&path)(e)),
        }
        mirror::replace_file(&path, body.as_bytes(), true).map_err(io_err(&path))?;
        report.written.push(path);
    }
    Ok(report)
}

/// Contents of `<repo>/recalla/.gitattributes`: git must not rewrite line
/// endings in team files (Windows `core.autocrlf` turns LF into CRLF on
/// checkout, which no longer parses and breaks the rebase). Scoped to the
/// team directory so the repository's own settings stay untouched.
const ATTRIBUTES: &str = "* -text\n";

fn keep_line_endings(repo: &Path) -> Result<(), TeamError> {
    let path = repo.join(TEAM_DIR).join(".gitattributes");
    match fs::symlink_metadata(&path) {
        Ok(m) if !m.file_type().is_file() => return Ok(()),
        Ok(_) if fs::read_to_string(&path).is_ok_and(|t| t == ATTRIBUTES) => return Ok(()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&path)(e)),
    }
    mirror::replace_file(&path, ATTRIBUTES.as_bytes(), true).map_err(io_err(&path))
}

/// Parses a team file, accepting one whose line endings a checkout turned
/// into CRLF (a repo synced before [`ATTRIBUTES`] existed).
fn parse_team_file(text: &str) -> Result<FullMemory, format::FormatError> {
    format::parse(text).or_else(|e| {
        if text.contains("\r\n") {
            format::parse(&text.replace("\r\n", "\n")).map_err(|_| e)
        } else {
            Err(e)
        }
    })
}

/// Whether the team file at `path` was written by `author`. A teammate's file
/// is never ours to retract, even when we hold a memory with identical text
/// (common for procedures such as `make check`).
fn written_by(path: &Path, author: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(doc) = parse_team_file(&text) else {
        return false;
    };
    let mine = redact(author).text;
    matches!(
        doc.memory.provenance.as_slice(),
        [p] if p.origin == Origin::Team && p.harness.as_deref() == Some(&*mine)
    )
}

/// Team files `author` wrote for memories that are no longer shared
/// (unshared, archived or superseded). Files written by teammates are never
/// listed, even when this machine holds a memory with the same text.
///
/// # Errors
/// Store failure.
pub fn retract_candidates(
    store: &Store,
    repo: &Path,
    author: &str,
) -> Result<Vec<PathBuf>, TeamError> {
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
        let TeamDir::Ready(dir) = team_dir(repo, &mirror::project_slug(&pid), false)? else {
            continue;
        };
        let path = dir.join(format!("{uid}.md"));
        // Only regular files: never a symlink, never what one points to.
        let regular = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
        if regular && written_by(&path, author) && !found.contains(&path) {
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
pub fn retract(store: &Store, repo: &Path, author: &str) -> Result<Vec<PathBuf>, TeamError> {
    let files = retract_candidates(store, repo, author)?;
    for f in &files {
        fs::remove_file(f).map_err(io_err(f))?;
    }
    Ok(files)
}

/// Why a parsed team file is refused, as a message that never echoes content.
/// `dir_name` is the name of the `recalla/` subdirectory the file sits in.
fn check_team_file(doc: &FullMemory, dir_name: Option<&str>) -> Option<&'static str> {
    let m = &doc.memory;
    let Scope::Project(pid) = &m.scope else {
        return Some("team files must be project-scoped");
    };
    if !is_portable_id(pid) {
        Some("project is not a portable repository id")
    } else if dir_name != Some(mirror::project_slug(pid).as_str()) {
        Some("file is not in its project's directory")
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

/// Moves memories kept under a dormant `team:<id>` key to the local project
/// whose checkout now matches `id`. Like `promote`, the memory is stored in
/// the new scope (its uid depends on scope) and the dormant one is
/// superseded; a memory already present locally just gains the team
/// provenance. Idempotent: superseded memories are no longer dormant.
fn adopt_dormant(
    store: &mut Store,
    known: &[String],
    allowed: &BTreeSet<String>,
) -> Result<usize, TeamError> {
    let mut adopted = 0;
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    for doc in store.dormant_docs()? {
        let m = &doc.memory;
        let Scope::Project(key) = &m.scope else {
            continue;
        };
        let Some(pid) = key.strip_prefix(DORMANT_PREFIX) else {
            continue;
        };
        let Some(local) = cache
            .entry(pid.to_owned())
            .or_insert_with(|| approved_project(pid, known, allowed))
            .clone()
        else {
            continue;
        };
        let new = NewMemory {
            kind: m.kind,
            text: m.text.clone(),
            scope: Scope::Project(local),
            confidence: m.confidence,
            importance: m.importance,
        };
        for (prov, at) in m.provenance.iter().zip(&doc.provenance_at) {
            store.import_team(&new, prov, *at, &m.anchors)?;
        }
        store.supersede(&m.uid, &model::uid(new.kind, &new.scope, &new.text))?;
        adopted += 1;
    }
    Ok(adopted)
}

/// The local project for `pid`, only if the user approved that id. A team
/// repo is untrusted input: without this, a contributor could aim memories at
/// any project you happen to have checked out.
fn approved_project(pid: &str, known: &[String], allowed: &BTreeSet<String>) -> Option<String> {
    if allowed.contains(pid) {
        local_project_for(pid, known).map(str::to_owned)
    } else {
        None
    }
}

/// Portable ids of the projects this user shares memories from. Sharing from
/// a project is itself the approval to receive its team memories.
///
/// # Errors
/// Store failure.
pub fn shared_pids(store: &Store) -> Result<BTreeSet<String>, TeamError> {
    let mut out = BTreeSet::new();
    for (doc, _) in store.shared_docs()? {
        if let Scope::Project(key) = &doc.memory.scope {
            out.extend(portable_id(Path::new(key)));
        }
    }
    Ok(out)
}

const ALLOW_FILE: &str = "team-allow.txt";

/// Identity of a team repo for approvals: its normalized `origin` remote, or
/// its canonical path when it has none.
#[must_use]
pub fn team_id(repo: &Path) -> String {
    portable_id(repo).unwrap_or_else(|| {
        fs::canonicalize(repo)
            .unwrap_or_else(|_| repo.to_owned())
            .to_string_lossy()
            .into_owned()
    })
}

fn allow_lines(data_dir: &Path) -> Vec<(String, String)> {
    fs::read_to_string(data_dir.join(ALLOW_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(t, p)| !t.is_empty() && is_portable_id(p.trim()))
        .map(|(t, p)| (t.to_owned(), p.trim().to_owned()))
        .collect()
}

/// Project ids approved for the team repo `team` (see [`team_id`]). Approval
/// is per (team repo, project): one repo's approval never covers another.
#[must_use]
pub fn load_allowed(data_dir: &Path, team: &str) -> Vec<String> {
    allow_lines(data_dir)
        .into_iter()
        .filter(|(t, _)| t == team)
        .map(|(_, p)| p)
        .collect()
}

/// Approves project `id` for team repo `team`.
///
/// # Errors
/// `id` is not a portable id, or the file cannot be written.
pub fn allow(data_dir: &Path, team: &str, id: &str) -> Result<(), String> {
    if !is_portable_id(id) {
        return Err(format!(
            "{id:?} is not a portable project id (host/org/repo)"
        ));
    }
    let mut lines = allow_lines(data_dir);
    let entry = (team.to_owned(), id.to_owned());
    if !lines.contains(&entry) {
        lines.push(entry);
    }
    let body = lines
        .iter()
        .map(|(t, p)| format!("{t}\t{p}\n"))
        .collect::<Vec<_>>()
        .concat();
    let path = data_dir.join(ALLOW_FILE);
    mirror::replace_file(&path, body.as_bytes(), false)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

const SYNC_FILE: &str = "team-sync.txt";

/// Records a completed `recalla sync` (Unix ms, then the repo path) so
/// `doctor` can say when the team repo was last synced. Not a secret and not
/// part of the memory layer, so it lives beside the allow-list, not in SQLite.
///
/// # Errors
/// The file cannot be written.
pub fn record_sync(data_dir: &Path, repo: &Path, now_ms: i64) -> Result<(), String> {
    let path = data_dir.join(SYNC_FILE);
    let body = format!("{now_ms}\t{}\n", repo.display());
    mirror::replace_file(&path, body.as_bytes(), false)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// `(unix ms, repo path)` of the last completed sync, if any and well formed.
#[must_use]
pub fn last_sync(data_dir: &Path) -> Option<(i64, String)> {
    let body = fs::read_to_string(data_dir.join(SYNC_FILE)).ok()?;
    let (ms, repo) = body.lines().next()?.split_once('\t')?;
    Some((ms.parse().ok()?, repo.to_owned()))
}

/// Imports every team file under `<repo>/recalla/`. Each file is parsed and
/// verified like a mirror file (stable under `redact`, uid matches content);
/// refused files are reported and skipped, the rest go in. The portable
/// project id maps to a known local project; with no match the memory is
/// kept dormant under [`dormant_key`]. Symlinks are never followed (reported
/// as skipped). Existing memories (same uid) keep
/// their `seen_count` and `updated_at`; they only gain the team provenance
/// entry. Dormant memories whose checkout has since appeared are adopted
/// first. Nothing is ever deleted.
///
/// # Errors
/// Store or file-system failure.
pub fn import(
    store: &mut Store,
    repo: &Path,
    allowed: &BTreeSet<String>,
) -> Result<ImportReport, TeamError> {
    let mut report = ImportReport::default();
    let root = repo.join(TEAM_DIR);
    let (paths, links) = team_files(repo).map_err(io_err(&root))?;
    report.skipped = links;
    let known = store.project_keys()?;
    report.adopted = adopt_dormant(store, &known, allowed)?;
    if paths.is_empty() {
        return Ok(report);
    }
    let mut mapped: HashMap<String, Option<String>> = HashMap::new();
    for path in paths {
        let name = shown(&path);
        let dir_name = path
            .parent()
            .filter(|p| p.parent() == Some(root.as_path()))
            .and_then(Path::file_name)
            .and_then(|n| n.to_str());
        let parsed = fs::read_to_string(&path)
            .map_err(|e| format!("unreadable: {:?}", e.kind()))
            .and_then(|t| parse_team_file(&t).map_err(|e| one_line(&e.to_string(), MSG_MAX)));
        let doc = match parsed {
            Ok(d) => d,
            Err(msg) => {
                report.skipped.push(skip(name, msg));
                continue;
            }
        };
        if let Some(why) = check_team_file(&doc, dir_name) {
            report.skipped.push(skip(name, why));
            continue;
        }
        let m = &doc.memory;
        let Scope::Project(pid) = &m.scope else {
            continue;
        };
        let local = mapped
            .entry(pid.clone())
            .or_insert_with(|| approved_project(pid, &known, allowed))
            .clone();
        if local.is_none() && local_project_for(pid, &known).is_some() {
            report.held.insert(pid.clone());
        }
        let new = NewMemory {
            kind: m.kind,
            text: m.text.clone(),
            scope: Scope::Project(local.clone().unwrap_or_else(|| dormant_key(pid))),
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
    fn approved() -> BTreeSet<String> {
        BTreeSet::from(["github.com/org/app".to_owned()])
    }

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
        let r = import(&mut bob, &shared, &approved()).unwrap();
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
        let r = import(&mut bob, &shared, &approved()).unwrap();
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
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.imported, r.dormant), (0, 1));
        assert_eq!(bob.project_keys().unwrap(), vec!["team:github.com/org/app"]);
    }

    #[test]
    fn unapproved_project_stays_dormant_until_allowed() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let b = repo_with_origin(tmp.path(), "b", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        share(&mut alice, &a, Kind::Decision, "We use sqlite for storage");
        export(&alice, &shared, "A").unwrap();
        let mut bob = Store::open_in_memory().unwrap();
        let own = NewMemory {
            kind: Kind::Fact,
            text: "bob local note".into(),
            scope: Scope::Project(b.to_string_lossy().into_owned()),
            confidence: 0.9,
            importance: 2,
        };
        bob.insert(&own, &Provenance::new(Origin::Remember))
            .unwrap();
        let none = BTreeSet::new();
        let r = import(&mut bob, &shared, &none).unwrap();
        assert_eq!((r.imported, r.dormant), (0, 1));
        assert_eq!(r.held, BTreeSet::from(["github.com/org/app".to_owned()]));
        // Approving later adopts the dormant memory into the local project.
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.adopted, r.held.len()), (1, 0));
    }

    #[test]
    fn sync_stamp_round_trips_and_ignores_garbage() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(last_sync(dir.path()), None);
        record_sync(dir.path(), Path::new("/w/team"), 1234).unwrap();
        assert_eq!(last_sync(dir.path()), Some((1234, "/w/team".to_owned())));
        fs::write(dir.path().join(SYNC_FILE), "nope").unwrap();
        assert_eq!(last_sync(dir.path()), None);
    }

    #[test]
    fn allow_file_round_trips_and_rejects_bad_ids() {
        let tmp = tempfile::tempdir().unwrap();
        allow(tmp.path(), "github.com/org/team", "github.com/org/app").unwrap();
        allow(tmp.path(), "github.com/org/team", "github.com/org/app").unwrap();
        assert!(allow(tmp.path(), "github.com/org/team", "../etc/passwd").is_err());
        assert_eq!(
            load_allowed(tmp.path(), "github.com/org/team"),
            vec!["github.com/org/app"]
        );
        // Approval for one team repo does not carry over to another.
        assert!(load_allowed(tmp.path(), "github.com/evil/team").is_empty());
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
        assert!(
            import(&mut bob, &shared, &approved())
                .unwrap()
                .skipped
                .is_empty()
        );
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
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!(r.skipped.len(), 4, "{:?}", r.skipped);
        assert_eq!(r.dormant, 1);
        assert_eq!(
            import(&mut bob, &tmp.path().join("empty"), &approved()).unwrap(),
            ImportReport::default()
        );
    }

    #[test]
    fn dormant_memories_are_adopted_once_a_checkout_appears() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "alice-app", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");
        let mut alice = Store::open_in_memory().unwrap();
        let uid = share(&mut alice, &a, Kind::Decision, "Use sqlite for the index");
        alice
            .add_anchor(&uid, &Anchor::new(a.join("src/db.rs").to_string_lossy()))
            .unwrap();
        share(&mut alice, &a, Kind::Fact, "Both of us know this");
        export(&alice, &shared, "Alice").unwrap();

        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.dormant, r.adopted), (2, 0), "{r:?}");
        let dormant = dormant_key("github.com/org/app");
        let dormant_uid = model::uid(
            Kind::Decision,
            &Scope::Project(dormant.clone()),
            "Use sqlite for the index",
        );

        // Bob clones the repo later and already noted one of the facts.
        let b = repo_with_origin(tmp.path(), "bob-app", "https://github.com/Org/app");
        let key = b.to_string_lossy().into_owned();
        let own = NewMemory {
            kind: Kind::Fact,
            text: "Both of us know this".into(),
            scope: Scope::Project(key.clone()),
            confidence: 0.9,
            importance: 2,
        };
        bob.insert(&own, &Provenance::new(Origin::Remember))
            .unwrap();

        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!(r.adopted, 2, "{r:?}");
        let moved = model::uid(
            Kind::Decision,
            &Scope::Project(key.clone()),
            "Use sqlite for the index",
        );
        let got = bob.get(&moved).unwrap().unwrap();
        assert_eq!(got.status, Status::Active);
        assert_eq!(got.anchors.len(), 1);
        assert_eq!(bob.team_entries(&moved).unwrap()[0].0, "Alice");
        let old = bob.get(&dormant_uid).unwrap().unwrap();
        assert_eq!(old.status, Status::Superseded);
        // The fact Bob already had gained the team entry, with no duplicate.
        let fact = model::uid(Kind::Fact, &Scope::Project(key), "Both of us know this");
        assert_eq!(bob.team_entries(&fact).unwrap().len(), 1);
        let live = bob
            .memories_for_project(
                Some(&b.to_string_lossy()),
                &[Status::Active, Status::NeedsReverify],
            )
            .unwrap();
        assert_eq!(live.len(), 2);

        // Idempotent.
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.adopted, r.imported, r.dormant), (0, 0, 0), "{r:?}");
        assert!(bob.dormant_docs().unwrap().is_empty());
    }

    // ---- hostile team files ----

    /// A team file as Alice exported it, re-scoped to `pid` (uid recomputed
    /// so only the project checks can refuse it).
    fn crafted(pid: &str) -> String {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = tmp.path();
        let a = repo_with_origin(tmp, "src", "git@github.com:org/app.git");
        let mut alice = Store::open_in_memory().unwrap();
        share(&mut alice, &a, Kind::Decision, "Always run the linter");
        let out = tmp.join("crafted-out");
        let rep = export(&alice, &out, "A").unwrap();
        let mut doc = format::parse(&std::fs::read_to_string(&rep.written[0]).unwrap()).unwrap();
        doc.memory.scope = Scope::Project(pid.to_owned());
        doc.memory.uid = model::uid(doc.memory.kind, &doc.memory.scope, &doc.memory.text);
        format::render(&doc)
    }

    fn place(repo: &Path, dir: &str, body: &str) -> PathBuf {
        let d = repo.join(TEAM_DIR).join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("m.md");
        std::fs::write(&f, body).unwrap();
        f
    }

    #[test]
    fn portable_ids_are_strict() {
        assert!(is_portable_id("github.com/org/app"));
        for bad in [
            "",
            "/home/bob/app",
            "github.com",
            "GitHub.com/org/app",
            "github.com/org/../x",
            "github.com/./app",
            "host:22/org/app",
            "github.com/org\\app",
            "user@github.com/org/app",
            "github.com/org/app.git",
            "github.com/org/app/",
            "github.com/org app",
            "team:github.com/org/app",
        ] {
            assert!(!is_portable_id(bad), "{bad}");
        }
    }

    #[test]
    fn hostile_project_ids_never_reach_a_local_project() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bob = Store::open_in_memory().unwrap();
        let local = tmp.path().join("bob-app");
        std::fs::create_dir_all(&local).unwrap();
        share(&mut bob, &local, Kind::Fact, "bob's own");
        let local_key = local.to_string_lossy().into_owned();
        let shared = tmp.path().join("shared");
        for (i, pid) in [
            local_key.as_str(),
            "github.com/org/../x",
            "github.com/a:b/c",
        ]
        .into_iter()
        .enumerate()
        {
            let body = crafted(pid);
            // In the slug dir its own project would get.
            place(&shared, &mirror::project_slug(pid), &body);
            let r = import(&mut bob, &shared, &approved()).unwrap();
            assert_eq!((r.imported, r.dormant, r.existing), (0, 0, 0), "{i}: {r:?}");
            assert!(
                r.skipped.iter().any(|s| s.reason.contains("portable")),
                "{r:?}"
            );
            std::fs::remove_dir_all(&shared).unwrap();
        }
        assert_eq!(bob.project_keys().unwrap(), vec![local_key]);
    }

    #[test]
    fn files_outside_their_project_dir_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let shared = tmp.path().join("shared");
        let body = crafted("github.com/org/app");
        let wrong = mirror::project_slug("github.com/org/other");
        place(&shared, &wrong, &body);
        std::fs::write(shared.join(TEAM_DIR).join("root.md"), &body).unwrap();
        place(
            &shared,
            &format!("{}/nested", mirror::project_slug("github.com/org/app")),
            &body,
        );
        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.imported, r.dormant), (0, 0), "{r:?}");
        assert_eq!(r.skipped.len(), 3, "{r:?}");
        assert!(
            r.skipped
                .iter()
                .all(|s| s.reason.contains("its project's directory"))
        );
        // The right place works, and stays dormant under a non-local key.
        place(&shared, &mirror::project_slug("github.com/org/app"), &body);
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!(r.dormant, 1, "{r:?}");
        assert!(
            bob.project_keys()
                .unwrap()
                .iter()
                .all(|k| k.starts_with(DORMANT_PREFIX))
        );
    }

    #[cfg(unix)]
    #[test]
    fn export_never_writes_through_symlinks() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let mut alice = Store::open_in_memory().unwrap();
        let uid = share(&mut alice, &a, Kind::Decision, "Prefer small PRs");
        let slug = mirror::project_slug("github.com/org/app");

        // Symlinked slug dir pointing outside the repo.
        let shared = tmp.path().join("shared");
        std::fs::create_dir_all(shared.join(TEAM_DIR)).unwrap();
        symlink(&outside, shared.join(TEAM_DIR).join(&slug)).unwrap();
        let rep = export(&alice, &shared, "A").unwrap();
        assert!(rep.written.is_empty(), "{rep:?}");
        assert!(rep.skipped[0].reason.contains("symlink"), "{rep:?}");
        // Symlinked `recalla/` itself.
        let shared2 = tmp.path().join("shared2");
        std::fs::create_dir_all(&shared2).unwrap();
        symlink(&outside, shared2.join(TEAM_DIR)).unwrap();
        let rep = export(&alice, &shared2, "A").unwrap();
        assert!(rep.written.is_empty() && rep.skipped[0].reason.contains("symlink"));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);

        // Symlinked target file: refused, the target is left alone.
        let shared3 = tmp.path().join("shared3");
        let path = export(&alice, &shared3, "A").unwrap().written.remove(0);
        let victim = outside.join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::fs::remove_file(&path).unwrap();
        symlink(&victim, &path).unwrap();
        let rep = export(&alice, &shared3, "A").unwrap();
        assert!(rep.written.is_empty() && rep.skipped[0].reason.contains("symlink"));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");

        // Retract never deletes a symlink or what it points to.
        alice.set_shared(&uid, false).unwrap();
        assert!(retract(&alice, &shared3, "A").unwrap().is_empty());
        assert!(path.symlink_metadata().is_ok() && victim.exists());
        assert!(retract(&alice, &shared, "A").unwrap().is_empty());
    }

    #[test]
    fn retract_only_removes_files_the_author_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let shared = tmp.path().join("shared");

        // Alice shares a procedure and exports it.
        let mut alice = Store::open_in_memory().unwrap();
        let uid = share(&mut alice, &a, Kind::Procedure, "`make check`");
        let path = export(&alice, &shared, "Alice").unwrap().written.remove(0);

        // Bob independently holds the same text, never shared. His sync must
        // not delete Alice's file.
        let mut bob = Store::open_in_memory().unwrap();
        let buid = share(&mut bob, &a, Kind::Procedure, "`make check`");
        bob.set_shared(&buid, false).unwrap();
        assert!(retract(&bob, &shared, "Bob").unwrap().is_empty());
        assert!(path.exists());

        // Alice unsharing her own memory does retract it.
        alice.set_shared(&uid, false).unwrap();
        assert_eq!(
            retract(&alice, &shared, "Alice").unwrap(),
            vec![path.clone()]
        );
        assert!(!path.exists());
    }

    #[test]
    fn export_tells_git_to_keep_line_endings() {
        let tmp = tempfile::tempdir().unwrap();
        let a = repo_with_origin(tmp.path(), "a", "git@github.com:org/app.git");
        let mut alice = Store::open_in_memory().unwrap();
        share(&mut alice, &a, Kind::Decision, "Prefer small PRs");
        let shared = tmp.path().join("shared");
        export(&alice, &shared, "A").unwrap();
        let attrs = shared.join(TEAM_DIR).join(".gitattributes");
        assert_eq!(std::fs::read_to_string(&attrs).unwrap(), ATTRIBUTES);
        // Not a memory file: a second export changes nothing.
        let rep = export(&alice, &shared, "A").unwrap();
        assert!(rep.written.is_empty() && rep.skipped.is_empty(), "{rep:?}");
    }

    #[test]
    fn a_team_file_with_crlf_line_endings_still_imports() {
        let tmp = tempfile::tempdir().unwrap();
        let body = crafted("github.com/org/app").replace('\n', "\r\n");
        let shared = tmp.path().join("shared");
        place(&shared, &mirror::project_slug("github.com/org/app"), &body);
        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert!(r.skipped.is_empty(), "{r:?}");
        assert_eq!(r.dormant, 1, "{r:?}");
    }

    #[cfg(unix)]
    #[test]
    fn import_skips_symlinks() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let body = crafted("github.com/org/app");
        let slug = mirror::project_slug("github.com/org/app");
        let outside = tmp.path().join("outside");
        let real = place(&outside, &slug, &body);

        // Symlinked file inside a real slug dir.
        let shared = tmp.path().join("shared");
        let dir = shared.join(TEAM_DIR).join(&slug);
        std::fs::create_dir_all(&dir).unwrap();
        symlink(&real, dir.join("link.md")).unwrap();
        let mut bob = Store::open_in_memory().unwrap();
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.dormant, r.skipped.len()), (0, 1), "{r:?}");
        assert_eq!(r.skipped[0].reason, SYMLINK);

        // Symlinked slug dir and symlinked `recalla/`.
        std::fs::remove_dir_all(&dir).unwrap();
        symlink(real.parent().unwrap(), &dir).unwrap();
        let r = import(&mut bob, &shared, &approved()).unwrap();
        assert_eq!((r.dormant, r.skipped.len()), (0, 1), "{r:?}");
        let shared2 = tmp.path().join("shared2");
        std::fs::create_dir_all(&shared2).unwrap();
        symlink(outside.join(TEAM_DIR), shared2.join(TEAM_DIR)).unwrap();
        let r = import(&mut bob, &shared2, &approved()).unwrap();
        assert_eq!((r.dormant, r.skipped.len()), (0, 1), "{r:?}");
        assert!(bob.project_keys().unwrap().is_empty());
    }
}

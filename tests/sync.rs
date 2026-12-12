//! `recalla sync` against a real local bare repo and two clones (two stores).
//! Synthetic data only; no network.

#![allow(clippy::unwrap_used, clippy::assert_is_empty)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use recalla::model::{self, Kind, NewMemory, Origin, Provenance, Scope, Status};
use recalla::store::Store;
use recalla::sync_cmd::{self, Args, SystemGit};

const REMOTE: &str = "git@github.com:org/app.git";
const REMOTE_ID: &str = "github.com/org/app";

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

struct Person {
    /// The teammate's checkout of the product repo (has the `origin` remote).
    project: PathBuf,
    /// Their clone of the team repo.
    team: PathBuf,
    store: Store,
    /// Project ids this person approved for import.
    allowed: Vec<String>,
}

fn person(root: &Path, name: &str, bare: &Path) -> Person {
    let project = root.join(format!("{name}-app"));
    fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    git(&project, &["remote", "add", "origin", REMOTE]);
    let team = root.join(format!("{name}-team"));
    git(
        root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            team.to_str().unwrap(),
        ],
    );
    git(&team, &["config", "user.name", name]);
    git(&team, &["config", "user.email", "t@example.invalid"]);
    let mut store = Store::open_in_memory().unwrap();
    // A first memory so the project is known locally.
    add(
        &mut store,
        &project,
        Kind::Fact,
        &format!("{name} local note"),
    );
    Person {
        project,
        team,
        store,
        allowed: vec![REMOTE_ID.to_owned()],
    }
}

fn add(store: &mut Store, project: &Path, kind: Kind, text: &str) -> String {
    let new = NewMemory {
        kind,
        text: text.into(),
        scope: Scope::Project(project.to_string_lossy().into_owned()),
        confidence: 0.8,
        importance: 2,
    };
    store
        .insert(&new, &Provenance::new(Origin::Backfill))
        .unwrap()
        .uid()
        .to_owned()
}

fn sync(p: &mut Person, dry_run: bool) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let args = Args {
        repo: p.team.clone(),
        dry_run,
        allowed: p.allowed.clone(),
    };
    let code = sync_cmd::execute(
        &args,
        &SystemGit,
        &mut p.store,
        "tester",
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn world() -> (tempfile::TempDir, Person, Person, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("team.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "-q"]);
    let a = person(tmp.path(), "alice", &bare);
    let b = person(tmp.path(), "bob", &bare);
    (tmp, a, b, bare)
}

fn team_files(repo: &Path) -> Vec<PathBuf> {
    recalla::mirror::md_files(&repo.join("recalla")).unwrap_or_default()
}

fn local_uid(project: &Path, kind: Kind, text: &str) -> String {
    model::uid(
        kind,
        &Scope::Project(project.to_string_lossy().into_owned()),
        text,
    )
}

#[test]
fn share_sync_other_sync_then_unshare_removes_file_but_not_memory() {
    let (_tmp, mut a, mut b, bare) = world();
    let text = "Run make check before every push";
    let uid = add(&mut a.store, &a.project, Kind::Procedure, text);
    a.store.set_shared(&uid, true).unwrap();

    let (code, out, err) = sync(&mut a, false);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("committed: sync: 1 memories") && out.contains("pushed"),
        "{out}"
    );
    assert!(git(&bare, &["log", "--oneline"]).contains("sync: 1 memories"));

    let (code, out, err) = sync(&mut b, false);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("imported 1 new"), "{out}");
    let got = b
        .store
        .get(&local_uid(&b.project, Kind::Procedure, text))
        .unwrap()
        .expect("bob has the memory");
    assert_eq!(got.status, Status::Active);
    assert!(got.provenance.iter().any(|p| p.origin == Origin::Team));
    // Bob's sync does not re-share or delete what he received.
    assert_eq!(team_files(&b.team).len(), 1);

    // Alice unshares: next sync deletes the file and pushes the removal.
    a.store.set_shared(&uid, false).unwrap();
    let (code, out, err) = sync(&mut a, false);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("1 removed"), "{out}");
    assert!(team_files(&a.team).is_empty());

    // Bob gets the removal; his copy of the memory stays (never hard-deleted).
    let (code, out, err) = sync(&mut b, false);
    assert_eq!(code, 0, "{out}{err}");
    assert!(team_files(&b.team).is_empty());
    let kept = b
        .store
        .get(&local_uid(&b.project, Kind::Procedure, text))
        .unwrap()
        .unwrap();
    assert_eq!(kept.status, Status::Active);
}

#[test]
fn conflict_aborts_lists_files_and_exits_nonzero() {
    let (_tmp, mut a, mut b, _bare) = world();
    let uid = add(
        &mut a.store,
        &a.project,
        Kind::Gotcha,
        "Port 8080 is taken in CI",
    );
    a.store.set_shared(&uid, true).unwrap();
    assert_eq!(sync(&mut a, false).0, 0);
    assert_eq!(sync(&mut b, false).0, 0);

    // Both edit the same team file by hand and commit.
    let rel = team_files(&a.team)[0]
        .strip_prefix(&a.team)
        .unwrap()
        .to_owned();
    for (p, text) in [(&b, "bob edit\n"), (&a, "alice edit\n")] {
        fs::write(p.team.join(&rel), text).unwrap();
        git(&p.team, &["commit", "-qam", "edit"]);
        if std::ptr::eq(p, &raw const b) {
            git(&p.team, &["push", "-q"]);
        }
    }
    let (code, out, err) = sync(&mut a, false);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        // git prints paths with `/` on every platform.
        err.contains("rebase aborted") && err.contains(&rel.to_str().unwrap().replace('\\', "/")),
        "{err}"
    );
    let gitdir = a.team.join(".git");
    assert!(!gitdir.join("rebase-merge").exists() && !gitdir.join("rebase-apply").exists());
    assert_eq!(
        fs::read_to_string(a.team.join(&rel)).unwrap(),
        "alice edit\n"
    );
}

#[test]
fn dry_run_writes_nothing() {
    let (_tmp, mut a, mut b, bare) = world();
    let uid = add(&mut a.store, &a.project, Kind::Decision, "Prefer small PRs");
    a.store.set_shared(&uid, true).unwrap();
    let head_before = |p: &Path| git(p, &["rev-parse", "--verify", "-q", "HEAD"]);
    let (code, out, err) = sync(&mut a, true);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("would export: up to 1"), "{out}");
    assert!(team_files(&a.team).is_empty());
    assert!(git(&a.team, &["status", "--porcelain"]).is_empty());
    assert!(git(&bare, &["branch", "-a"]).is_empty());

    // Real sync, then a dry run for Bob must not touch his store or repo.
    assert_eq!(sync(&mut a, false).0, 0);
    git(&b.team, &["pull", "-q"]);
    let before = head_before(&b.team);
    let (code, out, _) = sync(&mut b, true);
    assert_eq!(code, 0);
    assert!(out.contains("would import: up to 1"), "{out}");
    assert!(
        b.store
            .get(&local_uid(&b.project, Kind::Decision, "Prefer small PRs"))
            .unwrap()
            .is_none()
    );
    assert_eq!(before, head_before(&b.team));
    assert!(git(&b.team, &["status", "--porcelain"]).is_empty());
}

#[test]
fn refuses_unrelated_dirty_changes() {
    let (_tmp, mut a, _b, _bare) = world();
    fs::write(a.team.join("notes.txt"), "wip").unwrap();
    let (code, _out, err) = sync(&mut a, false);
    assert_eq!(code, 1);
    assert!(err.contains("notes.txt"), "{err}");
}

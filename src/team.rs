//! Team sharing helpers: a project id that means the same thing on every
//! teammate's machine.
//!
//! Local project keys are absolute paths, which are meaningless elsewhere.
//! The portable id is the normalized `origin` remote, e.g. `github.com/org/app`.

use std::path::Path;
use std::process::Command;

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
}

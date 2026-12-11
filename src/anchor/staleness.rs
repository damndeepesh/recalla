//! Staleness check: re-reads anchored files and flags memories whose
//! symbol (or file) changed or vanished. Never clears; only `confirm` does.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use super::lang::{Def, MAX_SOURCE_BYTES, definitions, language_for};
use super::{contained_path, lines, normalized_hash};
use crate::model::{Anchor, Status};
use crate::store::{Store, StoreError};

/// What one [`check`] run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// Anchors examined.
    pub checked: usize,
    /// Anchors newly marked stale.
    pub stale_new: usize,
    /// Stale anchors whose code matches again. They stay stale until `confirm`.
    pub recovered: usize,
    /// Anchors left unexamined because the time budget ran out.
    pub skipped_budget: usize,
}

/// A parsed source file: text plus its definitions.
struct Parsed {
    path: PathBuf,
    src: String,
    /// Definitions, parsed on first use by a symbol anchor.
    defs: OnceCell<Vec<Def>>,
    /// Line keys, computed on first use by a path-only anchor.
    lines: OnceCell<HashSet<u32>>,
    /// Line signature for older path-only anchors that have none yet.
    signature: OnceCell<Option<String>>,
}

impl Parsed {
    fn defs(&self) -> &[Def] {
        self.defs.get_or_init(|| {
            language_for(&self.path).map_or_else(Vec::new, |l| definitions(l, &self.src))
        })
    }

    fn line_keys(&self) -> &HashSet<u32> {
        self.lines.get_or_init(|| lines::keys(&self.src))
    }

    fn signature(&self) -> Option<&str> {
        self.signature
            .get_or_init(|| lines::signature(&self.src))
            .as_deref()
    }
}

impl CheckReport {
    /// Machine-readable form (`recalla check --json`).
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "checked": self.checked,
            "stale_new": self.stale_new,
            "recovered": self.recovered,
            "skipped_budget": self.skipped_budget,
        })
    }
}

enum Verdict {
    Fresh,
    Stale(String),
    /// Can't tell (oversized, unreadable, unknown language): never stale.
    Unknown,
}

/// Per-run cache of read files keyed by path, valid while mtime and size match.
#[derive(Default)]
struct Cache {
    files: HashMap<PathBuf, (SystemTime, u64, Rc<Parsed>)>,
    /// Anchor path to its resolved file. Many anchors share a file, and
    /// resolving means a `realpath` call each time.
    paths: HashMap<String, Option<PathBuf>>,
}

impl Cache {
    fn resolve(&mut self, root: &Path, path: &str) -> Option<PathBuf> {
        self.paths
            .entry(path.to_owned())
            .or_insert_with(|| contained_path(root, path))
            .clone()
    }

    fn parsed(&mut self, file: &Path) -> Option<Rc<Parsed>> {
        let meta = fs::metadata(file).ok()?;
        let (mtime, size) = (meta.modified().ok()?, meta.len());
        if usize::try_from(size).ok()? > MAX_SOURCE_BYTES {
            return None;
        }
        if let Some((t, n, p)) = self.files.get(file)
            && (*t, *n) == (mtime, size)
        {
            return Some(Rc::clone(p));
        }
        let src = String::from_utf8_lossy(&fs::read(file).ok()?).into_owned();
        let parsed = Rc::new(Parsed {
            path: file.to_owned(),
            src,
            defs: OnceCell::new(),
            lines: OnceCell::new(),
            signature: OnceCell::new(),
        });
        self.files
            .insert(file.to_owned(), (mtime, size, Rc::clone(&parsed)));
        Some(parsed)
    }
}

fn verdict(root: &Path, a: &Anchor, cache: &mut Cache) -> Verdict {
    let Some(file) = cache.resolve(root, &a.path) else {
        return Verdict::Stale("file removed".to_owned());
    };
    let Some(symbol) = &a.symbol else {
        return file_verdict(&file, a, cache);
    };
    let Some(want) = &a.content_hash else {
        return Verdict::Fresh;
    };
    if language_for(&file).is_none() {
        return Verdict::Unknown;
    }
    let Some(parsed) = cache.parsed(&file) else {
        return Verdict::Unknown;
    };
    let Some(def) = parsed.defs().iter().find(|d| &d.qualified == symbol) else {
        return Verdict::Stale(format!("symbol removed: {symbol}"));
    };
    if normalized_hash(&parsed.src[def.range.clone()]) == *want {
        Verdict::Fresh
    } else {
        Verdict::Stale(format!("symbol changed: {symbol}"))
    }
}

/// Gives an older whole-file anchor a line sample of the file as it is now,
/// so later rewrites can be caught. It never flags anything by itself.
fn baseline_lines(
    store: &mut Store,
    root: &Path,
    anchor_id: i64,
    a: &Anchor,
    cache: &mut Cache,
) -> Result<(), StoreError> {
    let Some(file) = cache.resolve(root, &a.path) else {
        return Ok(());
    };
    if let Some(parsed) = cache.parsed(&file)
        && let Some(sig) = parsed.signature()
    {
        store.set_anchor_lines(anchor_id, sig)?;
    }
    Ok(())
}

/// A whole-file anchor is stale once most of the lines it sampled are gone.
/// Without a sample (older anchors) it can only go stale by deletion.
fn file_verdict(file: &Path, a: &Anchor, cache: &mut Cache) -> Verdict {
    let Some(sig) = &a.lines else {
        return Verdict::Fresh;
    };
    let Some(parsed) = cache.parsed(file) else {
        return Verdict::Unknown;
    };
    match lines::survival(sig, parsed.line_keys()) {
        Some(kept) if kept < lines::MIN_SURVIVAL => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=100
            let changed = ((1.0 - kept) * 100.0).round() as u32;
            Verdict::Stale(format!(
                "file mostly rewritten: {changed}% of its lines changed"
            ))
        }
        Some(_) => Verdict::Fresh,
        None => Verdict::Unknown,
    }
}

/// Checks every anchor of the live memories scoped to `project_key`, whose
/// files live under that directory (a project key is its root path). Stale anchors get a reason and their
/// memory becomes `needs_reverify` (only if it is `active`). With a
/// `budget`, stops once it is spent and counts the rest as skipped.
///
/// # Errors
/// Any store failure.
pub fn check(
    store: &mut Store,
    project_key: &str,
    budget: Option<Duration>,
) -> Result<CheckReport, StoreError> {
    let started = Instant::now();
    let mut report = CheckReport::default();
    let rows = store.anchors_for_project(project_key)?;
    let Ok(root) = Path::new(project_key).canonicalize() else {
        return Ok(report);
    };
    let mut cache = Cache::default();
    let mut flagged: HashSet<String> = HashSet::new();
    for (i, (uid, id, anchor, reason)) in rows.iter().enumerate() {
        if budget.is_some_and(|b| started.elapsed() >= b) {
            report.skipped_budget = rows.len() - i;
            break;
        }
        report.checked += 1;
        if anchor.symbol.is_none() && anchor.lines.is_none() && reason.is_none() {
            baseline_lines(store, &root, *id, anchor, &mut cache)?;
        }
        match (verdict(&root, anchor, &mut cache), reason) {
            (Verdict::Stale(why), None) => {
                store.mark_stale(*id, &why)?;
                report.stale_new += 1;
                if flagged.insert(uid.clone())
                    && store.get(uid)?.is_some_and(|m| m.status == Status::Active)
                {
                    store.set_status(uid, Status::NeedsReverify)?;
                }
            }
            (Verdict::Fresh, Some(_)) => report.recovered += 1,
            _ => {}
        }
    }
    Ok(report)
}

//! Line signatures for whole-file anchors. A path-only anchor has no symbol
//! hash to compare, so it keeps a small sample of the file's lines instead;
//! when most of the sample is gone, the file was rewritten under the memory.

use std::collections::HashSet;
use std::hash::BuildHasher;

use crate::redact::redact;

/// Lines kept in a signature: the ones with the smallest hashes, so the
/// same file always yields the same sample and edits shift it only a little.
const SAMPLE: usize = 64;
/// Fewer distinct lines than this and the file is too small to judge.
const MIN_LINES: usize = 8;
/// Below this share of sampled lines still present, the file counts as rewritten.
pub const MIN_SURVIVAL: f64 = 0.5;

/// Key of a line worth sampling: whitespace-insensitive, and only lines with
/// some substance (`}` or `else {` would match anywhere).
fn key(line: &str) -> Option<u32> {
    let mut hasher = blake3::Hasher::new();
    let mut alnum = 0;
    for (i, word) in line.split_whitespace().enumerate() {
        if i > 0 {
            hasher.update(b" ");
        }
        hasher.update(word.as_bytes());
        alnum += word.chars().filter(|c| c.is_alphanumeric()).count();
    }
    if alnum < 4 {
        return None;
    }
    let b = hasher.finalize();
    let b = b.as_bytes();
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Distinct line keys of `src`.
#[must_use]
pub fn keys(src: &str) -> HashSet<u32> {
    src.lines().filter_map(key).collect()
}

/// Signature of `src` as space-separated hex keys, or `None` when the file
/// has too few distinct lines. Lines the redactor would touch are left out,
/// so no secret-bearing line is ever hashed into the store.
#[must_use]
pub fn signature(src: &str) -> Option<String> {
    let mut by_key: Vec<(u32, &str)> = src.lines().filter_map(|l| key(l).map(|k| (k, l))).collect();
    by_key.sort_unstable_by_key(|(k, _)| *k);
    by_key.dedup_by_key(|(k, _)| *k);
    if by_key.len() < MIN_LINES {
        return None;
    }
    let sample: Vec<String> = by_key
        .into_iter()
        .filter(|(_, line)| redact(line).is_clean())
        .take(SAMPLE)
        .map(|(k, _)| format!("{k:08x}"))
        .collect();
    (sample.len() >= MIN_LINES).then(|| sample.join(" "))
}

/// Share of the signature's lines still present in `current`, or `None`
/// for a signature that doesn't parse.
#[must_use]
pub fn survival<S: BuildHasher>(signature: &str, current: &HashSet<u32, S>) -> Option<f64> {
    let sample: Vec<u32> = signature
        .split(' ')
        .map(|h| u32::from_str_radix(h, 16).ok())
        .collect::<Option<_>>()?;
    if sample.is_empty() {
        return None;
    }
    let kept = sample.iter().filter(|k| current.contains(k)).count();
    #[allow(clippy::cast_precision_loss)] // at most SAMPLE items
    Some(kept as f64 / sample.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(lines: std::ops::Range<usize>) -> String {
        use std::fmt::Write as _;
        lines.fold(String::new(), |mut out, i| {
            let _ = writeln!(out, "let value_{i} = compute({i});");
            out
        })
    }

    #[test]
    fn unchanged_and_reformatted_files_fully_survive() {
        let src = file(0..40);
        let sig = signature(&src).unwrap();
        assert_eq!(survival(&sig, &keys(&src)), Some(1.0));
        let reformatted = src.replace(" = ", "   =   ").replace('\n', "\n\n");
        assert_eq!(survival(&sig, &keys(&reformatted)), Some(1.0));
    }

    #[test]
    fn a_rewrite_drops_survival_and_a_small_edit_does_not() {
        let src = file(0..100);
        let sig = signature(&src).unwrap();
        let edited = src.replace("compute(7)", "compute(8)");
        assert!(survival(&sig, &keys(&edited)).unwrap() > 0.9);
        let rewritten = file(70..170);
        assert!(survival(&sig, &keys(&rewritten)).unwrap() < MIN_SURVIVAL);
    }

    #[test]
    fn tiny_or_trivial_files_have_no_signature() {
        assert_eq!(signature(&file(0..5)), None);
        assert_eq!(signature(&"}\n{\n)\n".repeat(50)), None);
    }

    #[test]
    fn secret_lines_are_never_sampled() {
        let mut src = file(0..20);
        let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0".repeat(2));
        let secret = format!("let token = \"{token}\";");
        src.push_str(&secret);
        let sig = signature(&src).unwrap();
        let secret_key = format!("{:08x}", key(&secret).unwrap());
        assert!(!sig.split(' ').any(|k| k == secret_key));
    }

    #[test]
    fn garbage_signatures_are_ignored() {
        assert_eq!(survival("zz", &HashSet::new()), None);
        assert_eq!(survival("", &HashSet::new()), None);
    }
}

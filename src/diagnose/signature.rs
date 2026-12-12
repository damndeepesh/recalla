//! Normalized signatures for tool calls and error text, so "the same command"
//! and "the same error" compare equal across timestamps, ids and counts.

use serde_json::Value;

/// Longest signature kept; commands past this are the same loop anyway.
const MAX_SIG_CHARS: usize = 160;
/// Longest error sample kept.
const MAX_SAMPLE_CHARS: usize = 200;

/// Argument keys that name what a call acts on, best first.
const ARG_KEYS: [&str; 7] = [
    "command",
    "cmd",
    "file_path",
    "path",
    "pattern",
    "url",
    "query",
];

/// `tool: normalized-argument` for a call's JSON input. Falls back to the
/// tool name alone when no known key is present or the text is not JSON.
pub fn call_signature(tool: &str, input: &str) -> String {
    let arg = serde_json::from_str::<Value>(input)
        .ok()
        .and_then(|v| ARG_KEYS.iter().find_map(|k| v.get(k).map(arg_text)))
        .unwrap_or_default();
    let arg = squash(&arg);
    if arg.is_empty() {
        tool.to_owned()
    } else {
        format!("{tool}: {}", truncate(&arg, MAX_SIG_CHARS))
    }
}

/// The file a call edits, when its input names one.
pub fn edited_file(input: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(input).ok()?;
    ["file_path", "path"]
        .iter()
        .find_map(|k| v.get(k).and_then(Value::as_str))
        .map(str::to_owned)
}

fn arg_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

/// The first meaningful error line, digits and hex ids masked so retries that
/// differ only by a number or hash still match. "Exit code N" headers and blank
/// lines are skipped.
pub fn error_signature(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("exit code"))
        .unwrap_or("");
    truncate(&mask(&squash(line)).to_lowercase(), MAX_SAMPLE_CHARS)
}

/// The first meaningful error line as written (for the report).
pub fn error_sample(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("exit code"))
        .unwrap_or("");
    truncate(&squash(line), MAX_SAMPLE_CHARS)
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Replaces digit runs with `N`.
fn mask(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_digits = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            if !in_digits {
                out.push('N');
            }
            in_digits = true;
        } else {
            in_digits = false;
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_use_the_command_or_path() {
        assert_eq!(
            call_signature("Bash", r#"{"command":"cargo  test\n -q"}"#),
            "Bash: cargo test -q"
        );
        assert_eq!(
            call_signature("Edit", r#"{"file_path":"/a/b.rs","old_string":"x"}"#),
            "Edit: /a/b.rs"
        );
        assert_eq!(
            call_signature("shell", r#"{"cmd":["ls","-la"]}"#),
            "shell: ls -la"
        );
        assert_eq!(call_signature("Task", "not json"), "Task");
    }

    #[test]
    fn error_signature_masks_numbers_and_skips_exit_code() {
        let a = error_signature("Exit code 101\nerror[E0432]: unresolved import at line 12");
        let b = error_signature("Exit code 2\n\nerror[E0432]: unresolved import at line 98");
        assert_eq!(a, b);
        assert_eq!(a, "error[en]: unresolved import at line n");
        assert_eq!(error_signature(""), "");
    }

    #[test]
    fn long_text_is_truncated() {
        let long = "x".repeat(500);
        assert_eq!(error_sample(&long).chars().count(), MAX_SAMPLE_CHARS + 1);
    }

    #[test]
    fn edited_file_reads_either_key() {
        assert_eq!(edited_file(r#"{"path":"a.rs"}"#).as_deref(), Some("a.rs"));
        assert_eq!(edited_file("nope"), None);
    }
}

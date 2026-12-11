//! The model behind the extractor. [`Backend`] is the seam tests fake;
//! [`ClaudeCli`] runs the user's own `claude` on their subscription.
//!
//! Never an API key: the child's environment is scrubbed of every variable
//! that would switch `claude` to API billing or a third-party provider.

use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::prompt::SCHEMA;

/// One answer from the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// The schema-shaped JSON object (`{"memories": [...]}`).
    pub answer: Value,
    /// What the CLI reported for this call, list price (0 when absent).
    pub cost_usd: f64,
}

/// Why a call failed. `UsageLimit` and `Unavailable` stop the whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    /// The CLI isn't installed or couldn't start.
    Unavailable(String),
    /// The subscription's usage limit was hit; resume later.
    UsageLimit(String),
    /// The call timed out.
    Timeout,
    /// Any other failure (non-zero exit, error result).
    Failed(String),
    /// The CLI answered but not with the schema'd object.
    BadOutput(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(m) => write!(f, "model unavailable: {m}"),
            Self::UsageLimit(m) => write!(f, "usage limit reached: {m}"),
            Self::Timeout => write!(f, "model call timed out"),
            Self::Failed(m) => write!(f, "model call failed: {m}"),
            Self::BadOutput(m) => write!(f, "unexpected model output: {m}"),
        }
    }
}

impl std::error::Error for BackendError {}

impl BackendError {
    /// True when retrying the next chunk cannot succeed.
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Unavailable(_) | Self::UsageLimit(_))
    }
}

/// Something that answers an extraction prompt.
pub trait Backend {
    /// Sends `prompt`; returns the schema-shaped answer.
    ///
    /// # Errors
    /// See [`BackendError`].
    fn complete(&self, prompt: &str) -> Result<Completion, BackendError>;

    /// One line for the consent prompt: which model, and where text goes.
    fn describe(&self) -> String {
        "Only redacted text is sent.".to_owned()
    }
}

/// Variables that make `claude` bill an API account or use another provider.
const SCRUBBED_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

/// The user's `claude` CLI in print mode.
#[derive(Debug, Clone)]
pub struct ClaudeCli {
    pub program: PathBuf,
    pub model: String,
    pub timeout: Duration,
}

impl ClaudeCli {
    /// `claude` from `PATH`, the cheap model, a 3-minute call limit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            program: PathBuf::from("claude"),
            model: "haiku".to_owned(),
            timeout: Duration::from_secs(180),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args([
            "-p",
            "--output-format",
            "json",
            "--no-session-persistence",
            "--tools",
            "",
            "--disable-slash-commands",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--model",
            &self.model,
            "--json-schema",
            SCHEMA,
        ]);
        for var in SCRUBBED_ENV {
            cmd.env_remove(var);
        }
        // Neutral cwd: the CLI creates a per-cwd project dir, and a repo's
        // CLAUDE.md must not leak into the extraction.
        cmd.current_dir(std::env::temp_dir());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

impl Default for ClaudeCli {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for ClaudeCli {
    fn describe(&self) -> String {
        "Uses your `claude` CLI and its subscription. Only redacted text is sent; nothing leaves \
         this machine except through that CLI."
            .to_owned()
    }

    fn complete(&self, prompt: &str) -> Result<Completion, BackendError> {
        let mut child = self
            .command()
            .spawn()
            .map_err(|e| BackendError::Unavailable(format!("{}: {e}", self.program.display())))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let prompt = prompt.to_owned();
        // A thread feeds stdin so a child that stops reading can't deadlock us.
        let writer = thread::spawn(move || stdin.write_all(prompt.as_bytes()));
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let out = thread::spawn(move || read_all(&mut stdout));
        let err = thread::spawn(move || read_all(&mut stderr));

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(BackendError::Timeout);
                }
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(e) => return Err(BackendError::Failed(e.to_string())),
            }
        };
        let _ = writer.join();
        let stdout = out.join().unwrap_or_default();
        let stderr = err.join().unwrap_or_default();
        let parsed = parse_output(&stdout);
        if status.success() {
            return parsed;
        }
        // A non-zero exit may carry the reason as plain text on either stream.
        let text = format!("{stdout}\n{stderr}");
        Err(match parsed {
            Err(e @ (BackendError::UsageLimit(_) | BackendError::Unavailable(_))) => e,
            _ if looks_like_limit(&text) => BackendError::UsageLimit(clip(&text)),
            _ if looks_like_auth(&text) => BackendError::Unavailable(clip(&text)),
            Err(e) => e,
            Ok(_) => BackendError::Failed(clip(&stderr)),
        })
    }
}

fn read_all(r: &mut impl Read) -> String {
    let mut buf = Vec::new();
    let _ = r.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Interprets `claude -p --output-format json` stdout.
///
/// # Errors
/// `UsageLimit` for a limit message, `Failed` for other error results,
/// `BadOutput` when no schema'd object can be found.
pub fn parse_output(stdout: &str) -> Result<Completion, BackendError> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|_| BackendError::BadOutput("not JSON".to_owned()))?;
    let result = v.get("result").and_then(Value::as_str).unwrap_or("");
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        let msg = clip(result);
        return Err(if looks_like_limit(&msg) {
            BackendError::UsageLimit(msg)
        } else if looks_like_auth(&msg) {
            BackendError::Unavailable(msg)
        } else {
            BackendError::Failed(msg)
        });
    }
    let answer = v
        .get("structured_output")
        .filter(|s| s.is_object())
        .cloned()
        .or_else(|| {
            serde_json::from_str::<Value>(result)
                .ok()
                .filter(Value::is_object)
        })
        .ok_or_else(|| BackendError::BadOutput("no structured_output".to_owned()))?;
    let cost_usd = v
        .get("total_cost_usd")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    Ok(Completion { answer, cost_usd })
}

fn looks_like_limit(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("usage limit") || m.contains("rate limit") || m.contains("limit reached")
}

/// Logged out or bad credentials: no chunk can succeed until the user logs in.
fn looks_like_auth(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    [
        "not logged in",
        "/login",
        "invalid api key",
        "authentication",
        "oauth token",
    ]
    .iter()
    .any(|p| m.contains(p))
}

/// First 300 chars, for error messages (never the prompt).
fn clip(s: &str) -> String {
    s.trim().chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cli_consent_line_names_the_subscription() {
        let line = ClaudeCli::new().describe();
        assert!(line.contains("`claude` CLI") && line.contains("subscription"));
    }

    #[test]
    fn reads_structured_output_and_cost() {
        let out = json!({"is_error": false, "result": "x", "total_cost_usd": 0.002,
            "structured_output": {"memories": []}})
        .to_string();
        let c = parse_output(&out).unwrap();
        assert_eq!(c.answer, json!({"memories": []}));
        assert!((c.cost_usd - 0.002).abs() < 1e-9);
    }

    #[test]
    fn falls_back_to_json_in_result() {
        let out = json!({"is_error": false, "result": "{\"memories\":[]}"}).to_string();
        assert_eq!(parse_output(&out).unwrap().answer, json!({"memories": []}));
    }

    #[test]
    fn limit_errors_are_fatal() {
        let out = json!({"is_error": true, "result": "Claude usage limit reached. Resets at 5pm."})
            .to_string();
        let e = parse_output(&out).unwrap_err();
        assert!(matches!(e, BackendError::UsageLimit(_)));
        assert!(e.is_fatal());
    }

    #[test]
    fn a_logged_out_cli_is_fatal() {
        let out =
            json!({"is_error": true, "result": "Not logged in. Please run /login"}).to_string();
        let e = parse_output(&out).unwrap_err();
        assert!(e.is_fatal(), "{e:?}");
    }

    #[test]
    fn other_errors_are_per_chunk() {
        let out = json!({"is_error": true, "result": "overloaded"}).to_string();
        let e = parse_output(&out).unwrap_err();
        assert!(matches!(e, BackendError::Failed(_)));
        assert!(!e.is_fatal());
    }

    #[test]
    fn garbage_is_bad_output() {
        assert!(matches!(
            parse_output("nope"),
            Err(BackendError::BadOutput(_))
        ));
        let out = json!({"is_error": false, "result": "plain words"}).to_string();
        assert!(matches!(
            parse_output(&out),
            Err(BackendError::BadOutput(_))
        ));
    }

    #[test]
    fn child_env_drops_every_api_billing_variable() {
        let cmd = ClaudeCli::new().command();
        let removed: Vec<_> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for var in SCRUBBED_ENV {
            assert!(removed.iter().any(|r| r == var), "{var} not scrubbed");
        }
        assert!(cmd.get_args().any(|a| a == "--no-session-persistence"));
        assert!(!cmd.get_args().any(|a| a == "--bare"));
    }

    #[test]
    fn missing_program_is_unavailable() {
        let cli = ClaudeCli {
            program: PathBuf::from("/definitely/not/claude"),
            ..ClaudeCli::new()
        };
        assert!(cli.complete("hi").unwrap_err().is_fatal());
    }

    #[cfg(unix)]
    mod unix {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        /// A fake `claude` plus a lock: while one test has a script open for
        /// writing, another test's fork would inherit the fd and the exec fails
        /// with ETXTBSY, so the script tests run one at a time.
        struct Scripted {
            cli: ClaudeCli,
            _lock: std::sync::MutexGuard<'static, ()>,
        }

        impl std::ops::Deref for Scripted {
            type Target = ClaudeCli;
            fn deref(&self) -> &ClaudeCli {
                &self.cli
            }
        }

        impl std::ops::DerefMut for Scripted {
            fn deref_mut(&mut self) -> &mut ClaudeCli {
                &mut self.cli
            }
        }

        fn script(dir: &std::path::Path, body: &str) -> Scripted {
            static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let lock = SPAWN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let p = dir.join("claude");
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            Scripted {
                cli: ClaudeCli {
                    program: p,
                    timeout: Duration::from_secs(5),
                    ..ClaudeCli::new()
                },
                _lock: lock,
            }
        }

        #[test]
        fn round_trip_and_env_scrub() {
            let d = tempfile::tempdir().unwrap();
            // Echo the prompt length and whether the key leaked into the answer.
            let cli = script(
                d.path(),
                r#"in=$(cat); printf '{"is_error":false,"structured_output":{"memories":[],"seen":"%s","key":"%s"}}' "${#in}" "${ANTHROPIC_API_KEY:-none}""#,
            );
            let c = cli.complete("hello").unwrap();
            assert_eq!(c.answer["seen"], "5");
            assert_eq!(c.answer["key"], "none");
        }

        #[test]
        fn nonzero_exit_without_json_fails() {
            let d = tempfile::tempdir().unwrap();
            let cli = script(d.path(), "cat >/dev/null; echo boom >&2; exit 3");
            assert!(matches!(cli.complete("x"), Err(BackendError::BadOutput(_))));
        }

        #[test]
        fn hung_child_times_out() {
            let d = tempfile::tempdir().unwrap();
            let mut cli = script(d.path(), "sleep 30");
            cli.timeout = Duration::from_millis(200);
            assert_eq!(cli.complete("x").unwrap_err(), BackendError::Timeout);
        }
    }
}

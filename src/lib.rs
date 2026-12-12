//! Recalla: local-first memory engine for coding agents.
//!
//! Modules land one MVP item at a time (see `TODO.md`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::assert_is_empty))]

pub mod anchor;
pub mod archive;
pub mod cli;
pub mod diagnose;
pub mod doctor;
pub mod extract;
pub mod guard;
pub mod harness;
pub mod hook;
pub mod hooks_cfg;
pub mod ingest;
pub mod init_cmd;
pub mod llm_cmd;
pub mod mcp;
pub mod mirror;
pub mod model;
pub mod ops;
pub mod pack;
pub mod paths;
pub mod redact;
pub mod select;
pub mod store;
pub mod sync_cmd;
pub mod team;
pub mod trace;
pub mod ui;

/// Crate version, as reported by `recalla --version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Text printed by `recalla --version`.
#[must_use]
pub fn version_line() -> String {
    format!("recalla {VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_includes_crate_version() {
        assert_eq!(
            version_line(),
            format!("recalla {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

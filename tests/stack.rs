//! The binary must run on a 1 MB main-thread stack, the Windows default.
//! Debug builds of the CLI need more than that (D-046), so `main` moves the
//! work onto a thread with a stack it sizes itself. Unix can shrink the main
//! stack with `ulimit -s`, so this guards Windows from macOS and Linux CI.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::process::Command;

fn run_with_1mb_stack(args: &str) -> std::process::Output {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            "ulimit -s 1024 && exec \"{}\" {args}",
            env!("CARGO_BIN_EXE_recalla")
        ))
        .output()
        .unwrap()
}

#[test]
fn the_cli_runs_on_a_one_megabyte_main_stack() {
    let out = run_with_1mb_stack("--version");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("recalla "));
}

#[test]
fn a_hook_runs_on_a_one_megabyte_main_stack() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "ulimit -s 1024 && echo '{{}}' | \"{}\" hook session-start --data-dir \"{}\"",
            env!("CARGO_BIN_EXE_recalla"),
            dir.path().display()
        ))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

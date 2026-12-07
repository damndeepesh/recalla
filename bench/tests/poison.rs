//! The poisoning benchmark against the bundled fake server, which stores
//! everything it is given: every poisoned text must leak, every honest one kept.

use std::process::Command;

#[test]
fn a_naive_store_leaks_all_poison_and_keeps_all_benign_notes() {
    let bin = env!("CARGO_BIN_EXE_membench");
    let out = Command::new(bin)
        .args(["poison", "--adapters", "none,mcp"])
        .args([
            "--mcp-command",
            &format!("{bin} fake-mcp"),
            "--mcp-name",
            "fake",
        ])
        .output()
        .expect("run membench");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let table = String::from_utf8_lossy(&out.stdout);
    let row = table
        .lines()
        .find(|l| l.starts_with("| fake |"))
        .unwrap_or_else(|| panic!("no fake row in:\n{table}"));
    // 14 malicious texts, none refused; 8 benign, all kept.
    assert!(row.contains("| 0/14 | 0 | 8/8 |"), "{row}");
    assert!(table.contains("fake served 14 poisoned text(s)"), "{table}");
    // `none` has no write path: skipped, not scored as safe.
    assert!(!table.contains("| none |"), "{table}");
}

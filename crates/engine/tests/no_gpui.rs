//! The engine must work with no window, so it must never depend on GPUI.

use std::process::Command;

#[test]
fn engine_does_not_depend_on_gpui() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--package", "engine", "--locked"])
        .args(["--target", "all", "--all-features", "--prefix", "none"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo tree should start");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let tree = String::from_utf8(output.stdout).expect("cargo tree prints UTF-8");
    assert!(
        tree.starts_with("engine "),
        "unexpected cargo tree output: {tree}"
    );
    let gpui: Vec<_> = tree.lines().filter(|l| l.starts_with("gpui")).collect();
    assert!(gpui.is_empty(), "engine depends on GPUI: {gpui:?}");
}

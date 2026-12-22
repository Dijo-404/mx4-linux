use std::fs;
use std::process::Command;

#[test]
fn a_moved_checkout_is_checked_itself() {
    let checkout = tempfile::tempdir().unwrap();
    let package = checkout.path().join("crates/xtask");
    fs::create_dir_all(&package).unwrap();
    fs::write(checkout.path().join("install.sh"), "# one\n# two\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("check-clean")
        .env("CARGO_MANIFEST_DIR", package)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "install.sh:2: more than one comment line\n"
    );
}

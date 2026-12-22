use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn only_the_user_can_open_the_build_folder() {
    let fakes = tempfile::tempdir().unwrap();
    let curl = fakes.path().join("curl");
    let script = "#!/bin/sh\nfor last; do :; done\nstat -c %a \"${last%/*}\"\nexit 1\n";
    fs::write(&curl, script).unwrap();
    fs::set_permissions(&curl, Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("layer-shell")
        .arg(fakes.path().join("prefix"))
        .env("PATH", format!("{}:{path}", fakes.path().display()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "700\n");
}

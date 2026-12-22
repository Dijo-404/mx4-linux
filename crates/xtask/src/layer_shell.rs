use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

use anyhow::{Result, ensure};

use crate::{output, run};

// From https://github.com/wmww/gtk4-layer-shell (MIT), release v1.3.0.
const COMMIT: &str = "1c963c51514581c41b9bdae08cdf69171265cdda";
const SHA256: &str = "22be5f5edf487cfb87266f0e71c400b11322082a4dc99832e5a54a4fca3d5a7c";

pub fn install(prefix: Option<&Path>) -> Result<()> {
    let is_root = fs::metadata("/proc/self")?.uid() == 0;
    let sudo = prefix.is_none() && !is_root;
    let prefix = prefix.unwrap_or(Path::new("/usr/local"));
    let installer = |program| {
        let mut command = Command::new(if sudo { "sudo" } else { program });
        if sudo {
            command.arg(program);
        }
        command
    };

    let work = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let archive = work.path().join("source.tar.gz");
    let source = work.path().join(format!("gtk4-layer-shell-{COMMIT}"));
    let build = work.path().join("build");
    run(Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--tlsv1.2"])
        .args(["--connect-timeout", "10", "--max-time", "120"])
        .arg(format!(
            "https://codeload.github.com/wmww/gtk4-layer-shell/tar.gz/{COMMIT}"
        ))
        .arg("-o")
        .arg(&archive))?;
    ensure!(
        output(Command::new("sha256sum").arg("--").arg(&archive))?.starts_with(SHA256),
        "gtk4-layer-shell source checksum failed."
    );
    run(Command::new("tar")
        .args(["--extract", "--gzip", "--no-same-owner", "--file"])
        .arg(&archive)
        .arg("--directory")
        .arg(work.path()))?;
    run(Command::new("meson")
        .arg("setup")
        .args([&build, &source])
        .arg("--prefix")
        .arg(prefix)
        .args(["--buildtype=release", "--libdir=lib"])
        .args(["-Dintrospection=false", "-Dvapi=false", "-Dexamples=false"])
        .args(["-Ddocs=false", "-Dtests=false"]))?;
    run(Command::new("meson").args(["compile", "-C"]).arg(&build))?;
    run(installer("meson")
        .args(["install", "--no-rebuild", "-C"])
        .arg(&build))?;
    run(installer("install")
        .arg("-Dm644")
        .arg(source.join("LICENSE"))
        .arg(prefix.join("share/licenses/gtk4-layer-shell/LICENSE")))?;
    if sudo || is_root {
        run(&mut installer("ldconfig"))?;
    }
    Ok(())
}

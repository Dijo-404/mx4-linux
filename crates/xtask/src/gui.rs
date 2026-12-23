use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::root;

pub fn test(filters: &[String]) -> Result<ExitCode> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let mut server = Command::new("setpriv")
        .args(["--pdeathsig", "TERM", "gtk4-broadwayd", "--unixsocket"])
        .arg(home.join("http"))
        .arg(":0")
        .env("XDG_RUNTIME_DIR", home)
        .stdout(Stdio::null())
        .spawn()
        .context("Cannot start setpriv")?;
    while !home.join("broadway1.socket").exists() {
        if let Some(status) = server.try_wait()? {
            bail!("gtk4-broadwayd ended: {status}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let status = Command::new("cargo")
        .args(["test", "--package", "mx4-linux", "--lib", "--"])
        .arg("--include-ignored")
        .args(filters)
        .current_dir(root()?)
        .env_remove("NIRI_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("GDK_BACKEND", "broadway")
        .env("BROADWAY_DISPLAY", ":0")
        .status();
    server.kill()?;
    server.wait()?;
    let code = status.context("Cannot start cargo")?.code();
    Ok(code.map_or(ExitCode::FAILURE, |code| ExitCode::from(code as u8)))
}

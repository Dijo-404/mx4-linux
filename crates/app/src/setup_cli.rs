use std::{
    env,
    fmt::Write as _,
    fs::{self, File, Permissions},
    io::{self, Write as _},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use gtk::glib;
use mx4_core::{config::which, input::wtype_beside, storage::link_target};
use mx4_device::hidraw::{self, SYSTEM_CLASS};
use tempfile::NamedTempFile;

use crate::{assets::APP_ICON, cli::is_accessible};

const MOUSE_RULE_PATH: &str = "/etc/udev/rules.d/70-mx4-linux.rules";
const MOUSE_RULE: &str = include_str!("../../../data/70-mx4-linux.rules");
const INPUT_RULE_PATH: &str = "/etc/udev/rules.d/71-mx4-input.rules";
const INPUT_RULE: &str = include_str!("../../../data/71-mx4-input.rules");
const LAUNCHER: &str = include_str!("../../../data/io.github.mx4linux.Control.desktop");
const SERVICE: &str = include_str!("../../../data/mx4-linux.service");
const SERVICE_NAME: &str = "mx4-linux.service";
const FONTS: [(&str, &[u8]); 3] = [
    (
        "JetBrainsMono-Bold.ttf",
        include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    ),
    (
        "JetBrainsMono-Regular.ttf",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    ),
    ("OFL.txt", include_bytes!("../assets/fonts/OFL.txt")),
];
const WTYPE_COMMIT: &str = "d71be3a7b3f93b534a2823fd68cabd7ac2a02359";
const WTYPE_SHA256: &str = "0e16ae99778082fa4c85a52b3a9222291b776c79dffb31085c275c2b5da11360";

pub fn mouse_access_command() -> String {
    let on_path = which("mx4-linux").and_then(|path| path.canonicalize().ok());
    let program = match env::current_exe() {
        Ok(program) if on_path.as_ref() != Some(&program) => glib::shell_quote(program),
        _ => "mx4-linux".into(),
    };
    format!("{} setup mouse-access", program.display())
}

pub fn desktop(autostart: bool, remove_autostart: bool) -> Result<String> {
    let unit = glib::user_config_dir()
        .join("systemd/user")
        .join(SERVICE_NAME);
    if remove_autostart {
        if unit.is_file() {
            systemctl(&["disable", "--now", SERVICE_NAME])?;
            fs::remove_file(&unit)
                .map_err(|error| anyhow!("Cannot remove {}: {error}", unit.display()))?;
            systemctl(&["daemon-reload"])?;
        }
        return Ok("Login autostart removed.\n".to_owned());
    }
    let program = installed_program()?;
    let program = program
        .to_str()
        .context("The install path is not valid UTF-8.")?;

    if autostart || unit.is_file() {
        // systemd rejects these in an executable path; spaces are quoted, $ is literal there and % is a specifier.
        ensure!(
            !program.contains(['"', '\\', '\n']),
            "Autostart needs a path without quotes, backslashes or newlines."
        );
        let start = format!("ExecStart=\"{}\" gui", program.replace('%', "%%"));
        let service = SERVICE.replace("ExecStart=mx4-linux gui", &start);
        write(&link_target(&unit), service.as_bytes(), 0o644)?;
        let _ = systemctl(&["daemon-reload"]);
    }

    let data = glib::user_data_dir();
    let icons = data.join("icons/hicolor");
    let icon = icons.join("scalable/apps/io.github.mx4linux.Control.svg");
    write(&icon, APP_ICON, 0o644)?;
    File::open(&icons)?.set_modified(SystemTime::now())?;
    if icons.join("icon-theme.cache").is_file() && which("gtk-update-icon-cache").is_some() {
        run(Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(&icons))?;
    }

    let launcher = LAUNCHER.replace(
        "Exec=mx4-linux",
        &format!("Exec=\"{}\"", desktop_quoted(program)),
    );
    let path = data.join("applications/io.github.mx4linux.Control.desktop");
    write(&link_target(&path), launcher.as_bytes(), 0o644)?;

    if !has_font(80) || !has_font(200) {
        let fonts = data.join("fonts");
        for (name, content) in FONTS {
            write(
                &fonts.join("mx4-linux-jetbrains-mono").join(name),
                content,
                0o644,
            )?;
        }
        // The parent too: its cache may be older than the new directory by less than one timestamp.
        if which("fc-cache").is_some() {
            run(Command::new("fc-cache").arg("--force").arg(&fonts))?;
        }
    }

    let mut output = format!("Launcher added for {program}\n");
    if autostart {
        systemctl(&["enable", "--now", SERVICE_NAME]).map_err(|error| {
            anyhow!("The launcher was added, but the login service could not be enabled: {error}")
        })?;
        let _ = writeln!(output, "Login autostart enabled: {}", unit.display());
    }
    Ok(output)
}

pub fn mouse_access(dry_run: bool) -> Result<String> {
    let interfaces = hidraw::interfaces(Path::new(SYSTEM_CLASS));
    let interfaces: Vec<_> = interfaces.into_iter().map(|(path, _)| path).collect();
    if !dry_run && !is_root() {
        if has_mouse_access(Path::new(MOUSE_RULE_PATH), &interfaces, Path::new("/dev")) {
            return Ok("Mouse access is already set up.\n".to_owned());
        }
        return as_root("mouse-access");
    }
    let mut output = grant(dry_run, None, MOUSE_RULE_PATH, MOUSE_RULE, &interfaces)?;
    let count = interfaces.len();
    output += &if dry_run {
        format!("Dry run: {count} matching connected interfaces; nothing changed.\n")
    } else {
        format!(
            "MX4 rule installed and applied to {count} connected interfaces. Refresh the app.\n"
        )
    };
    if !dry_run && count == 0 {
        output += "Connect the receiver or Bluetooth mouse to apply device access.\n";
    }
    Ok(output)
}

fn has_mouse_access(rule: &Path, interfaces: &[PathBuf], dev: &Path) -> bool {
    let mut nodes = interfaces.iter().filter_map(|path| path.file_name());
    fs::read(rule).is_ok_and(|rule| rule == MOUSE_RULE.as_bytes())
        && nodes.all(|name| is_accessible(&dev.join(name)))
}

pub fn keyboard_access(dry_run: bool) -> Result<String> {
    if !dry_run && !is_root() {
        return as_root("keyboard-access");
    }
    let device = [PathBuf::from("/sys/class/misc/uinput")];
    let module = Some("modprobe uinput");
    let output = grant(dry_run, module, INPUT_RULE_PATH, INPUT_RULE, &device)?;
    Ok(output
        + if dry_run {
            "Dry run: nothing changed.\n"
        } else {
            "Smart Actions virtual-keyboard access applied. Shortcuts are ready for the active local desktop user.\n"
        })
}

pub fn wtype() -> Result<String> {
    let program = installed_program()?;
    if let Some(helper) = wtype_beside(&program) {
        return Ok(format!(
            "Native Wayland keyboard helper is ready: {}\n",
            helper.display()
        ));
    }
    for tool in [
        "curl",
        "sha256sum",
        "tar",
        "meson",
        "ninja",
        "pkg-config",
        "cc",
        "wayland-scanner",
    ] {
        ensure!(
            which(tool).is_some(),
            "Cannot build wtype: install {tool}, or install your distribution's wtype package."
        );
    }
    run(Command::new("pkg-config").args(["--exists", "wayland-client", "wayland-cursor", "xkbcommon"]))
        .map_err(|_| anyhow!("Cannot build wtype: install Wayland and xkbcommon development packages, or your distribution's wtype package."))?;

    let work = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let archive = work.path().join("wtype.tar.gz");
    run(Command::new("curl")
        .args(["--fail", "--location", "--proto", "=https", "--tlsv1.2"])
        .args(["--connect-timeout", "10", "--max-time", "60"])
        .arg(format!(
            "https://codeload.github.com/atx/wtype/tar.gz/{WTYPE_COMMIT}"
        ))
        .arg("-o")
        .arg(&archive))?;
    let checksum = Command::new("sha256sum").arg(&archive).output()?;
    ensure!(
        checksum.stdout.starts_with(WTYPE_SHA256.as_bytes()),
        "wtype source checksum failed. Nothing was installed."
    );
    run(Command::new("tar")
        .args(["--extract", "--gzip", "--no-same-owner", "--file"])
        .arg(&archive)
        .arg("--directory")
        .arg(work.path()))?;
    let source = work.path().join(format!("wtype-{WTYPE_COMMIT}"));
    let build = work.path().join("build");
    run(Command::new("meson")
        .arg("setup")
        .args([&build, &source])
        .arg("--buildtype=release"))?;
    run(Command::new("meson").args(["compile", "-C"]).arg(&build))?;

    // v0.4 has no --version; without arguments it prints its usage before it connects to Wayland.
    let check = Command::new(build.join("wtype"))
        .env("WAYLAND_DISPLAY", "mx4-wtype-build-check-no-display")
        .output()?;
    ensure!(
        !check.status.success(),
        "Unexpected wtype usage-check result."
    );
    let usage = [check.stdout, check.stderr].concat();
    ensure!(
        usage.starts_with(b"Usage:"),
        "wtype binary verification failed: {}",
        String::from_utf8_lossy(&usage)
    );

    let licence = program.with_file_name("../licenses/wtype.txt");
    write(&licence, &fs::read(source.join("LICENSE"))?, 0o644)?;
    let helper = program.with_file_name("wtype");
    write(&helper, &fs::read(build.join("wtype"))?, 0o755)?;
    Ok(format!(
        "Installed native Wayland keyboard helper: {}\n",
        helper.display()
    ))
}

fn installed_program() -> Result<PathBuf> {
    let program = env::current_exe()?;
    ensure!(
        program
            .parent()
            .is_some_and(|parent| parent.ends_with("bin")),
        "This is not an installation. Run install.sh first; it uses this command."
    );
    Ok(program)
}

fn desktop_quoted(program: &str) -> String {
    // Desktop entries quote like a shell first, and then escape the backslashes again as in any of their strings.
    let mut quoted = program.to_owned();
    for character in ['\\', '"', '`', '$'] {
        quoted = quoted.replace(character, &format!("\\{character}"));
    }
    quoted.replace('\\', "\\\\").replace('%', "%%")
}

fn has_font(weight: u32) -> bool {
    let found = Command::new("fc-match")
        .args(["--format", "%{family}|%{weight}|%{slant}"])
        .arg(format!("JetBrains Mono:weight={weight}:slant=0"))
        .output();
    found.is_ok_and(|found| {
        let font = String::from_utf8_lossy(&found.stdout);
        font.contains("JetBrains Mono") && font.ends_with(&format!("|{weight}|0"))
    })
}

fn is_root() -> bool {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

fn as_root(step: &str) -> Result<String> {
    let program = env::current_exe()?;
    let mut sudo = Command::new("sudo");
    let error = sudo.arg("--").arg(program).args(["setup", step]).exec();
    bail!("Cannot run sudo: {error}")
}

fn grant(
    dry_run: bool,
    module: Option<&str>,
    path: &str,
    rule: &str,
    devices: &[PathBuf],
) -> Result<String> {
    let mut apply = vec!["udevadm control --reload-rules".to_owned()];
    if !devices.is_empty() {
        let mut trigger = "udevadm trigger --action=change --settle".to_owned();
        for device in devices {
            let _ = write!(trigger, " {}", device.display());
        }
        apply.push(trigger);
    }
    if dry_run {
        let module = module.map_or(String::new(), |module| format!("{module}\n"));
        return Ok(format!(
            "{module}write {path}:\n{rule}{}\n",
            apply.join("\n")
        ));
    }
    let run_line = |line: &str| {
        let mut words = line.split(' ');
        run(Command::new(words.next().unwrap_or_default()).args(words))
    };
    module.map_or(Ok(()), run_line)?;
    write(Path::new(path), rule.as_bytes(), 0o644)?;
    apply.iter().try_for_each(|line| run_line(line))?;
    Ok(String::new())
}

fn systemctl(arguments: &[&str]) -> Result<()> {
    run(Command::new("systemctl").arg("--user").args(arguments))
}

fn run(command: &mut Command) -> Result<()> {
    let status = command.status();
    let program = command.get_program().display();
    let status = status.map_err(|error| anyhow!("Cannot run {program}: {error}"))?;
    ensure!(status.success(), "{program} failed: {status}");
    Ok(())
}

fn write(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let replace = || -> io::Result<()> {
        let directory = path.parent().unwrap_or(path);
        fs::create_dir_all(directory)?;
        let mut file = NamedTempFile::new_in(directory)?;
        file.write_all(content)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        file.persist(path)?;
        Ok(())
    };
    replace().map_err(|error| anyhow!("Cannot write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_access_needs_the_current_rule_and_every_node() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let rule = folder.path().join("rule");
        let interfaces = ["hidraw1", "hidraw2"].map(|name| Path::new(SYSTEM_CLASS).join(name));
        let is_ready = || has_mouse_access(&rule, &interfaces, folder.path());
        fs::write(folder.path().join("hidraw1"), "")?;
        fs::write(folder.path().join("hidraw2"), "")?;
        assert!(!is_ready());
        fs::write(&rule, "an older rule")?;
        assert!(!is_ready());
        fs::write(&rule, MOUSE_RULE)?;
        assert!(is_ready());
        fs::remove_file(folder.path().join("hidraw2"))?;
        assert!(!is_ready());
        Ok(())
    }
}

use std::{
    env,
    ffi::{CString, OsStr},
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use mx4_core::{
    config::DesktopConfigStore,
    execute::Executor,
    profiles::{ProfileStore, RememberedSettingsStore, WriteReply},
    reporting,
    storage::{self, FileLock},
};
use mx4_device::{
    engine::{self, Engine},
    hidpp::{ONE_SHOT_SOFTWARE_ID, SOFTWARE_ID},
    hidraw::Hardware,
};
use serde_json::{Value as Json, json};

use crate::{
    application::{self, Options},
    applications,
    backend::Backend,
    desktop_cli,
    device_process::DeviceProcess,
    setup_cli::{self, MOUSE_ACCESS_COMMAND},
};

const UDEV_RULES: [&str; 4] = [
    "etc/udev/rules.d/70-mx4-linux.rules",
    "etc/udev/rules.d/42-logitech-unify-permissions.rules",
    "usr/lib/udev/rules.d/70-mx4-linux.rules",
    "usr/lib/udev/rules.d/42-logitech-unify-permissions.rules",
];

const ONE_SHOT_LOCK: &str = "one-shot.lock";

#[derive(Parser)]
#[command(name = "mx4-linux", version, about = "MX Master 4 controls for Linux")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Open the native GTK 4 control panel (default)")]
    Gui {
        #[arg(long, help = "Preview without accessing hardware")]
        demo: bool,
        #[arg(
            long,
            help = "Start hidden and resume integration saved by Enable (for login autostart)"
        )]
        background: bool,
    },
    #[command(
        about = "Open Actions Ring for the focused application (also usable in a desktop key binding)"
    )]
    Ring {
        #[arg(long, help = "Select actions without executing them")]
        preview: bool,
    },
    #[command(about = "Configure, inspect and run Smart Actions")]
    Actions {
        #[command(subcommand)]
        command: Actions,
    },
    #[command(about = "Read MX Master 4 devices and supported settings")]
    Devices {
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(about = "Check Logitech device access")]
    Doctor {
        #[arg(long, help = "Machine-readable output")]
        json: bool,
    },
    #[command(about = "Apply one setting to a selected mouse")]
    Set {
        #[arg(help = "Device ID from devices --json")]
        device: String,
        #[arg(help = "Setting name from devices --json")]
        setting: String,
        #[arg(
            allow_negative_numbers = true,
            help = "JSON boolean/integer, e.g. true or 1600; choice IDs are numeric"
        )]
        value: String,
        #[arg(
            long,
            allow_negative_numbers = true,
            help = "Button ID for a button assignment"
        )]
        key: Option<i64>,
    },
    #[command(about = "Save, list, or apply local profiles")]
    Profile {
        action: ProfileAction,
        name: Option<String>,
        #[arg(long, help = "Select device ID; optional when one mouse is online")]
        device: Option<String>,
    },
    #[command(about = "Set up access, launcher and helpers after the installation")]
    Setup {
        #[command(subcommand)]
        command: Setup,
    },
    #[command(
        hide = true,
        about = "Serve the mouse to the window over standard input and output"
    )]
    Device {
        #[arg(
            long,
            help = "Serve a single command, maybe next to the device process of the window"
        )]
        one_shot: bool,
    },
}

#[derive(Subcommand)]
enum Actions {
    #[command(about = "List available action IDs")]
    List,
    #[command(about = "Print the configuration or one action")]
    Show { id: Option<String> },
    #[command(about = "Execute a routine in the focused application")]
    Run {
        id: String,
        #[arg(long, help = "Validate and print steps without running them")]
        dry_run: bool,
    },
    #[command(about = "Import a desktop configuration JSON file")]
    Import { path: PathBuf },
    #[command(about = "Validate a desktop configuration JSON file")]
    Validate { path: PathBuf },
}

#[derive(Subcommand)]
enum Setup {
    #[command(about = "Add the app launcher, the icon and, if missing, the font")]
    Desktop {
        #[arg(long, help = "Also start MX4 Linux hidden at login")]
        autostart: bool,
        #[arg(
            long,
            conflicts_with = "autostart",
            help = "Only remove the start at login"
        )]
        remove_autostart: bool,
    },
    #[command(about = "Allow the active desktop user to open the mouse (uses sudo)")]
    MouseAccess {
        #[arg(long, help = "Print the steps without running them")]
        dry_run: bool,
    },
    #[command(about = "Allow the active desktop user to use /dev/uinput (uses sudo)")]
    KeyboardAccess {
        #[arg(long, help = "Print the steps without running them")]
        dry_run: bool,
    },
    #[command(about = "Build the wtype keyboard helper, if your distribution has no package")]
    Wtype,
}

#[derive(Clone, Copy, ValueEnum)]
enum ProfileAction {
    List,
    Save,
    Apply,
}

fn window_options(command: Option<Command>) -> Result<Options, Command> {
    match command {
        None => Ok(Options::default()),
        Some(Command::Gui { demo, background }) => Ok(Options {
            demo,
            background,
            ..Options::default()
        }),
        Some(Command::Ring { preview }) => Ok(Options {
            ring: true,
            preview,
            ..Options::default()
        }),
        Some(command) => Err(command),
    }
}

pub fn main() -> ExitCode {
    let command = match window_options(Cli::parse().command) {
        Ok(options) => return application::run(options).into(),
        Err(command) => command,
    };
    match run(command) {
        Ok(output) => match io::stdout().write_all(output.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(error) => {
            let _ = writeln!(io::stderr(), "mx4-linux: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<String> {
    let engine = || {
        let directory = reporting::reporting_dir();
        let lock = process_lock(&directory, ONE_SHOT_LOCK);
        let hardware = Hardware::system().with_software_id(ONE_SHOT_SOFTWARE_ID);
        (lock, Engine::new(hardware, directory, io::sink()))
    };
    match command {
        Command::Gui { .. } | Command::Ring { .. } => bail!("This command opens a window."),
        Command::Actions { command } => pretty(&actions(&DesktopConfigStore::default(), &command)?),
        Command::Profile {
            action,
            name,
            device,
        } => pretty(&profile(action, name.as_deref(), device.as_deref())?),
        Command::Setup { command } => match command {
            Setup::Desktop {
                autostart,
                remove_autostart,
            } => setup_cli::desktop(autostart, remove_autostart),
            Setup::MouseAccess { dry_run } => setup_cli::mouse_access(dry_run),
            Setup::KeyboardAccess { dry_run } => setup_cli::keyboard_access(dry_run),
            Setup::Wtype => setup_cli::wtype(),
        },
        Command::Device { one_shot } => {
            let (lock, software_id) = if one_shot {
                (ONE_SHOT_LOCK, ONE_SHOT_SOFTWARE_ID)
            } else {
                ("device.lock", SOFTWARE_ID)
            };
            // Before `serve` blocks SIGTERM, so that a waiting process can still be ended.
            let _lock = process_lock(&reporting::reporting_dir(), lock);
            engine::serve(software_id)?;
            Ok(String::new())
        }
        Command::Doctor { json } => {
            let result = doctor(Path::new("/"));
            if json {
                pretty(&result)
            } else {
                Ok(describe_access(&result))
            }
        }
        Command::Devices { json } => {
            let (_lock, mut engine) = engine();
            let result = request(&mut engine, json!({"op": "scan"}))?;
            if json {
                pretty(&result)
            } else {
                Ok(describe_devices(&result))
            }
        }
        Command::Set {
            device,
            setting,
            value,
            key,
        } => {
            let value = serde_json::from_str(&value)
                .map_err(|_| anyhow!("Use an integer choice ID or a JSON boolean (true/false)."))?;
            let remembered = RememberedSettingsStore::default();
            let (_lock, mut engine) = engine();
            pretty(&set(
                &mut engine,
                &remembered,
                &device,
                &setting,
                value,
                key,
            )?)
        }
    }
}

fn actions(store: &DesktopConfigStore, command: &Actions) -> Result<Json> {
    match command {
        Actions::List => desktop_cli::list_actions(store),
        Actions::Show { id } => desktop_cli::show_action(store, id.as_deref()),
        Actions::Run { id, dry_run } => {
            let executor = Executor::new(applications::launch);
            desktop_cli::run_action(store, &executor, id, *dry_run)
        }
        Actions::Import { path } => desktop_cli::check_actions(store, path, true),
        Actions::Validate { path } => desktop_cli::check_actions(store, path, false),
    }
}

fn profile(action: ProfileAction, name: Option<&str>, device: Option<&str>) -> Result<Json> {
    let store = ProfileStore::default();
    let backend = Backend::new(
        Arc::new(DeviceProcess::one_shot()),
        RememberedSettingsStore::default(),
        reporting::reporting_dir(),
    );
    match action {
        ProfileAction::List => desktop_cli::list_profiles(&store),
        ProfileAction::Save => desktop_cli::save_profile(&store, &backend, name, device),
        ProfileAction::Apply => desktop_cli::apply_profile(&store, &backend, name, device),
    }
}

// Processes with the same software ID would take each other's replies from the mouse.
fn process_lock(directory: &Path, name: &str) -> Option<FileLock> {
    storage::private_dir(directory).ok()?;
    storage::file_lock(&directory.join(name), true).ok()
}

fn pretty(result: &Json) -> Result<String> {
    Ok(serde_json::to_string_pretty(result)? + "\n")
}

fn request(engine: &mut Engine, request: Json) -> Result<Json> {
    let mut reply = engine.handle(&request);
    ensure!(
        reply["ok"] == true,
        "{}",
        reply["error"].as_str().unwrap_or("Device request failed.")
    );
    if let Some(reply) = reply.as_object_mut() {
        reply.shift_remove("id");
    }
    Ok(reply)
}

fn set(
    engine: &mut Engine,
    remembered: &RememberedSettingsStore,
    device: &str,
    setting: &str,
    value: Json,
    key: Option<i64>,
) -> Result<Json> {
    let scan = request(engine, json!({"op": "scan"}))?;
    let mouse = scan["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|mouse| mouse["online"] == true && mouse["id"] == device)
        .context(
            "Select one online MX Master 4 using --device ID from `mx4-linux devices --json`.",
        )?;
    let mut write = json!({"op": "write", "device_id": device, "setting": setting, "value": value});
    if let Some(key) = key {
        write["key"] = key.into();
    }
    let identity = mouse["stable_id"].as_str();
    if let Some(identity) = identity {
        write["expected_stable_id"] = identity.into();
    }
    let mut reply = request(engine, write)?;
    if let Some(identity) = identity
        && setting != "haptic-play"
    {
        let key = key.and_then(|key| u16::try_from(key).ok());
        let confirmed = serde_json::from_value::<WriteReply>(reply.clone())?.confirmed(setting);
        if let Err(error) = remembered.update_confirmed(identity, confirmed, key) {
            reply["remember_error"] = error.to_string().into();
        }
    }
    Ok(reply)
}

fn describe_devices(scan: &Json) -> String {
    let list = |value: &Json| value.as_array().cloned().unwrap_or_default();
    let mut text = String::new();
    let (devices, diagnostics) = (list(&scan["devices"]), list(&scan["diagnostics"]));
    for device in &devices {
        let state = if device["online"] == true {
            "online"
        } else {
            "offline"
        };
        let _ = writeln!(
            text,
            "{} [{}] · {state}",
            plain(&device["name"]),
            plain(&device["id"])
        );
        for setting in list(&device["settings"]) {
            let _ = writeln!(
                text,
                "  {}: {}",
                plain(&setting["name"]),
                plain(&setting["value"])
            );
        }
    }
    for diagnostic in &diagnostics {
        let _ = writeln!(
            text,
            "{}: {}",
            plain(&diagnostic["path"]),
            plain(&diagnostic["message"])
        );
    }
    if devices.is_empty() && diagnostics.is_empty() {
        text += "No accessible MX Master 4 found. Run mx4-linux doctor.\n";
    }
    text
}

fn plain(value: &Json) -> String {
    match value {
        Json::Null => "None".to_owned(),
        Json::Bool(true) => "True".to_owned(),
        Json::Bool(false) => "False".to_owned(),
        Json::String(text) => text.clone(),
        Json::Object(map) => {
            let items: Vec<_> = map
                .iter()
                .map(|(key, value)| format!("'{key}': {}", plain(value)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        value => value.to_string(),
    }
}

fn doctor(root: &Path) -> Json {
    let mut names: Vec<_> = fs::read_dir(root.join("sys/class/hidraw"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| name.as_bytes().starts_with(b"hidraw"))
        .collect();
    names.sort();
    let nodes: Vec<_> = names
        .iter()
        .filter_map(|name| {
            let uevent = root
                .join("sys/class/hidraw")
                .join(name)
                .join("device/uevent");
            let uevent = String::from_utf8_lossy(&fs::read(uevent).ok()?).into_owned();
            let field = |key: &str| {
                uevent
                    .lines()
                    .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            };
            field("HID_ID")?.contains(":0000046D:").then(|| {
                json!({
                    "path": Path::new("/dev").join(name),
                    "name": field("HID_NAME"),
                    "accessible": is_accessible(&root.join("dev").join(name)),
                })
            })
        })
        .collect();
    let rule = UDEV_RULES.iter().find(|rule| root.join(rule).exists());
    let variable = |name| env::var(name).unwrap_or_else(|_| "unknown".to_owned());
    json!({
        "session": variable("XDG_SESSION_TYPE"),
        "desktop": variable("XDG_CURRENT_DESKTOP"),
        "logitech_nodes": nodes,
        "udev_rule": rule.map(|rule| format!("/{rule}")),
        "solaar_running": is_solaar_running(&root.join("proc")),
        "permission_help": format!("Run {MOUSE_ACCESS_COMMAND}, then refresh the app."),
    })
}

pub(crate) fn is_accessible(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

fn is_solaar_running(proc: &Path) -> bool {
    fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            name.as_bytes().first().is_some_and(u8::is_ascii_digit)
        })
        .filter_map(|entry| fs::read(entry.path().join("cmdline")).ok())
        .any(|cmdline| {
            let mut arguments = cmdline.split(|byte| *byte == 0).take(2);
            arguments.any(|argument| {
                Path::new(OsStr::from_bytes(argument)).file_name() == Some(OsStr::new("solaar"))
            })
        })
}

fn describe_access(result: &Json) -> String {
    let nodes = result["logitech_nodes"].as_array();
    let nodes = nodes.map(Vec::as_slice).unwrap_or_default();
    let mut text = format!(
        "Desktop: {} ({})\n",
        plain(&result["desktop"]),
        plain(&result["session"])
    );
    for node in nodes {
        let access = if node["accessible"] == true {
            "accessible"
        } else {
            "permission denied"
        };
        let _ = writeln!(
            text,
            "{} · {} · {access}",
            plain(&node["path"]),
            plain(&node["name"])
        );
    }
    if nodes.is_empty() {
        text += "No Logitech hidraw devices found.\n";
    }
    let rule = result["udev_rule"].as_str();
    let _ = writeln!(
        text,
        "Persistent access rule: {}",
        rule.unwrap_or("not installed; manual access is lost after reboot or replug")
    );
    if rule.is_none() || nodes.iter().any(|node| node["accessible"] != true) {
        let _ = writeln!(text, "{}", plain(&result["permission_help"]));
    }
    if result["solaar_running"] == true {
        text += "Warning: Solaar is running and may change button reporting. Quit it fully, \
                 including its tray icon, and disable its login autostart.\n";
    }
    text
}

#[cfg(test)]
#[path = "../../device/tests/support/mod.rs"]
pub(crate) mod support;

#[cfg(test)]
mod tests {
    use super::*;
    use mx4_device::hidraw::Connection::Bolt;
    use std::{sync::mpsc, thread, time::Duration};
    use support::{BOLT_ID, IDENTITY, Sim};

    fn file(path: &Path, content: &[u8]) -> Result<()> {
        fs::create_dir_all(path.parent().context("parent")?)?;
        Ok(fs::write(path, content)?)
    }

    #[test]
    fn arguments_are_parsed_or_refused() {
        let parse = |line: &str| Cli::try_parse_from(line.split(' '));
        assert!(matches!(
            parse("mx4-linux set [1] reprogrammable-keys 86 --key 83").map(|cli| cli.command),
            Ok(Some(Command::Set { key: Some(83), .. }))
        ));
        assert!(parse("mx4-linux set id dpi -5 --key -1").is_ok());
        assert!(parse("mx4-linux devices --json").is_ok());
        assert!(parse("mx4-linux doctor").is_ok());
        assert!(parse("mx4-linux device").is_ok());
        for wrong in [
            "mx4-linux set id dpi",
            "mx4-linux set a b 1 --key x",
            "mx4-linux x",
            "mx4-linux actions",
            "mx4-linux actions run",
            "mx4-linux profile",
            "mx4-linux profile rename",
            "mx4-linux setup",
            "mx4-linux setup desktop --autostart --remove-autostart",
            "mx4-linux setup mouse-access now",
        ] {
            assert_eq!(parse(wrong).err().map(|error| error.exit_code()), Some(2));
        }
        let version = parse("mx4-linux --version")
            .err()
            .map(|text| text.to_string());
        assert_eq!(
            version,
            Some(format!("mx4-linux {}\n", env!("CARGO_PKG_VERSION")))
        );
    }

    #[test]
    fn only_window_and_ring_open_a_window() {
        let options = |line: &str| {
            let command = Cli::try_parse_from(line.split(' ')).expect(line).command;
            window_options(command).ok()
        };
        let default = Options::default();
        for (line, expected) in [
            ("mx4-linux", default),
            ("mx4-linux gui", default),
            (
                "mx4-linux gui --background",
                Options {
                    background: true,
                    ..default
                },
            ),
            (
                "mx4-linux gui --demo",
                Options {
                    demo: true,
                    ..default
                },
            ),
            (
                "mx4-linux ring",
                Options {
                    ring: true,
                    ..default
                },
            ),
            (
                "mx4-linux ring --preview",
                Options {
                    ring: true,
                    preview: true,
                    ..default
                },
            ),
        ] {
            assert_eq!(options(line), Some(expected), "{line}");
        }
        for line in [
            "mx4-linux actions list",
            "mx4-linux actions show",
            "mx4-linux actions show copy",
            "mx4-linux actions run copy --dry-run",
            "mx4-linux actions import file.json",
            "mx4-linux actions validate file.json",
            "mx4-linux profile list",
            "mx4-linux profile save Work --device id",
            "mx4-linux profile --device id apply Work",
            "mx4-linux setup desktop",
            "mx4-linux setup mouse-access --dry-run",
            "mx4-linux setup keyboard-access",
            "mx4-linux setup wtype",
        ] {
            assert_eq!(options(line), None, "{line}");
        }
    }

    #[test]
    fn a_value_that_is_no_json_never_reaches_the_mouse() {
        let command = Command::Set {
            device: "id".into(),
            setting: "haptic-level".into(),
            value: "fifty".into(),
            key: None,
        };
        let error = run(command).err().map(|error| error.to_string());
        assert!(error.is_some_and(|error| error.contains("JSON boolean")));
    }

    #[test]
    fn only_processes_of_the_same_kind_wait_for_each_other() -> Result<()> {
        for (name, other) in [
            ("one-shot.lock", "device.lock"),
            ("device.lock", "one-shot.lock"),
        ] {
            let directory = tempfile::tempdir()?;
            let first = process_lock(directory.path(), name).context("first lock")?;
            let (sender, receiver) = mpsc::channel();
            thread::scope(|scope| {
                let second = || sender.send(process_lock(directory.path(), name).is_some());
                let second = scope.spawn(second);
                let early = receiver.recv_timeout(Duration::from_millis(200));
                let path = directory.path().join(other);
                let free = storage::file_lock(&path, false).is_ok();
                drop(first);
                assert!(early.is_err(), "both hold {name}");
                assert!(free, "{name} also blocks {other}");
                assert!(second.join().is_ok_and(|sent| sent.is_ok()));
            });
            assert!(receiver.recv()?);
        }
        assert!(process_lock(Path::new("/dev/null/state"), "device.lock").is_none());
        Ok(())
    }

    #[test]
    fn devices_are_listed_as_before() -> Result<()> {
        let sim = Sim::new(Bolt);
        let journals = tempfile::tempdir()?;
        let mut engine = Engine::new(sim.hardware(), journals.path(), io::sink());
        let scan = request(&mut engine, json!({"op": "scan"}))?;
        assert_eq!(
            describe_devices(&scan),
            "MX Master 4 [[\"/dev/hidraw7\",2]] · online\n  dpi: 1000\n  smart-shift: 18\n  \
             scroll-ratchet: 2\n  scroll-ratchet-torque: 100\n  hires-smooth-invert: False\n  \
             hires-smooth-resolution: True\n  thumb-scroll-invert: False\n  reprogrammable-keys: \
             {'82': 82, '83': 83, '86': 86, '195': 195, '196': 196, '416': 416}\n  haptic-level: 60\n  \
             haptic-play: None\n  force-sensing: 4515\n"
        );
        assert!(
            pretty(&scan)?
                .starts_with("{\n  \"ok\": true,\n  \"devices\": [\n    {\n      \"id\": ")
        );
        sim.lock().open_error = Some(libc::EACCES);
        let scan = request(&mut engine, json!({"op": "scan"}))?;
        assert_eq!(
            describe_devices(&scan),
            "/dev/hidraw7: [Errno 13] Read/write access to HID device is required: '/dev/hidraw7'\n"
        );
        assert_eq!(
            describe_devices(&json!({"devices": [], "diagnostics": []})),
            "No accessible MX Master 4 found. Run mx4-linux doctor.\n"
        );
        Ok(())
    }

    #[test]
    fn a_confirmed_change_is_remembered_and_a_damaged_store_is_only_mentioned() -> Result<()> {
        let sim = Sim::new(Bolt);
        let directory = tempfile::tempdir()?;
        let mut engine = Engine::new(
            sim.hardware(),
            directory.path().join("reporting"),
            io::sink(),
        );
        let store = RememberedSettingsStore::new(directory.path().join("remembered.json"));
        let scan = request(&mut engine, json!({"op": "scan"}))?;
        store.set_enabled(&serde_json::from_value(scan["devices"][0].clone())?, true)?;

        let reply = set(&mut engine, &store, BOLT_ID, "smart-shift", json!(25), None)?;
        assert_eq!(
            reply,
            json!({"ok": true, "value": 25, "values": {"scroll-ratchet": 2}})
        );
        set(
            &mut engine,
            &store,
            BOLT_ID,
            "reprogrammable-keys",
            json!(86),
            Some(83),
        )?;
        set(&mut engine, &store, BOLT_ID, "haptic-play", json!(1), None)?;
        let settings = store.get(Some(IDENTITY))?.context("remembered")?.settings;
        assert_eq!(settings["smart-shift"], 25);
        assert_eq!(settings["reprogrammable-keys"]["83"], 86);

        fs::write(&store.path, "{}")?;
        let reply = set(&mut engine, &store, BOLT_ID, "dpi", json!(1600), None)?;
        assert_eq!(reply["value"], 1600);
        let note = reply["remember_error"].as_str().context("note")?;
        assert!(note.contains(&store.path.display().to_string()), "{note}");

        for (device, value, message) in [
            ("other", json!(800), "Select one online MX Master 4"),
            (BOLT_ID, json!(801), "supported choices"),
        ] {
            let error = set(&mut engine, &store, device, "dpi", value, None).expect_err("refused");
            assert!(error.to_string().contains(message), "{error}");
        }
        assert_eq!(sim.lock().mouse.dpi, 1600);
        Ok(())
    }

    #[test]
    fn doctor_reports_missing_access_and_a_running_solaar() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path();
        let uevent = |id: &str| format!("DRIVER=x\nHID_ID={id}\nHID_NAME=Logitech USB Receiver\n");
        file(
            &root.join("sys/class/hidraw/hidraw7/device/uevent"),
            uevent("0003:0000046D:0000C548").as_bytes(),
        )?;
        file(
            &root.join("sys/class/hidraw/hidraw1/device/uevent"),
            uevent("0003:00001234:0000C548").as_bytes(),
        )?;
        file(
            &root.join("proc/10/cmdline"),
            b"python3\0-m\0editor\0solaar\0",
        )?;
        assert!(!is_solaar_running(&root.join("proc")));
        file(
            &root.join("proc/11/cmdline"),
            b"python3\0/usr/bin/solaar\0--window=hide\0",
        )?;
        let text = describe_access(&doctor(root));
        assert!(text.contains("\n/dev/hidraw7 · Logitech USB Receiver · permission denied\n"));
        assert!(!text.contains("hidraw1"), "{text}");
        assert!(text.contains("Persistent access rule: not installed"));
        assert!(text.contains("Run mx4-linux setup mouse-access, then refresh the app."));
        assert!(text.contains("Solaar is running"));

        file(&root.join("dev/hidraw7"), b"")?;
        file(&root.join("usr/lib/udev/rules.d/70-mx4-linux.rules"), b"")?;
        fs::remove_file(root.join("proc/11/cmdline"))?;
        let result = doctor(root);
        assert_eq!(
            result["udev_rule"],
            "/usr/lib/udev/rules.d/70-mx4-linux.rules"
        );
        assert_eq!(result["solaar_running"], false);
        let text = describe_access(&result);
        assert!(
            text.contains("accessible") && !text.contains("then refresh"),
            "{text}"
        );
        Ok(())
    }
}

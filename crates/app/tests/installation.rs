use std::fs::{self, File, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tempfile::TempDir;

const PROGRAM: &str = env!("CARGO_BIN_EXE_mx4-linux");
const VERSION: &str = concat!("mx4-linux ", env!("CARGO_PKG_VERSION"), "\n");
const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const RELEASE: &str = "mx4-linux-9.9.9-x86_64-linux";
const RUNNING: &str = r#"#!/bin/sh
case "$*" in
    --version) echo "mx4-linux 9.9.9" ;;
    *) echo "$0 $*" >>"$LOG" ;;
esac
[ ! -e "$STATE/hang-up" ] || [ "$2" != mouse-access ] || kill -HUP "$PPID"
[ ! -e "$STATE/refuse-$2" ]
"#;
const FAKES: [(&str, &str); 7] = [
    ("udevadm", r#"echo "udevadm $*" >>"$LOG""#),
    ("modprobe", r#"echo "modprobe $*" >>"$LOG""#),
    ("sudo", r#"echo "sudo $*" >>"$LOG""#),
    (
        "systemctl",
        r#"case "$2" in
            is-enabled|is-active) [ -e "$STATE/$2" ] ;;
            daemon-reload|enable) echo "systemctl $*" >>"$LOG"; [ ! -e "$STATE/no-session" ] ;;
            *) echo "systemctl $*" >>"$LOG" ;;
        esac"#,
    ),
    ("busctl", r#"[ -e "$STATE/running" ]"#),
    ("fc-match", "exit 1"),
    (
        "curl",
        r#"case "$*" in
            *releases/latest) printf 'https://github.com/x/mx4-linux/releases/tag/v9.9.9' ;;
            *) exec /usr/bin/curl "$@" ;;
        esac"#,
    ),
];

// A program just written cannot start while the child of another test still holds its file open.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Computer {
    _turn: MutexGuard<'static, ()>,
    directory: TempDir,
    home: PathBuf,
    app: PathBuf,
    unit: PathBuf,
    link: PathBuf,
    launcher: PathBuf,
}

impl Computer {
    fn new() -> Self {
        // SAFETY: geteuid takes no arguments and cannot fail.
        let user = unsafe { libc::geteuid() };
        assert_ne!(user, 0, "root would change this system");
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let home = directory.path().join("home with spaces");
        let data = home.join(".local/share");
        let computer = Self {
            _turn: turn,
            app: data.join("mx4-linux/app"),
            unit: home.join(".config/systemd/user/mx4-linux.service"),
            link: home.join(".local/bin/mx4-linux"),
            launcher: data.join("applications/io.github.mx4linux.Control.desktop"),
            home,
            directory,
        };
        fs::create_dir(&computer.home).unwrap();
        fs::create_dir(computer.path("state")).unwrap();
        fs::write(computer.path("log"), "").unwrap();
        for (name, body) in FAKES {
            computer.fake(name, body);
        }
        computer
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn fake(&self, name: &str, body: &str) {
        let path = self.path("fakes").join(name);
        executable(&path, &format!("#!/bin/sh\n{body}\n"));
    }

    fn state(&self, name: &str) {
        fs::write(self.path("state").join(name), "").unwrap();
    }

    fn log(&self) -> String {
        let log = fs::read_to_string(self.path("log")).unwrap();
        log.replace(self.app.to_str().unwrap(), "APP")
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        let path = std::env::var("PATH").unwrap();
        command
            .env("PATH", format!("{}:{path}", self.path("fakes").display()))
            .env("HOME", &self.home)
            .env("LOG", self.path("log"))
            .env("STATE", self.path("state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env(
                "MX4_LINUX_REPO",
                format!("file://{}", self.path("server/mx4-linux.git").display()),
            )
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CACHE_HOME");
        command
    }

    fn downloads(&self) -> PathBuf {
        self.path("server/mx4-linux/releases/download/v9.9.9")
    }

    fn unpacked(&self, program: &str) -> PathBuf {
        let tree = self.path(RELEASE);
        executable(&tree.join("bin/mx4-linux"), program);
        fs::copy(
            Path::new(REPOSITORY).join("install.sh"),
            tree.join("install.sh"),
        )
        .unwrap();
        tree
    }

    fn publish(&self, program: &str) {
        self.unpacked(program);
        fs::create_dir_all(self.downloads()).unwrap();
        self.shell(&format!(
            "tar -czf '{0}/{RELEASE}.tar.gz' -C '{1}' {RELEASE} && cd '{0}' && sha256sum {RELEASE}.tar.gz >SHA256SUMS",
            self.downloads().display(),
            self.directory.path().display(),
        ));
    }

    fn shell(&self, script: &str) {
        let done = run(self.command("bash").args(["-euc", script]));
        assert_eq!(done.0, Some(0), "{}", done.1);
    }

    fn piped_installer(&self, arguments: &[&str]) -> Command {
        let mut command = self.command("bash");
        command
            .args(["-s", "--", "--no-access-rule"])
            .args(arguments)
            .stdin(File::open(Path::new(REPOSITORY).join("install.sh")).unwrap());
        command
    }

    fn install(&self, arguments: &[&str]) {
        succeeds(&mut self.piped_installer(arguments));
        self.nothing_left();
    }

    fn refused(&self, arguments: &[&str]) -> String {
        let (code, output) = run(&mut self.piped_installer(arguments));
        assert_eq!(code, Some(1), "{output}");
        self.nothing_left();
        output
    }

    fn nothing_left(&self) {
        let parent = self.app.parent().unwrap();
        for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
            assert_eq!(entry.file_name(), "app");
        }
    }

    fn started(&self) -> String {
        succeeds(self.command(&self.link).arg("--version"))
    }

    fn version_0_2(&self) {
        let source = self.path("old-source");
        let script = r#"
            mkdir -p "$1/src/mx4_linux"
            cd "$1"
            printf '.venv/\n' >.gitignore
            touch src/mx4_linux/__init__.py
            git init -q -b main
            for message in one two; do
                git add .
                git -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m "$message"
            done
            git tag v0.2.1
            git -c advice.detachedHead=false clone -q --depth 1 --branch v0.2.1 "file://$1" "$2"
        "#;
        let mut command = self.command("bash");
        succeeds(
            command
                .args(["-euc", script, "bash"])
                .args([&source, &self.app]),
        );
        let program = self.app.join(".venv/bin/mx4-linux");
        executable(&program, "#!/bin/sh\necho old\n");
        executable(&self.app.join(".venv/bin/wtype"), "#!/bin/sh\necho old\n");
        file(&self.link, "");
        fs::remove_file(&self.link).unwrap();
        symlink(&program, &self.link).unwrap();
        let start = format!("[Service]\nExecStart=\"{}\" gui\n", program.display());
        file(&self.unit, &start);
        file(&self.home.join(".config/mx4-linux/desktop.json"), "mine");
    }

    fn installed_program(&self, directory: &Path) -> Command {
        let program = directory.join("bin/mx4-linux");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::hard_link(PROGRAM, &program).unwrap();
        let mut command = self.command(program);
        command.arg("setup");
        command
    }
}

fn file(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn executable(path: &Path, content: &str) {
    file(path, content);
    fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
}

fn text(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path.as_ref()).unwrap()
}

fn run(command: &mut Command) -> (Option<i32>, String) {
    let output = command.stderr(Stdio::piped()).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.code(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[track_caller]
fn succeeds(command: &mut Command) -> String {
    let (code, output) = run(command);
    assert_eq!(code, Some(0), "{output}");
    output
}

#[test]
fn an_unpacked_release_replaces_0_2_and_keeps_the_files_of_the_user() {
    let computer = Computer::new();
    computer.version_0_2();
    computer.state("is-enabled");
    let release = computer.unpacked("");
    fs::remove_file(release.join("bin/mx4-linux")).unwrap();
    fs::hard_link(PROGRAM, release.join("bin/mx4-linux")).unwrap();
    let mut installer = computer.command(release.join("install.sh"));
    installer.arg("--no-access-rule");
    succeeds(&mut installer);

    let Computer { app, home, .. } = &computer;
    assert!(!app.join(".venv").exists() && !app.join("src").exists());
    assert!(release.join("bin/mx4-linux").exists());
    assert_eq!(computer.started(), VERSION);
    assert_eq!(
        fs::read_link(&computer.link).unwrap(),
        app.join("bin/mx4-linux")
    );
    assert_eq!(
        succeeds(&mut computer.command(app.join("bin/wtype"))),
        "old\n"
    );
    assert_eq!(text(home.join(".config/mx4-linux/desktop.json")), "mine");
    let start = format!(
        "ExecStart=\"{}/bin/mx4-linux\" gui --background\n",
        app.display()
    );
    assert!(text(&computer.unit).contains(&start));
    assert_eq!(
        computer.log(),
        "systemctl --user stop mx4-linux.service\n\
         systemctl --user daemon-reload\n\
         systemctl --user start mx4-linux.service\n"
    );
    computer.nothing_left();
    succeeds(&mut installer);
    assert_eq!(
        succeeds(&mut computer.command(app.join("bin/wtype"))),
        "old\n"
    );
}

#[test]
fn a_download_is_installed_and_updated() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    computer.install(&[]);
    assert_eq!(computer.started(), "mx4-linux 9.9.9\n");
    assert_eq!(computer.log(), "APP/bin/mx4-linux setup desktop\n");

    let linked = computer.path("linked home");
    symlink(&computer.home, &linked).unwrap();
    let mut installer = computer.command(linked.join(".local/share/mx4-linux/app/install.sh"));
    let output = succeeds(installer.env("HOME", &linked).arg("--no-access-rule"));
    assert!(output.contains("Downloading MX4 Linux v9.9.9"), "{output}");
}

#[test]
fn an_installation_of_the_shell_version_is_updated() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    let app = &computer.app;
    executable(&app.join("bin/mx4-linux"), "#!/bin/sh\necho old\n");
    executable(&app.join("bin/wtype"), "#!/bin/sh\necho old\n");
    file(&app.join("scripts/old"), "");
    file(&app.join("data/mx4-linux.service"), "");
    file(&app.join("install.sh"), "");
    computer.install(&["--autostart"]);
    assert_eq!(computer.started(), "mx4-linux 9.9.9\n");
    assert!(!app.join("scripts").exists() && app.join("bin/wtype").exists());
    assert_eq!(
        computer.log(),
        "APP/bin/mx4-linux setup desktop --autostart\n"
    );
}

#[test]
fn the_installed_installer_updates_its_own_folder() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    let custom = computer.home.join("custom");
    computer.install(&["--dir", custom.to_str().unwrap()]);
    computer.publish(&RUNNING.replace("9.9.9", "9.9.10"));
    succeeds(
        computer
            .command(custom.join("install.sh"))
            .arg("--no-access-rule"),
    );
    assert_eq!(computer.started(), "mx4-linux 9.9.10\n");
    assert_eq!(
        fs::read_link(&computer.link).unwrap(),
        custom.join("bin/mx4-linux")
    );
    assert!(!computer.app.exists());
}

#[test]
fn a_checkout_and_a_branch_are_built_with_xtask() {
    let computer = Computer::new();
    computer.unpacked(RUNNING);
    computer.fake("cc", "");
    computer.fake("pkg-config", "");
    computer.fake(
        "cargo",
        &format!(
            r#"[ "$1 $2" = "xtask package" ] && [ -d crates/xtask ] || exit 1
            echo "built in $PWD" >>"$LOG"
            cp -a "$STATE/../{RELEASE}" "$3""#
        ),
    );
    let checkout = computer.path("server/mx4-linux.git");
    file(&checkout.join("crates/xtask/Cargo.toml"), "");
    fs::copy(
        Path::new(REPOSITORY).join("install.sh"),
        checkout.join("install.sh"),
    )
    .unwrap();
    let mut installer = computer.command(checkout.join("install.sh"));
    succeeds(installer.arg("--no-access-rule"));
    assert_eq!(
        computer.log(),
        format!(
            "built in {}\nAPP/bin/mx4-linux setup desktop\n",
            checkout.display()
        )
    );
    assert_eq!(computer.started(), "mx4-linux 9.9.9\n");

    computer.shell(&format!(
        "cd '{}'; git init -q -b main; git add .; \
         git -c user.name=t -c user.email=t@example.org commit -q -m one",
        checkout.display()
    ));
    fs::write(computer.path("log"), "").unwrap();
    computer.install(&["--ref", "main"]);
    let log = computer.log();
    assert!(
        log.contains("/source\nAPP/bin/mx4-linux setup desktop\n"),
        "{log}"
    );
}

#[test]
fn a_service_that_is_off_stays_off() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    computer.version_0_2();
    computer.install(&[]);
    assert!(!computer.log().contains("user start"));
}

#[test]
fn a_running_window_is_not_replaced() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    computer.version_0_2();
    computer.state("is-enabled");
    computer.state("running");
    assert!(computer.refused(&[]).contains("Quit MX4 Linux"));
    assert_eq!(computer.started(), "old\n");
    let log = computer.log();
    assert_eq!(
        log.lines().last(),
        Some("systemctl --user start mx4-linux.service")
    );

    computer.shell(
        r#"mkdir "$STATE/../no-busctl"; cd "$STATE/../no-busctl"
        ln -s /usr/bin/* .
        cp --remove-destination ../fakes/* .
        mv -f busctl pgrep"#,
    );
    let without_busctl = |code| {
        let mut installer = computer.piped_installer(&[]);
        let (ended, output) = run(installer.env("PATH", computer.path("no-busctl")));
        assert_eq!(ended, Some(code), "{output}");
        computer.nothing_left();
        output
    };
    assert!(without_busctl(1).contains("Quit MX4 Linux"));
    assert_eq!(computer.started(), "old\n");
    fs::remove_file(computer.path("state/running")).unwrap();
    without_busctl(0);
    assert_eq!(computer.started(), "mx4-linux 9.9.9\n");
}

#[test]
fn work_and_folders_of_the_user_are_kept() {
    let commit = "git -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m mine";
    for change in ["touch new", commit] {
        let computer = Computer::new();
        computer.publish(RUNNING);
        computer.version_0_2();
        computer.shell(&format!("cd '{}'; {change}", computer.app.display()));
        assert!(computer.refused(&[]).contains("local changes or commits"));
        assert_eq!(computer.started(), "old\n");
        assert_eq!(computer.log(), "");
    }

    let computer = Computer::new();
    computer.publish(RUNNING);
    let other = computer.home.join("data");
    file(&other.join("file"), "");
    computer.refused(&["--dir", other.to_str().unwrap()]);
    assert!(other.join("file").exists());

    file(&computer.link, "mine");
    let other = computer.home.join("else where a%b$c");
    computer.install(&["--ref", "v9.9.9", "--dir", other.to_str().unwrap()]);
    assert_eq!(text(&computer.link), "mine");
    assert!(other.join("bin/mx4-linux").exists());
}

#[test]
fn a_bad_download_changes_nothing() {
    let computer = Computer::new();
    computer.publish(RUNNING);
    computer.version_0_2();
    let output = computer.refused(&["--ref", "v1.2.3"]);
    assert!(output.contains("Release v1.2.3 has no"), "{output}");

    let sums = computer.downloads().join("SHA256SUMS");
    let right = text(&sums);
    fs::write(&sums, format!("{:064}  other.tar.gz\n", 0)).unwrap();
    assert!(computer.refused(&[]).contains("checksum"));
    fs::write(&sums, right).unwrap();
    let archive = computer.downloads().join(format!("{RELEASE}.tar.gz"));
    let mut damaged = fs::read(&archive).unwrap();
    damaged.push(b'x');
    fs::write(&archive, damaged).unwrap();
    assert!(computer.refused(&[]).contains("checksum"));

    let broken = "echo 'error while loading shared libraries: libadwaita-1.so.0' >&2; exit 127";
    computer.publish(&format!("#!/bin/sh\n{broken}\n"));
    assert!(computer.refused(&[]).contains("libadwaita-1.so.0"));
    assert_eq!(computer.started(), "old\n");
    assert_eq!(computer.log(), "");
}

#[test]
fn mouse_access_comes_before_the_new_version_and_may_fail() {
    let computer = Computer::new();
    let release = computer.unpacked(RUNNING);
    computer.version_0_2();
    computer.state("is-enabled");
    computer.state("hang-up");
    let mut installer = computer.command(release.join("install.sh"));
    let (code, output) = run(&mut installer);
    assert_eq!(code, None, "{output}");
    assert_eq!(computer.started(), "old\n");
    assert!(text(&computer.unit).contains(".venv/bin/mx4-linux"));
    let log = computer.log();
    assert!(log.ends_with("systemctl --user start mx4-linux.service\n"));
    computer.nothing_left();

    fs::remove_file(computer.path("state/hang-up")).unwrap();
    fs::write(computer.path("log"), "").unwrap();
    computer.state("refuse-mouse-access");
    computer.state("refuse-desktop");
    let (code, output) = run(&mut installer);
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("Mouse access is not set up. Run "));
    assert_eq!(computer.started(), "mx4-linux 9.9.9\n");
    let log = computer.log();
    let lines: Vec<_> = log.lines().collect();
    assert!(lines[1].ends_with("/tree/bin/mx4-linux setup mouse-access"));
    assert_eq!(lines[2], "APP/bin/mx4-linux setup desktop");
}

#[test]
fn wrong_options_are_refused() {
    let computer = Computer::new();
    let (code, output) = run(&mut computer.piped_installer(&["--bogus"]));
    assert_eq!(code, Some(2), "{output}");
}

#[test]
fn the_launcher_and_the_service_start_the_installed_program() {
    let computer = Computer::new();
    let odd = computer.home.join("a%b$c");
    let mut desktop = computer.installed_program(&odd);
    let output = succeeds(desktop.args(["desktop", "--autostart"]));
    let home = computer.home.display();
    assert_eq!(
        output,
        format!(
            "Launcher added for {home}/a%b$c/bin/mx4-linux\nLogin autostart enabled: {}\n",
            computer.unit.display()
        )
    );
    let launcher = text(&computer.launcher);
    let exec = format!("\nExec=\"{home}/a%%b\\\\$c/bin/mx4-linux\"\n");
    assert!(launcher.contains(&exec), "{launcher}");
    let unit = text(&computer.unit);
    let start = format!("\nExecStart=\"{home}/a%%b$c/bin/mx4-linux\" gui --background\n");
    assert!(unit.contains(&start), "{unit}");
    assert_eq!(unit.matches("\nExecStart=").count(), 1);
    assert!(unit.contains("\nKillMode=process\n"));
    let data = computer.home.join(".local/share");
    let icon = data.join("icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg");
    assert!(icon.exists());
    let fonts = data.join("fonts/mx4-linux-jetbrains-mono");
    assert_eq!(fs::read_dir(&fonts).unwrap().count(), 3);
    let mode = fs::metadata(&computer.unit).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644);

    fs::remove_dir_all(&fonts).unwrap();
    computer.fake(
        "fc-match",
        r#"case "$3" in *=80:*) weight=80 ;; *) weight=200 ;; esac; printf "JetBrains Mono|$weight|0""#,
    );
    let program = odd.join("bin/mx4-linux");
    succeeds(computer.command(&program).args(["setup", "desktop"]));
    assert!(!fonts.exists());

    let mut remove = computer.command(&program);
    succeeds(remove.args(["setup", "desktop", "--remove-autostart"]));
    succeeds(&mut remove);
    assert!(!computer.unit.exists() && computer.launcher.exists());
    assert_eq!(
        computer.log(),
        "systemctl --user daemon-reload\n\
         systemctl --user enable --now mx4-linux.service\n\
         systemctl --user daemon-reload\n\
         systemctl --user disable --now mx4-linux.service\n\
         systemctl --user daemon-reload\n"
    );
}

#[test]
fn the_launcher_is_added_without_a_user_session() {
    let computer = Computer::new();
    computer.state("no-session");
    let mut desktop = computer.installed_program(&computer.app);
    let (code, output) = run(desktop.args(["desktop", "--autostart"]));
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains(
            "The launcher was added, but the login service could not be enabled: systemctl failed"
        ),
        "{output}"
    );
    assert!(computer.launcher.exists());
    let update = &mut computer.command(computer.app.join("bin/mx4-linux"));
    succeeds(update.args(["setup", "desktop"]));
}

#[test]
fn links_to_the_launcher_and_the_service_are_kept() {
    let computer = Computer::new();
    let dotfiles = computer.home.join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    for path in [&computer.unit, &computer.launcher] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(dotfiles.join(path.file_name().unwrap()), path).unwrap();
    }
    let mut desktop = computer.installed_program(&computer.app);
    succeeds(desktop.args(["desktop", "--autostart"]));
    for path in [&computer.unit, &computer.launcher] {
        assert!(path.is_symlink());
        let target = dotfiles.join(path.file_name().unwrap());
        assert!(text(target).contains("/bin/mx4-linux\""));
    }
}

#[test]
fn the_access_command_starts_this_program() {
    let computer = Computer::new();
    computer.installed_program(&computer.app);
    let program = computer.app.join("bin/mx4-linux");
    let shows = |command: &str| {
        let output = succeeds(computer.command(&program).args(["doctor", "--json"]));
        assert!(
            output.contains(&format!("Run {command} setup mouse-access,")),
            "{output}"
        );
    };
    let full = format!("'{}'", program.display());
    computer.fake("mx4-linux", "");
    shows(&full);
    let on_path = computer.path("fakes/mx4-linux");
    fs::remove_file(&on_path).unwrap();
    symlink(&program, &on_path).unwrap();
    shows("mx4-linux");
}

#[test]
fn a_program_that_cannot_be_started_later_is_not_set_up() {
    let computer = Computer::new();
    let mut desktop = computer.installed_program(&computer.home.join("quote\"d"));
    let (code, output) = run(desktop.args(["desktop", "--autostart"]));
    assert_eq!(code, Some(1));
    assert!(output.contains("Autostart needs"), "{output}");
    for step in ["desktop", "wtype"] {
        let (code, output) = run(computer.command(PROGRAM).args(["setup", step]));
        assert_eq!(code, Some(1));
        assert!(output.contains("not an installation"), "{output}");
    }
    assert!(!computer.unit.exists() && !computer.launcher.exists());
}

#[test]
fn access_is_only_printed_in_a_dry_run_and_else_given_through_sudo() {
    let computer = Computer::new();
    let setup = |arguments: &[&str]| {
        let mut command = computer.command(PROGRAM);
        succeeds(command.arg("setup").args(arguments))
    };
    let mouse = setup(&["mouse-access", "--dry-run"]);
    assert!(mouse.starts_with("write /etc/udev/rules.d/70-mx4-linux.rules:\n"));
    assert!(mouse.contains(include_str!("../../../data/70-mx4-linux.rules")));
    assert!(mouse.contains("\nudevadm control --reload-rules\n"));
    assert!(mouse.ends_with(" matching connected interfaces; nothing changed.\n"));
    assert_eq!(
        setup(&["keyboard-access", "--dry-run"]),
        format!(
            "modprobe uinput\nwrite /etc/udev/rules.d/71-mx4-input.rules:\n{}\
             udevadm control --reload-rules\n\
             udevadm trigger --action=change --settle /sys/class/misc/uinput\n\
             Dry run: nothing changed.\n",
            include_str!("../../../data/71-mx4-input.rules")
        )
    );
    assert_eq!(computer.log(), "");
    setup(&["keyboard-access"]);
    assert_eq!(
        computer.log(),
        format!("sudo -- {PROGRAM} setup keyboard-access\n")
    );
    if !Path::new("/etc/udev/rules.d/70-mx4-linux.rules").exists() {
        fs::write(computer.path("log"), "").unwrap();
        setup(&["mouse-access"]);
        assert_eq!(
            computer.log(),
            format!("sudo -- {PROGRAM} setup mouse-access\n")
        );
    }
}

#[test]
fn wtype_is_built_from_the_expected_source_only() {
    let computer = Computer::new();
    for name in ["ninja", "pkg-config", "cc", "wayland-scanner"] {
        computer.fake(name, "");
    }
    computer.fake(
        "curl",
        r#"for last; do :; done; echo source >"$last"; stat -c %a "${last%/*}" >>"$LOG""#,
    );
    computer.fake("tar", r#"for last; do :; done; source="$last/wtype-d71be3a7b3f93b534a2823fd68cabd7ac2a02359"; mkdir "$source"; echo MIT >"$source/LICENSE""#);
    computer.fake(
        "meson",
        r#"[ "$1" = compile ] || exit 0
        mkdir "$3"
        printf '#!/bin/sh\necho "Usage: wtype" >&2\nexit 1\n' >"$3/wtype"
        chmod +x "$3/wtype""#,
    );
    let mut wtype = computer.installed_program(&computer.app);
    wtype.arg("wtype");
    let (code, output) = run(&mut wtype);
    assert_eq!(code, Some(1));
    assert!(output.contains("checksum failed"), "{output}");
    assert_eq!(computer.log(), "700\n");
    assert!(!computer.app.join("bin/wtype").exists());

    let sum = "0e16ae99778082fa4c85a52b3a9222291b776c79dffb31085c275c2b5da11360";
    computer.fake("sha256sum", &format!("echo '{sum}  file'"));
    assert!(succeeds(&mut wtype).starts_with("Installed native Wayland keyboard helper: "));
    assert_eq!(text(computer.app.join("licenses/wtype.txt")), "MIT\n");
    let (code, output) = run(&mut computer.command(computer.app.join("bin/wtype")));
    assert_eq!((code, output.as_str()), (Some(1), "Usage: wtype\n"));
    computer.fake("curl", "exit 1");
    assert!(succeeds(&mut wtype).starts_with("Native Wayland keyboard helper is ready: "));
}

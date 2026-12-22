use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use mx4_core::config::{DesktopConfigStore, Step, default_config};
use mx4_core::execute::Executor;
use mx4_core::profiles::{ProfileStore, RememberedSettingsStore};
use mx4_core::reporting::reporting_dir;
use mx4_device::engine::{Engine, signals};
use mx4_device::hidraw::{Connection, Transport};
use serde_json::{Value, json};

use crate::backend::Backend;
use crate::background::Mailbox;
use crate::cli::support::{IDENTITY, Sim, Sleep};
use crate::controller::{Host, Message};
use crate::device_process::DeviceProcess;
use crate::setup::Setup;
use crate::testing::{FakeNiri, application, gui, pump};
use crate::window::Window;

const PANEL: u16 = 416;
const BACK: u16 = 83;
const SOCKET: &str = "MX4_LINUX_SIMULATED_MOUSE";
static HOME: OnceLock<PathBuf> = OnceLock::new();

fn child() -> Command {
    let home = HOME.get().unwrap();
    let mut command = Command::new("sh");
    // The test harness writes to stdout, and one test thread is the main thread, which blocks signals.
    command
        .args(["-c", r#"exec "$0" "$@" 3>&1 >/dev/null"#])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "end_to_end::the_device_process", "--ignored"])
        .args(["--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env(SOCKET, home.join("mouse.sock"));
    command
}

#[test]
#[ignore = "the child process of the other test"]
fn the_device_process() {
    let Some(socket) = std::env::var_os(SOCKET) else {
        return;
    };
    let signals = signals().unwrap();
    let sim = Sim::new(Connection::Bolt);
    let (noticed, notice) = UnixStream::pair().unwrap();
    noticed.set_nonblocking(true).unwrap();
    thread::spawn({
        let sim = sim.clone();
        let test = UnixStream::connect(socket).unwrap();
        move || obey(test, &sim, notice)
    });
    let noticed = Arc::new(noticed);
    let hardware = sim.hardware_with({
        let sim = sim.clone();
        move || {
            Box::new(Live {
                sim: sim.clone(),
                noticed: noticed.clone(),
            })
        }
    });
    let output = OpenOptions::new().write(true).open("/dev/fd/3").unwrap();
    let input = fs::File::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
    let mut engine = Engine::new(hardware, reporting_dir(), output);
    engine.run(input, signals).unwrap();
}

struct Live {
    sim: Sim,
    noticed: Arc<UnixStream>,
}

impl Transport for Live {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        self.sim.write(report)
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        while (&*self.noticed)
            .read(&mut [0; 64])
            .is_ok_and(|length| length > 0)
        {}
        self.sim.read(timeout)
    }

    fn now(&self) -> Instant {
        Instant::now() + self.sim.elapsed()
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.noticed.as_raw_fd())
    }
}

fn obey(mut test: UnixStream, sim: &Sim, mut notice: UnixStream) {
    let commands = BufReader::new(test.try_clone().unwrap());
    for command in commands.lines().map_while(Result::ok) {
        match command.as_str() {
            "press" => sim.lock().press(PANEL),
            "release" => sim.lock().release(PANEL),
            "sleep" => {
                let mut mouse = sim.lock();
                mouse.forget = |mouse| mouse.dpi = 1000;
                mouse.sleep(Sleep::Refused(9));
                drop(mouse);
                while sim.clone().read(Duration::from_secs(5)).unwrap().is_some() {}
            }
            "wake" => sim.lock().wake(),
            _ => {}
        }
        let state = sim.lock().mouse.to_recording();
        writeln!(test, "{state}").unwrap();
        notice.write_all(b"x").unwrap();
    }
}

struct Mouse(RefCell<BufReader<UnixStream>>);

impl Mouse {
    fn tell(&self, command: &str) -> Value {
        let mut socket = self.0.borrow_mut();
        writeln!(socket.get_mut(), "{command}").unwrap();
        let mut state = String::new();
        socket.read_line(&mut state).unwrap();
        serde_json::from_str(&state).unwrap()
    }

    fn is_diverted(&self) -> bool {
        is_diverted(&self.tell("state"))
    }
}

fn is_diverted(state: &Value) -> bool {
    state["reporting"][PANEL.to_string()][0] != 0
}

#[track_caller]
fn choose(text: &str) {
    fn find(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
        let button = widget.downcast_ref::<gtk::Button>();
        let found = button.filter(|button| button.tooltip_text().is_some_and(|name| name == text));
        let mut children = std::iter::successors(widget.first_child(), WidgetExt::next_sibling);
        found
            .cloned()
            .or_else(|| children.find_map(|child| find(&child, text)))
    }
    let mut windows = gtk::Window::list_toplevels().into_iter();
    windows
        .find_map(|window| find(&window, text))
        .unwrap()
        .emit_clicked();
}

fn records(journals: &Path) -> usize {
    let files = fs::read_dir(journals).unwrap().flatten();
    files
        .filter(|file| file.path().extension().is_some_and(|kind| kind == "json"))
        .count()
}

#[test]
#[ignore = "needs a display"]
fn a_mouse_from_enable_to_quit() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().to_owned();
    HOME.set(home.clone()).unwrap();
    gui(move || {
        let listener = UnixListener::bind(home.join("mouse.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let file = |name: &str| home.join("config/mx4-linux").join(name);
        let journals = home.join("state/mx4-linux/reporting");
        let mailbox = Arc::new(Mailbox::default());
        let process = Arc::new(DeviceProcess::with_command(child, {
            let mailbox = mailbox.clone();
            move |message| mailbox.push(Message::Device(message))
        }));
        let launched = Arc::new(Mutex::new(Vec::new()));
        let mut executor = Executor::new({
            let launched = launched.clone();
            move |id| {
                launched.lock().unwrap().push(id.to_owned());
                Ok(())
            }
        });
        let niri = FakeNiri::new(&home, &[(7, "editor"), (8, "browser")]);
        executor.niri = niri.niri.clone();
        let setup = Setup {
            demo: false,
            desktop: DesktopConfigStore::new(file("desktop.json")),
            profiles: ProfileStore::new(file("profiles.json")),
            intent: home.join("state/mx4-linux/integration.json"),
            backend: Backend::new(
                process.clone(),
                RememberedSettingsStore::new(file("remembered.json")),
                journals.clone(),
            ),
            process: process.clone(),
            mailbox,
            executor: Arc::new(executor),
            directory: None,
        };
        let mut document = default_config();
        for (id, action) in &mut document.actions {
            action.steps = vec![Step::Application {
                desktop_id: format!("{id}.desktop"),
            }];
        }
        let action_id = document.ring[0].clone();
        let face = format!("1. {}", document.actions[&action_id].label);
        assert_eq!(document.ring_button, Some(PANEL));
        setup.desktop.save(&document).unwrap();

        let window = Window::new(&application(), setup).unwrap();
        let accepted = RefCell::new(None);
        pump(|| {
            accepted.replace(listener.accept().ok());
            accepted.borrow().is_some()
        });
        let mouse = Mouse(RefCell::new(BufReader::new(accepted.take().unwrap().0)));
        let controller = window.controller.clone();
        pump(|| !window.busy() && window.awake().is_some());
        let device = window.awake().unwrap();
        assert_eq!(device.identity(), Some(IDENTITY));
        let remembered = &window.backend().remembered;
        remembered.set_enabled(&device.unit, true).unwrap();
        pump(|| window.status.text() == "Previous button reporting restored.");
        assert!(!mouse.is_diverted());

        let listening =
            || controller.session.ready() && controller.assignments_current() && !window.busy();
        controller.start(false);
        pump(listening);
        assert!(mouse.is_diverted());
        assert_eq!(records(&journals), 1);
        assert!(controller.message().starts_with("Enabled"));

        mouse.tell("press");
        pump(|| controller.ring_visible());
        mouse.tell("release");
        choose(&face);
        pump(|| !launched.lock().unwrap().is_empty() && controller.idle());
        assert_eq!(*launched.lock().unwrap(), [format!("{action_id}.desktop")]);
        assert!(!controller.ring_visible());
        assert!(controller.message().starts_with("Completed"));
        assert_eq!(niri.niri.focused_window().unwrap().window_id, 7);

        let setting = |name: &str| window.awake().unwrap().setting(name).unwrap().clone();
        window.change(&setting("dpi"), json!(1600), None);
        pump(|| !window.busy());
        assert_eq!(setting("dpi").value, 1600);
        assert_eq!(mouse.tell("state")["dpi"], 1600);
        assert!(controller.session.ready());
        let session = controller.session.id();
        window.change(&setting("reprogrammable-keys"), json!(86), Some(BACK));
        pump(|| controller.session.id() != session && listening());
        assert_eq!(mouse.tell("state")["reporting"][BACK.to_string()][1], 86);
        assert!(mouse.is_diverted());

        mouse.tell("sleep");
        pump(|| controller.message().starts_with("The mouse is asleep"));
        let awake = mouse.tell("wake");
        assert_eq!((&awake["dpi"], is_diverted(&awake)), (&json!(1000), false));
        pump(|| mouse.tell("state")["dpi"] == 1600);
        pump(|| listening() && mouse.is_diverted());
        mouse.tell("press");
        pump(|| controller.ring_visible());
        mouse.tell("release");

        controller.disable();
        pump(|| !controller.session.running());
        assert!(!controller.ring_visible());
        assert_eq!(controller.restoration_confirmed(), Some(true));
        assert!(!mouse.is_diverted());
        assert_eq!(records(&journals), 0);

        controller.start(false);
        pump(listening);
        assert!(mouse.is_diverted());
        window.request_quit(true);
        pump(|| window.is_closed());
        assert_eq!(records(&journals), 0);
        let id = controller.session.id();
        drop(controller);
        let weak = Rc::downgrade(&window);
        drop(window);
        pump(|| weak.upgrade().is_none() && !process.serves(id));
    });
}

//! Helpers for unit tests of this crate.
//!
//! Three kinds of tests, from cheap to dear: plain ones; [`main_loop`] for timers, workers and
//! the controller with a fake host; [`gui`] for widgets, which `scripts/test-gui.sh` runs on a
//! private display.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

use adw::prelude::*;
use gtk::{gio, glib};
use mx4_core::niri::Niri;
use serde_json::{Value, json};

pub(crate) use crate::mouse_view::tests::{gui, pump};

/// Run a test on a main loop of its own, so that tests stay parallel and need no display.
pub fn main_loop(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| test(&context))
        .expect("a new main context has no other owner");
}

/// An application for windows of [`gui`] tests, independent of a running one.
pub fn application() -> adw::Application {
    let application = adw::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application
        .register(gio::Cancellable::NONE)
        .expect("an application without an ID needs no bus");
    application
}

/// A niri that knows a few windows, on a socket of its own.
///
/// It answers the focused window, moves the focus when asked, and streams every change.
#[derive(Clone)]
pub struct FakeNiri {
    pub niri: Niri,
    desktop: Arc<Mutex<FakeDesktop>>,
}

#[derive(Default)]
struct FakeDesktop {
    /// Window IDs and app IDs.
    windows: Vec<(u64, String)>,
    focused: Option<u64>,
    observers: Vec<UnixStream>,
    actions: Vec<Value>,
}

impl FakeNiri {
    /// The first window has the focus. The socket is created in `directory`.
    pub fn new(directory: &Path, windows: &[(u64, &str)]) -> Self {
        let socket = directory.join("niri.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let desktop = Arc::new(Mutex::new(FakeDesktop {
            windows: windows
                .iter()
                .map(|(id, app)| (*id, (*app).to_owned()))
                .collect(),
            focused: windows.first().map(|(id, _)| *id),
            ..FakeDesktop::default()
        }));
        let served = desktop.clone();
        // The thread ends with the test process.
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let desktop = served.clone();
                thread::spawn(move || serve(stream, &desktop));
            }
        });
        Self {
            niri: Niri::at(socket),
            desktop,
        }
    }

    pub fn focus(&self, window: Option<u64>) {
        self.desktop.lock().unwrap().focus(window);
    }

    /// The actions requested so far.
    pub fn actions(&self) -> Vec<Value> {
        self.desktop.lock().unwrap().actions.clone()
    }
}

impl FakeDesktop {
    fn focus(&mut self, window: Option<u64>) {
        self.focused = window;
        let event = json!({"WindowFocusChanged": {"id": window}});
        self.observers
            .retain_mut(|observer| writeln!(observer, "{event}").is_ok());
    }

    fn windows(&self) -> Value {
        let windows = self.windows.iter();
        windows
            .map(|(id, app)| json!({"id": id, "app_id": app, "is_focused": self.focused == Some(*id)}))
            .collect()
    }
}

fn serve(mut stream: UnixStream, desktop: &Mutex<FakeDesktop>) {
    let mut line = String::new();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    while reader.read_line(&mut line).is_ok_and(|length| length > 0) {
        let request: Value = serde_json::from_str(&line).unwrap();
        line.clear();
        let mut desktop = desktop.lock().unwrap();
        let reply = if request == "FocusedWindow" {
            let windows = desktop.windows();
            let mut windows = windows.as_array().into_iter().flatten();
            let focused = windows.find(|window| window["is_focused"] == true).cloned();
            json!({"Ok": {"FocusedWindow": focused}})
        } else if request == "EventStream" {
            let first = json!({"WindowsChanged": {"windows": desktop.windows()}});
            // The test may have ended.
            let _ = writeln!(stream, "{}\n{first}", json!({"Ok": "Handled"}));
            desktop.observers.push(stream);
            return;
        } else {
            if let Some(id) = request["Action"]["FocusWindow"]["id"].as_u64()
                && desktop.windows.iter().any(|(known, _)| *known == id)
            {
                desktop.focus(Some(id));
            }
            desktop.actions.push(request["Action"].clone());
            json!({"Ok": "Handled"})
        };
        let _ = writeln!(stream, "{reply}");
    }
}

mod tests {
    use super::*;
    use mx4_core::niri::{ContextEvent, FocusedWindow};
    use std::sync::mpsc;

    #[test]
    fn the_fake_niri_speaks_the_protocol_of_the_real_one() {
        let directory = tempfile::tempdir().unwrap();
        let fake = FakeNiri::new(directory.path(), &[(7, "editor"), (8, "browser")]);
        let window = |window_id, app_id: &str| FocusedWindow {
            window_id,
            app_id: app_id.to_owned(),
        };
        let (sender, events) = mpsc::channel();
        let observer = fake.niri.observe(move |event| sender.send(event).unwrap());
        assert_eq!(
            events.recv().unwrap(),
            ContextEvent::Focus(Some(window(7, "editor")))
        );
        assert_eq!(fake.niri.focused_window(), Some(window(7, "editor")));
        assert_eq!(fake.niri.restore_focus(8).unwrap(), window(8, "browser"));
        assert_eq!(
            events.recv().unwrap(),
            ContextEvent::Focus(Some(window(8, "browser")))
        );
        fake.focus(None);
        assert_eq!(events.recv().unwrap(), ContextEvent::Focus(None));
        assert!(fake.niri.restore_focus(9).is_err());
        assert_eq!(fake.actions().len(), 2);
        drop(observer);
    }
}

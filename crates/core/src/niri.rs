//! Niri over its IPC socket: the focused window, its changes, and actions.
//!
//! One connection carries one JSON request per line and gets one `{"Ok": ...}` or `{"Err": ...}`
//! line back; after `"EventStream"` niri keeps sending events. Window titles never leave this file.

use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Map, Value, json};

use crate::utilities;

const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_REPLY: usize = 1024 * 1024;
/// Long enough for 65536 characters, the limit of 0.2.
const MAX_EVENT: u64 = 4 * 65536;
const MAX_WINDOWS: usize = 4096;

pub const CONTEXT_UNAVAILABLE: &str =
    "Application profiles unavailable; General assignments remain active.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusedWindow {
    pub window_id: u64,
    /// Empty for a window without an app ID.
    pub app_id: String,
}

/// The socket of a niri instance.
#[derive(Clone, Debug)]
pub struct Niri {
    socket: Option<PathBuf>,
    /// The command line client, for actions that this version does not know.
    program: PathBuf,
}

impl Default for Niri {
    /// The instance that this process runs in, from `$NIRI_SOCKET`.
    fn default() -> Self {
        Niri {
            socket: env::var_os("NIRI_SOCKET")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
            program: "niri".into(),
        }
    }
}

impl Niri {
    pub fn at(socket: impl Into<PathBuf>) -> Self {
        Niri {
            socket: Some(socket.into()),
            program: "niri".into(),
        }
    }

    // shortcut: connecting has no timeout; it only blocks once a hung niri has a full backlog.
    fn connect(&self) -> Result<UnixStream> {
        let socket = self
            .socket
            .as_ref()
            .context("niri failed: NIRI_SOCKET is not set, are you running this within niri?")?;
        UnixStream::connect(socket)
            .map_err(|error| anyhow!("niri failed: error connecting to the niri socket: {error}"))
    }

    /// Niri's answer, which can be its own error message.
    fn request(&self, request: &Value, timeout: Duration) -> Result<Result<Value, String>> {
        let deadline = Instant::now() + timeout;
        let mut stream = self.connect()?;
        let reply = exchange(&mut stream, request, deadline).map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) {
                utilities::no_response("niri", timeout)
            } else {
                anyhow!("niri failed: {error}")
            }
        })?;
        serde_json::from_slice(&reply)
            .map_err(|error| anyhow!("niri failed: unexpected reply: {error}"))
    }

    /// The focused window, or `None` without one or when niri is unavailable.
    pub fn focused_window(&self) -> Option<FocusedWindow> {
        let reply = self.request(&json!("FocusedWindow"), QUERY_TIMEOUT).ok()?;
        let window = &reply.ok()?["FocusedWindow"];
        Some(FocusedWindow {
            window_id: window["id"].as_u64()?,
            app_id: window["app_id"].as_str().unwrap_or_default().to_owned(),
        })
    }

    /// Restore a ring's original target, failing before typing if it is gone.
    pub fn restore_focus(&self, window_id: u64) -> Result<FocusedWindow> {
        let request = json!({"Action": {"FocusWindow": {"id": window_id}}});
        self.request(&request, QUERY_TIMEOUT)?
            .map_err(|error| anyhow!("niri failed: {error}"))?;
        self.focused_window()
            .filter(|window| window.window_id == window_id)
            .context("The original window could not be focused; the action was stopped.")
    }

    /// Run an action written like the arguments of `niri msg action`.
    ///
    /// Only what this version cannot translate goes through that command: actions and arguments
    /// of a newer niri, and mistakes, which it explains best. Niri has done nothing by then.
    pub fn action(&self, name: &str, arguments: &[String], timeout: Duration) -> Result<()> {
        if let Some(action) = action_request(name, arguments) {
            match self.request(&json!({"Action": action}), timeout)? {
                Ok(_) => return Ok(()),
                Err(error) if error.starts_with("error parsing request") => {}
                Err(error) => bail!("niri failed: {error}"),
            }
        }
        let mut command = std::process::Command::new(&self.program);
        command.args(["msg", "action", name]).args(arguments);
        if let Some(socket) = &self.socket {
            command.env("NIRI_SOCKET", socket);
        }
        utilities::run("niri", &mut command, timeout)
    }

    /// Report focus changes on a thread until the observer is dropped.
    ///
    /// The first event is the current state. `Unavailable` is the last one: start a new observer
    /// to try again. No event is delivered after the drop returns, so the callback must neither
    /// drop the observer nor wait for the thread that does.
    pub fn observe(&self, callback: impl FnMut(ContextEvent) + Send + 'static) -> FocusObserver {
        let shared = Arc::new(Mutex::new(Observed {
            callback: Some(Box::new(callback)),
            stream: None,
        }));
        let (niri, thread_shared) = (self.clone(), shared.clone());
        let started = thread::Builder::new()
            .name("mx4-niri-context".to_owned())
            .spawn(move || {
                // Its reason would reveal nothing useful to the user; the fallback is what counts.
                let _ = niri.read_events(&thread_shared);
                deliver(&thread_shared, ContextEvent::Unavailable);
            });
        if started.is_err() {
            deliver(&shared, ContextEvent::Unavailable);
        }
        FocusObserver(shared)
    }

    fn read_events(&self, shared: &Mutex<Observed>) -> Result<()> {
        let mut stream = self.connect()?;
        {
            let mut observed = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if observed.callback.is_none() {
                return Ok(());
            }
            observed.stream = Some(stream.try_clone()?);
        }
        stream.write_all(b"\"EventStream\"\n")?;
        let mut reader = BufReader::new(stream);
        let mut model = FocusModel::default();
        let mut previous = None;
        let mut line = Vec::new();
        let mut started = false;
        loop {
            line.clear();
            (&mut reader)
                .take(MAX_EVENT + 1)
                .read_until(b'\n', &mut line)?;
            ensure!(!line.is_empty(), "The event stream ended");
            ensure!(
                line.len() as u64 <= MAX_EVENT,
                "Context event exceeds limit"
            );
            let event: Value = serde_json::from_slice(&line)?;
            if !started {
                ensure!(event.get("Ok").is_some(), "The event stream was refused");
                started = true;
            } else if model.feed(&event)? {
                let current = model.current();
                if previous.as_ref() != Some(&current) {
                    if !deliver(shared, ContextEvent::Focus(current.clone())) {
                        return Ok(());
                    }
                    previous = Some(current);
                }
            }
        }
    }
}

/// Send a line and return the next one.
fn exchange(stream: &mut UnixStream, request: &Value, deadline: Instant) -> io::Result<Vec<u8>> {
    let left = || {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::Error::from(io::ErrorKind::TimedOut))
        } else {
            Ok(Some(left))
        }
    };
    stream.set_write_timeout(left()?)?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut reply = Vec::new();
    let mut chunk = [0; 4096];
    while !reply.ends_with(b"\n") {
        stream.set_read_timeout(left()?)?;
        match stream.read(&mut chunk) {
            Ok(0) => return Err(io::Error::other("the connection was closed")),
            Ok(length) => reply.extend_from_slice(&chunk[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
        if reply.len() > MAX_REPLY {
            return Err(io::Error::other("the reply is too long"));
        }
    }
    Ok(reply)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextEvent {
    /// Another window, or no window, has the focus.
    Focus(Option<FocusedWindow>),
    /// Niri cannot be observed (any more); show [`CONTEXT_UNAVAILABLE`].
    Unavailable,
}

type Callback = Box<dyn FnMut(ContextEvent) + Send>;

struct Observed {
    /// `None` once the observer is dropped.
    callback: Option<Callback>,
    stream: Option<UnixStream>,
}

/// Whether somebody still listens. The lock is held meanwhile, so that a drop waits for the end.
fn deliver(shared: &Mutex<Observed>, event: ContextEvent) -> bool {
    let mut observed = shared.lock().unwrap_or_else(PoisonError::into_inner);
    match &mut observed.callback {
        Some(callback) => {
            callback(event);
            true
        }
        None => false,
    }
}

/// Stops observing when dropped.
#[must_use]
pub struct FocusObserver(Arc<Mutex<Observed>>);

impl Drop for FocusObserver {
    fn drop(&mut self) {
        let mut observed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        observed.callback = None;
        if let Some(stream) = observed.stream.take() {
            let _ = stream.shutdown(Shutdown::Both); // Wakes the reading thread, which then ends.
        }
    }
}

/// The windows and the focus, as told by the events.
#[derive(Default)]
struct FocusModel {
    windows: HashMap<u64, String>,
    focused: Option<u64>,
}

struct Window {
    id: u64,
    app_id: String,
    focused: bool,
}

fn window_id(value: &Value) -> Result<u64> {
    value.as_u64().context("Invalid window ID")
}

fn window(value: &Value) -> Result<Window> {
    let app_id = match &value["app_id"] {
        Value::Null => "",
        Value::String(app_id) if app_id.chars().count() <= 4096 => app_id,
        _ => bail!("Invalid application metadata"),
    };
    Ok(Window {
        id: window_id(&value["id"])?,
        app_id: app_id.to_owned(),
        focused: value["is_focused"]
            .as_bool()
            .context("Invalid application metadata")?,
    })
}

impl FocusModel {
    fn current(&self) -> Option<FocusedWindow> {
        let window_id = self.focused?;
        Some(FocusedWindow {
            window_id,
            app_id: self.windows.get(&window_id)?.clone(),
        })
    }

    /// Whether the event is about windows. An invalid event changes nothing.
    fn feed(&mut self, event: &Value) -> Result<bool> {
        let event = event.as_object().context("Invalid event object")?;
        if let Some(body) = event.get("WindowsChanged") {
            let windows = body["windows"].as_array();
            let windows = windows
                .filter(|windows| windows.len() <= MAX_WINDOWS)
                .context("Invalid window inventory")?;
            let windows = windows.iter().map(window).collect::<Result<Vec<_>>>()?;
            let mut focused = windows.iter().filter(|window| window.focused);
            let focus = focused.next().map(|window| window.id);
            let one_focus = focused.next().is_none();
            let count = windows.len();
            let known: HashMap<_, _> = windows
                .into_iter()
                .map(|window| (window.id, window.app_id))
                .collect();
            ensure!(
                one_focus && known.len() == count,
                "Ambiguous window inventory"
            );
            self.windows = known;
            self.focused = focus;
        } else if let Some(body) = event.get("WindowOpenedOrChanged") {
            let window = window(&body["window"])?;
            ensure!(
                self.windows.contains_key(&window.id) || self.windows.len() < MAX_WINDOWS,
                "Window inventory exceeds limit"
            );
            self.windows.insert(window.id, window.app_id);
            if window.focused {
                self.focused = Some(window.id);
            } else if self.focused == Some(window.id) {
                self.focused = None;
            }
        } else if let Some(body) = event.get("WindowClosed") {
            let id = window_id(&body["id"])?;
            self.windows.remove(&id);
            if self.focused == Some(id) {
                self.focused = None;
            }
        } else if let Some(body) = event.get("WindowFocusChanged") {
            self.focused = match body.get("id").context("Invalid focus event")? {
                Value::Null => None,
                id => Some(window_id(id)?),
            };
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

/// The type of an argument of `niri msg action` (niri 26.04).
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// An integer up to this value.
    Number(u64),
    Boolean,
    /// An option without a value.
    Flag,
    Text,
    /// Relative to this process, not to niri.
    Path,
    Workspace,
    Size,
    Position,
    Layout,
    Display,
}

#[derive(Clone, Copy, PartialEq)]
enum Missing {
    /// Niri refuses the action.
    Error,
    Null,
    Use(&'static str),
}

/// `--name` is an option, any other name is a positional argument.
type Argument = (&'static str, Kind, Missing);

const ID: Kind = Kind::Number(u64::MAX);
const WINDOW: Argument = ("--id", ID, Missing::Null);
const THIS_WINDOW: Argument = ("--id", ID, Missing::Error);
const INDEX: Argument = ("index", ID, Missing::Error);
const OUTPUT: Argument = ("output", Kind::Text, Missing::Error);
const WORKSPACE: Argument = ("reference", Kind::Workspace, Missing::Error);
const THAT_WORKSPACE: Argument = ("--reference", Kind::Workspace, Missing::Null);
const FOLLOW: Argument = ("--focus", Kind::Boolean, Missing::Use("true"));
const SIZE: Argument = ("change", Kind::Size, Missing::Error);
const PATH: Argument = ("--path", Kind::Path, Missing::Null);
const TO_DISK: Argument = ("--write-to-disk", Kind::Boolean, Missing::Use("true"));
const POINTER: Argument = ("--show-pointer", Kind::Boolean, Missing::Use("true"));
const NO_POINTER: Argument = ("--show-pointer", Kind::Boolean, Missing::Use("false"));

fn action_arguments(name: &str) -> &'static [Argument] {
    match name {
        "quit" => &[("--skip-confirmation", Kind::Flag, Missing::Use("false"))],
        "do-screen-transition" => &[("--delay-ms", Kind::Number(65535), Missing::Null)],
        "screenshot" => &[POINTER, PATH],
        "screenshot-screen" => &[TO_DISK, POINTER, PATH],
        "screenshot-window" => &[WINDOW, TO_DISK, NO_POINTER, PATH],
        "close-window"
        | "fullscreen-window"
        | "toggle-windowed-fullscreen"
        | "consume-or-expel-window-left"
        | "consume-or-expel-window-right"
        | "center-window"
        | "reset-window-height"
        | "switch-preset-window-width"
        | "switch-preset-window-width-back"
        | "switch-preset-window-height"
        | "switch-preset-window-height-back"
        | "maximize-window-to-edges"
        | "toggle-window-floating"
        | "move-window-to-floating"
        | "move-window-to-tiling"
        | "toggle-window-rule-opacity"
        | "set-dynamic-cast-window" => &[WINDOW],
        "focus-window" | "toggle-window-urgent" | "set-window-urgent" | "unset-window-urgent" => {
            &[THIS_WINDOW]
        }
        "focus-window-in-column" => &[("index", Kind::Number(255), Missing::Error)],
        "focus-column" | "move-column-to-index" => &[INDEX],
        "set-column-display" => &[("display", Kind::Display, Missing::Error)],
        "focus-workspace" => &[WORKSPACE],
        "move-window-to-workspace-down"
        | "move-window-to-workspace-up"
        | "move-column-to-workspace-down"
        | "move-column-to-workspace-up" => &[FOLLOW],
        "move-window-to-workspace" => &[("--window-id", ID, Missing::Null), WORKSPACE, FOLLOW],
        "move-column-to-workspace" => &[WORKSPACE, FOLLOW],
        "move-workspace-to-index" => &[INDEX, THAT_WORKSPACE],
        "set-workspace-name" => &[
            ("name", Kind::Text, Missing::Error),
            ("--workspace", Kind::Workspace, Missing::Null),
        ],
        "unset-workspace-name" => &[("reference", Kind::Workspace, Missing::Null)],
        "focus-monitor" | "move-column-to-monitor" => &[OUTPUT],
        "move-window-to-monitor" => &[WINDOW, OUTPUT],
        "move-workspace-to-monitor" => &[OUTPUT, THAT_WORKSPACE],
        "set-window-width" | "set-window-height" => &[WINDOW, SIZE],
        "set-column-width" => &[SIZE],
        "switch-layout" => &[("layout", Kind::Layout, Missing::Error)],
        "move-floating-window" => &[
            WINDOW,
            ("--x", Kind::Position, Missing::Use("+0")),
            ("--y", Kind::Position, Missing::Use("+0")),
        ],
        "set-dynamic-cast-monitor" => &[("output", Kind::Text, Missing::Null)],
        "stop-cast" => &[("--session-id", ID, Missing::Error)],
        "load-config-file" => &[("--path", Kind::Text, Missing::Null)],
        _ => &[],
    }
}

/// The IPC form of an action, or `None` if the arguments are not understood here.
fn action_request(name: &str, arguments: &[String]) -> Option<Value> {
    let variant: String = name
        .split('-')
        .filter_map(|word| Some((word.get(..1)?.to_ascii_uppercase(), word.get(1..)?)))
        .flat_map(|(first, rest)| [first, rest.to_owned()])
        .collect();
    match (name, arguments) {
        ("spawn", [separator, command @ ..]) if separator == "--" && !command.is_empty() => {
            return Some(json!({variant: {"command": command}}));
        }
        ("spawn-sh", [separator, command]) if separator == "--" => {
            return Some(json!({variant: {"command": command}}));
        }
        ("spawn" | "spawn-sh", _) => return None,
        _ => {}
    }

    let known = action_arguments(name);
    let mut fields = Map::new();
    let mut positional = known.iter().filter(|(name, ..)| !name.starts_with("--"));
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let (option, attached) = match argument.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (argument.as_str(), None),
        };
        let option = known
            .iter()
            .find(|(name, ..)| *name == option && name.starts_with("--"));
        let ((name, kind, _), text) = match option {
            Some(option @ (_, Kind::Flag, _)) if attached.is_none() => (option, "true"),
            Some((_, Kind::Flag, _)) => return None,
            Some(option) => (
                option,
                attached.or_else(|| Some(arguments.next()?.as_str()))?,
            ),
            None => (positional.next()?, argument.as_str()),
        };
        // `-5` could be a short option; niri only takes it as a value where it makes sense.
        if text.starts_with('-') && !matches!(kind, Kind::Size | Kind::Position) {
            return None;
        }
        let value = argument_value(*kind, text)?;
        if fields.insert(field(name), value).is_some() {
            return None;
        }
    }
    for (name, kind, missing) in known {
        if !fields.contains_key(&field(name)) {
            let value = match missing {
                Missing::Error => return None,
                Missing::Null => Value::Null,
                Missing::Use(text) => argument_value(*kind, text)?,
            };
            fields.insert(field(name), value);
        }
    }
    Some(json!({variant: fields}))
}

fn field(argument: &str) -> String {
    argument.trim_start_matches('-').replace('-', "_")
}

fn argument_value(kind: Kind, text: &str) -> Option<Value> {
    Some(match kind {
        Kind::Number(maximum) => {
            let number: u64 = text.parse().ok()?;
            (number <= maximum).then_some(number)?.into()
        }
        Kind::Boolean | Kind::Flag => text.parse::<bool>().ok()?.into(),
        Kind::Text => text.into(),
        Kind::Path => std::path::absolute(text).ok()?.to_str()?.into(),
        Kind::Workspace => match text.parse::<i32>() {
            Ok(index) => json!({"Index": u8::try_from(index).ok()?}),
            Err(_) => json!({"Name": text}),
        },
        Kind::Size | Kind::Position => {
            let change = if text.starts_with(['-', '+']) {
                "Adjust"
            } else {
                "Set"
            };
            let number = |text: &str| text.parse::<f64>().ok().filter(|value| value.is_finite());
            match text.strip_suffix('%') {
                Some(percent) => json!({format!("{change}Proportion"): number(percent)?}),
                None if kind == Kind::Size => {
                    json!({format!("{change}Fixed"): text.parse::<i32>().ok()?})
                }
                None => json!({format!("{change}Fixed"): number(text)?}),
            }
        }
        Kind::Layout => match text {
            "next" => "Next".into(),
            "prev" => "Prev".into(),
            index => json!({"Index": index.parse::<u8>().ok()?}),
        },
        Kind::Display => match text {
            "normal" => "Normal".into(),
            "tabbed" => "Tabbed".into(),
            _ => return None,
        },
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::process::Command;
    use std::sync::mpsc;

    use super::*;

    pub(crate) type Requests = Arc<Mutex<Vec<Value>>>;

    /// A niri that records its requests and sends what `answer` returns, then keeps the connection.
    pub(crate) fn fake_niri(
        directory: &Path,
        answer: impl Fn(&Value) -> String + Send + 'static,
    ) -> (Niri, Requests) {
        let socket = directory.join("niri.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let requests = Requests::default();
        let log = requests.clone();
        thread::spawn(move || {
            let mut connections = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let request = serde_json::from_str(&line).unwrap();
                let reply = answer(&request);
                log.lock().unwrap().push(request);
                let _ = stream.write_all(reply.as_bytes());
                if request_is_open(&reply) {
                    connections.push(stream);
                }
            }
        });
        (Niri::at(socket), requests)
    }

    /// An answer without its line end leaves the client waiting; events need the connection.
    fn request_is_open(reply: &str) -> bool {
        !reply.ends_with('\n') || reply.lines().count() > 1
    }

    pub(crate) fn window_reply(id: u64, app_id: &str) -> String {
        let window = json!({"id": id, "app_id": app_id, "title": "private", "is_focused": true});
        format!("{}\n", json!({"Ok": {"FocusedWindow": window}}))
    }

    pub(crate) const HANDLED: &str = "{\"Ok\":\"Handled\"}\n";

    /// An executable shell script. A child writes it: a descriptor of this process could leak into
    /// a helper that another test starts, and running the script would fail with "text file busy".
    pub(crate) fn script(path: &Path, body: &str) {
        let write = r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#;
        let status = Command::new("sh")
            .args(["-c", write, "sh"])
            .arg(path)
            .arg(body)
            .status();
        assert!(status.unwrap().success());
    }

    fn inventory(id: u64, app_id: &str) -> Value {
        json!({"WindowsChanged": {"windows": [
            {"id": id, "app_id": app_id, "is_focused": true, "title": "private"},
            {"id": id + 1, "app_id": "browser", "is_focused": false},
        ]}})
    }

    fn focused(window_id: u64, app_id: &str) -> Option<FocusedWindow> {
        Some(FocusedWindow {
            window_id,
            app_id: app_id.to_owned(),
        })
    }

    #[test]
    fn the_model_follows_windows_and_focus() {
        let mut model = FocusModel::default();
        let steps = [
            (inventory(1, "editor"), focused(1, "editor")),
            (
                json!({"WindowFocusChanged": {"id": 2}}),
                focused(2, "browser"),
            ),
            (
                json!({"WindowOpenedOrChanged": {"window": {"id": 2, "app_id": "web", "is_focused": true}}}),
                focused(2, "web"),
            ),
            (
                json!({"WindowOpenedOrChanged": {"window": {"id": 3, "app_id": null, "is_focused": true}}}),
                focused(3, ""),
            ),
            (
                json!({"WindowOpenedOrChanged": {"window": {"id": 3, "is_focused": false}}}),
                None,
            ),
            (json!({"WindowFocusChanged": {"id": 2}}), focused(2, "web")),
            (json!({"WindowClosed": {"id": 2}}), None),
            (json!({"WindowFocusChanged": {"id": null}}), None),
        ];
        for (event, expected) in steps {
            assert!(model.feed(&event).unwrap());
            assert_eq!(model.current(), expected, "{event}");
        }
    }

    #[test]
    fn invalid_and_unknown_events_change_nothing() {
        let mut model = FocusModel::default();
        model.feed(&inventory(1, "safe")).unwrap();
        for event in [
            json!([]),
            json!({"WindowsChanged": {"windows": "bad"}}),
            json!({"WindowsChanged": {"windows": [{"id": true, "app_id": "x", "is_focused": true}]}}),
            json!({"WindowsChanged": {"windows": [
                {"id": 1, "app_id": "x", "is_focused": true},
                {"id": 2, "app_id": "x", "is_focused": true},
            ]}}),
            json!({"WindowsChanged": {"windows": [
                {"id": 1, "app_id": "x", "is_focused": false},
                {"id": 1, "app_id": "x", "is_focused": false},
            ]}}),
            json!({"WindowOpenedOrChanged": {"window": {"id": 1, "app_id": [], "is_focused": true}}}),
            json!({"WindowOpenedOrChanged": {"window": {"id": 1, "app_id": "x"}}}),
            json!({"WindowOpenedOrChanged": null}),
            json!({"WindowFocusChanged": {"id": "1"}}),
            json!({"WindowFocusChanged": {}}),
            json!({"WindowClosed": {}}),
            json!({"WindowClosed": {"id": -1}}),
        ] {
            assert!(model.feed(&event).is_err(), "{event}");
            assert_eq!(model.current(), focused(1, "safe"));
        }
        assert!(!model.feed(&json!({"CastsChanged": {"new": 1}})).unwrap());
        assert_eq!(model.current(), focused(1, "safe"));
    }

    fn observe(niri: &Niri) -> (FocusObserver, mpsc::Receiver<ContextEvent>) {
        let (sender, receiver) = mpsc::channel();
        let observer = niri.observe(move |event| sender.send(event).unwrap());
        (observer, receiver)
    }

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn the_observer_reports_changes_until_it_is_dropped() {
        let directory = tempfile::tempdir().unwrap();
        let events = [
            json!({"WorkspacesChanged": {"workspaces": []}}),
            inventory(7, "test"),
            json!({"WindowOpenedOrChanged": {"window": {"id": 9, "app_id": "x", "is_focused": false}}}),
            json!({"WindowFocusChanged": {"id": 8}}),
        ];
        let events: String = events.iter().map(|event| format!("{event}\n")).collect();
        let (niri, requests) = fake_niri(directory.path(), move |_| format!("{HANDLED}{events}"));
        let (observer, receiver) = observe(&niri);
        let expected = [focused(7, "test"), focused(8, "browser")];
        for expected in expected {
            assert_eq!(
                receiver.recv_timeout(WAIT),
                Ok(ContextEvent::Focus(expected))
            );
        }
        assert_eq!(*requests.lock().unwrap(), [json!("EventStream")]);
        drop(observer);
        // The callback and with it the sender are gone, without a last event.
        assert_eq!(
            receiver.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_failed_event_stream_is_reported_once() {
        for reply in [
            "{bad\n".to_owned(),
            "{\"Err\":\"no\"}\n".to_owned(),
            format!("{HANDLED}[]\n"),
            format!("{HANDLED}{}\n", "x".repeat(MAX_EVENT as usize + 1)),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let (niri, _) = fake_niri(directory.path(), move |_| reply.clone());
            let (_observer, receiver) = observe(&niri);
            assert_eq!(receiver.recv_timeout(WAIT), Ok(ContextEvent::Unavailable));
            assert!(receiver.recv_timeout(Duration::from_millis(20)).is_err());
        }
        let (_observer, receiver) = observe(&Niri::at("/nonexistent/niri.sock"));
        assert_eq!(receiver.recv_timeout(WAIT), Ok(ContextEvent::Unavailable));
    }

    #[test]
    fn the_focused_window_is_read_without_its_title() {
        for (reply, expected) in [
            (window_reply(12, "kitty"), focused(12, "kitty")),
            (
                "{\"Ok\":{\"FocusedWindow\":{\"id\":3,\"app_id\":null}}}\n".to_owned(),
                focused(3, ""),
            ),
            ("{\"Ok\":{\"FocusedWindow\":null}}\n".to_owned(), None),
            (
                "{\"Ok\":{\"FocusedWindow\":{\"id\":true}}}\n".to_owned(),
                None,
            ),
            ("{\"Ok\":\"Handled\"}\n".to_owned(), None),
            ("{\"Err\":\"failed\"}\n".to_owned(), None),
            ("bad json\n".to_owned(), None),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let (niri, requests) = fake_niri(directory.path(), move |_| reply.clone());
            assert_eq!(niri.focused_window(), expected);
            assert_eq!(*requests.lock().unwrap(), [json!("FocusedWindow")]);
        }
        assert_eq!(Niri::at("/nonexistent/niri.sock").focused_window(), None);
    }

    #[test]
    fn restoring_the_focus_verifies_the_window() {
        let directory = tempfile::tempdir().unwrap();
        let (niri, requests) = fake_niri(directory.path(), |request| match request {
            Value::String(_) => window_reply(15, "kitty"),
            _ => HANDLED.to_owned(),
        });
        assert_eq!(
            niri.restore_focus(15).unwrap(),
            focused(15, "kitty").unwrap()
        );
        assert_eq!(
            *requests.lock().unwrap(),
            [
                json!({"Action": {"FocusWindow": {"id": 15}}}),
                json!("FocusedWindow")
            ]
        );
        let error = niri.restore_focus(20).unwrap_err().to_string();
        assert!(error.contains("could not be focused"), "{error}");
    }

    #[test]
    fn actions_have_the_form_of_the_command_line_client() {
        let cases = include_str!("../tests/golden/niri_actions.json");
        let cases: Vec<(String, Vec<String>, Option<Value>)> = serde_json::from_str(cases).unwrap();
        let mut left_to_the_client = Vec::new();
        for (name, arguments, expected) in cases {
            let request = action_request(&name, &arguments);
            if request.is_none() && expected.is_some() {
                left_to_the_client.push(format!("{name} {}", arguments.join(" ")));
            } else {
                assert_eq!(request, expected, "{name} {arguments:?}");
            }
        }
        // Unusual spellings only.
        assert_eq!(
            left_to_the_client,
            [
                "focus-window-in-column -- 2",
                "focus-column -- 2",
                "move-column-to-index -- 2",
                "move-workspace-to-index -- 2",
                "set-window-width nan%",
                "set-window-height nan%",
                "set-column-width nan%",
                "move-floating-window -x 5",
            ]
        );
        let relative = action_request("screenshot", &["--path".into(), "a.png".into()]).unwrap();
        let path = std::env::current_dir().unwrap().join("a.png");
        assert_eq!(relative["Screenshot"]["path"], path.to_str().unwrap());
    }

    #[test]
    fn errors_of_niri_are_shown_and_never_retried() {
        let directory = tempfile::tempdir().unwrap();
        let (mut niri, requests) = fake_niri(directory.path(), |request| {
            match request["Action"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .as_str()
            {
                "Screenshot" => "{\"Err\":\"path must be absolute\"}\n".to_owned(),
                "CloseWindow" => String::new(),
                _ => "{\"Err\":\"error parsing request\"}\n".to_owned(),
            }
        });
        niri.program = directory.path().join("niri");
        script(
            &niri.program,
            r#"[ "$3" != broken ] || { echo "unrecognized subcommand" >&2; exit 2; }
            printf '%s|' "$NIRI_SOCKET" "$@" > "$0.log""#,
        );
        let log = directory.path().join("niri.log");
        let error = niri.action("screenshot", &[], WAIT).unwrap_err();
        assert_eq!(error.to_string(), "niri failed: path must be absolute");
        let error = niri.action("close-window", &[], Duration::from_millis(100));
        assert_eq!(
            error.unwrap_err().to_string(),
            "niri did not respond within 0.1 seconds."
        );
        assert!(!log.exists());

        // Actions and arguments of another version go through the command line client.
        let socket = niri.socket.clone().unwrap();
        niri.action("future-action", &[], WAIT).unwrap();
        let expected = format!("{}|msg|action|future-action|", socket.display());
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
        assert_eq!(requests.lock().unwrap().len(), 3);
        niri.action("close-window", &["--new=1".into()], WAIT)
            .unwrap();
        let expected = format!("{}|msg|action|close-window|--new=1|", socket.display());
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
        assert_eq!(requests.lock().unwrap().len(), 3);
        let error = niri.action("broken", &[], WAIT).unwrap_err();
        assert_eq!(error.to_string(), "niri failed: unrecognized subcommand");

        let error = Niri::at("/nonexistent/niri.sock").action("quit", &[], WAIT);
        let error = error.unwrap_err().to_string();
        assert!(
            error.contains("error connecting to the niri socket"),
            "{error}"
        );
    }
}

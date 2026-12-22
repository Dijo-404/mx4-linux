//! The client side of `mx4-linux device`, the only process that opens the mouse.
//!
//! One child serves both the blocking requests of a worker thread and the listening session of the
//! main thread. It starts with the first request, and again after it has died.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::Value;

/// How long a request may take, together with those before it.
const REPLY: Duration = Duration::from_secs(90);
/// How long a process that was asked to end may restore the buttons before it is killed.
const PATIENCE: Duration = Duration::from_secs(30);
/// The longest line of the device that is read. A scan of several mice is long.
const MAX_LINE: u64 = 1 << 20;

/// What the reading threads pass to the main thread, in the order of the device's output.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceMessage {
    /// An event of the listening session that the `listen` request `session` started.
    Event { session: u64, event: Event },
    /// The device refused a request made with [`DeviceProcess::send`].
    Refused { id: u64, error: String },
    /// The process ended, also when it was asked to. No message of it follows.
    Exited {
        /// Its last lines of stderr, for the error text.
        detail: String,
    },
}

/// An event of a listening session, as `event_worker.py` wrote it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Ready,
    Configured {
        config_id: u64,
    },
    Button {
        control: u16,
        pressed: bool,
        /// Not a real release: the listener let go of the button.
        #[serde(default)]
        cancelled: bool,
    },
    /// Raw motion while the ring button is held. Unused: the ring opens latched and follows the
    /// pointer, since 0.2 never opened it in its held mode.
    Motion {
        dx: i32,
        dy: i32,
    },
    /// Unused, like the thumb wheel diversion itself.
    Thumb,
    Warning {
        message: String,
        /// The mouse is back after sleep or a power cycle and may have lost its settings.
        #[serde(default)]
        reconnected: bool,
    },
    Error {
        message: String,
        #[serde(default)]
        reason: Option<Reason>,
    },
    /// The last event of a session.
    Stopped {
        /// Whether the original button behavior is confirmed; `None` if nobody knows.
        #[serde(default)]
        restored: Option<bool>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    OwnershipConflict,
    #[serde(other)]
    Other,
}

type Sink = Arc<dyn Fn(DeviceMessage) + Send + Sync>;

/// Shared by the backend (worker thread) and the session (main thread).
pub struct DeviceProcess {
    program: Program,
    shared: Arc<Shared>,
    /// [`REPLY`] and [`PATIENCE`], shorter in tests.
    reply: Duration,
    patience: Duration,
}

enum Program {
    Command(fn() -> Command),
    /// Accepts every request without a process, for tests of the session and the controller.
    #[cfg(test)]
    Recorder(Mutex<Vec<Value>>),
}

/// What the reading threads need as well.
struct Shared {
    state: Mutex<State>,
    /// A process has ended.
    ended: Condvar,
    sink: Sink,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// Of the latest request. The IDs go on when the process is replaced.
    last_id: u64,
    closed: bool,
}

struct Running {
    /// Reaped only under the lock that also guards this struct, so its process ID stays valid.
    child: Child,
    /// `None` once the process was told to end: it takes no more requests.
    input: Option<ChildStdin>,
    first_id: u64,
    waiting: HashMap<u64, Sender<Result<Value>>>,
}

impl State {
    fn serves(&self, id: u64) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.first_id <= id)
    }

    fn is_leaving(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.input.is_none())
    }

    /// Write one request and return its ID. After an error the process is on its way out.
    fn write(&mut self, mut request: Value) -> (u64, io::Result<()>) {
        self.last_id += 1;
        let id = self.last_id;
        if let Some(fields) = request.as_object_mut() {
            fields.insert("id".to_owned(), id.into());
        }
        let Some(running) = &mut self.running else {
            return (id, Err(io::ErrorKind::BrokenPipe.into()));
        };
        let written = match &mut running.input {
            // The pipe holds 64 KiB, far more than all requests that a hung device leaves unread
            // before it is killed, so this does not block.
            Some(input) => input.write_all(format!("{request}\n").as_bytes()),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        };
        if written.is_err() {
            running.input = None;
        }
        (id, written)
    }

    fn end(&mut self, signal: Option<libc::c_int>) {
        let Some(running) = &mut self.running else {
            return;
        };
        running.input = None;
        if let Some(signal) = signal {
            // SAFETY: only sends a signal. The child is not reaped while `running` holds it, so the
            // process ID still belongs to it.
            unsafe { libc::kill(running.child.id() as libc::pid_t, signal) };
        }
    }
}

impl DeviceProcess {
    /// `sink` is called on a reading thread: it may only queue the message.
    pub fn new(sink: impl Fn(DeviceMessage) + Send + Sync + 'static) -> Self {
        Self::with_command(Self::own_command, sink)
    }

    /// For one command in the terminal, which has to work while the window keeps its own process.
    pub fn one_shot() -> Self {
        let command = || {
            let mut command = Self::own_command();
            command.arg("--one-shot");
            command
        };
        Self::with_command(command, |_| {})
    }

    /// With another program in place of the device, for tests.
    pub fn with_command(
        command: fn() -> Command,
        sink: impl Fn(DeviceMessage) + Send + Sync + 'static,
    ) -> Self {
        Self::with_program(Program::Command(command), sink)
    }

    /// Without a process: [`Self::send`] only records, and the test answers with messages.
    #[cfg(test)]
    pub fn recorder(sink: impl Fn(DeviceMessage) + Send + Sync + 'static) -> Self {
        Self::with_program(Program::Recorder(Default::default()), sink)
    }

    fn with_program(
        program: Program,
        sink: impl Fn(DeviceMessage) + Send + Sync + 'static,
    ) -> Self {
        Self {
            program,
            shared: Arc::new(Shared {
                state: Mutex::default(),
                ended: Condvar::new(),
                sink: Arc::new(sink),
            }),
            reply: REPLY,
            patience: PATIENCE,
        }
    }

    /// The requests sent to a [`Self::recorder`] since the last call, without their IDs, and the
    /// signals as `{"signal": "terminate"}` or `"kill"`.
    #[cfg(test)]
    pub fn sent(&self) -> Vec<Value> {
        match &self.program {
            Program::Recorder(sent) => std::mem::take(&mut sent.lock().unwrap()),
            Program::Command(_) => Vec::new(),
        }
    }

    /// This very binary, even if an update has replaced its file.
    fn own_command() -> Command {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/proc/self/exe");
        command.arg0("mx4-linux").arg("device");
        command
    }

    /// Send a request and wait up to 90 seconds for its reply, or for the error in it.
    ///
    /// For worker threads. After the timeout the process is hung, so it is killed; a session of it
    /// then ends with `Exited`, and its journal lets the next `recover` restore the buttons.
    pub fn request(&self, request: Value) -> Result<Value> {
        let (sender, reply) = mpsc::channel();
        let mut state = self.replaceable();
        self.start(&mut state)?;
        // If this fails, the process is ending, and then its reader answers with the reason.
        let (id, _) = state.write(request);
        if let Some(running) = &mut state.running {
            running.waiting.insert(id, sender);
        }
        drop(state);
        reply.recv_timeout(self.reply).unwrap_or_else(|_| {
            let mut state = self.shared.state();
            if state.serves(id) {
                state.end(Some(libc::SIGKILL));
            }
            Err(anyhow!(
                "The mouse did not respond within 90 seconds. Wake it and try again."
            ))
        })
    }

    /// The state without a process that is on its way out; one that hangs meanwhile is killed.
    fn replaceable(&self) -> MutexGuard<'_, State> {
        let mut state = self.shared.state();
        for signal in [None, Some(libc::SIGKILL)] {
            if state.is_leaving() {
                state.end(signal);
                let wait = self.shared.ended.wait_timeout_while(
                    state,
                    self.patience,
                    |state: &mut State| state.is_leaving(),
                );
                state = wait.unwrap_or_else(PoisonError::into_inner).0;
            }
        }
        state
    }

    /// Send a request without waiting and return its ID. The reply comes as a message only if it
    /// is a refusal. Only `listen` starts the process.
    pub fn send(&self, request: Value) -> Result<u64> {
        let mut state = self.shared.state();
        #[cfg(test)]
        if let Program::Recorder(sent) = &self.program {
            sent.lock().unwrap().push(request);
            state.last_id += 1;
            return Ok(state.last_id);
        }
        if request["op"] == "listen" {
            ensure!(!state.is_leaving(), "The mouse listener is still stopping.");
            self.start(&mut state)?;
        }
        let (id, written) = state.write(request);
        written.context("The mouse listener is not running.")?;
        Ok(id)
    }

    /// Whether the process that got the request `id` still runs.
    pub fn serves(&self, id: u64) -> bool {
        self.shared.state().serves(id)
    }

    /// Queue a message as if the device had sent it.
    pub fn report(&self, message: DeviceMessage) {
        (self.shared.sink)(message);
    }

    /// SIGTERM: the device restores the buttons and exits.
    pub fn terminate(&self) {
        self.signal("terminate", libc::SIGTERM);
    }

    /// SIGKILL, for a device that hangs in a request to the mouse.
    pub fn kill(&self) {
        self.signal("kill", libc::SIGKILL);
    }

    #[cfg_attr(not(test), expect(unused_variables, reason = "for the recorder"))]
    fn signal(&self, name: &str, signal: libc::c_int) {
        #[cfg(test)]
        if let Program::Recorder(sent) = &self.program {
            sent.lock()
                .unwrap()
                .push(serde_json::json!({ "signal": name }));
        }
        self.shared.state().end(Some(signal));
    }

    /// Close its input, which makes it restore the buttons and exit, and start no new one.
    pub fn shutdown(&self) {
        let mut state = self.shared.state();
        state.closed = true;
        state.end(None);
    }

    /// Start the process if there is none.
    fn start(&self, state: &mut State) -> Result<()> {
        ensure!(!state.closed, "MX4 Linux is closing.");
        if state.running.is_some() {
            return Ok(());
        }
        let mut command = match &self.program {
            Program::Command(command) => command(),
            #[cfg(test)]
            Program::Recorder(_) => anyhow::bail!("A recorder cannot answer."),
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| anyhow!("Cannot start the device process: {error}"))?;
        let input = child.stdin.take();
        let (output, errors) = child
            .stdout
            .take()
            .zip(child.stderr.take())
            .context("Pipes")?;
        let (sender, diagnosis) = mpsc::channel();
        let thread = |name: &str| thread::Builder::new().name(name.to_owned());
        thread("mx4-device-errors").spawn(move || copy_errors(errors, &sender))?;
        let shared = self.shared.clone();
        // It waits for the lock before it needs `running`.
        thread("mx4-device-reader").spawn(move || shared.read(output, &diagnosis))?;
        state.running = Some(Running {
            child,
            input,
            first_id: state.last_id + 1,
            waiting: HashMap::new(),
        });
        Ok(())
    }
}

/// The process does not outlive its owner, even without [`DeviceProcess::shutdown`].
impl Drop for DeviceProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // Every change of the state is complete before anything can panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pass on everything that the process says, then reap it. Runs on a thread of its own.
    fn read(&self, output: ChildStdout, diagnosis: &Receiver<String>) {
        let mut output = BufReader::new(output);
        let mut valid = true;
        let mut line = Vec::new();
        while read_line(&mut output, MAX_LINE, &mut line) {
            // After an invalid line the rest is only drained, so that the device can finish.
            if valid && self.pass_on(&line).is_none() {
                valid = false;
                self.state().end(Some(libc::SIGTERM));
            }
        }
        let mut detail = diagnosis
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or_default();
        if !valid {
            detail = "Invalid response from the device process.".to_owned();
        }
        self.state().end(None);
        loop {
            let mut state = self.state();
            let exited = |running: &mut Running| !matches!(running.child.try_wait(), Ok(None));
            if state.running.as_mut().is_none_or(exited) {
                let waiting = state.running.take().map(|running| running.waiting);
                let reason = match detail.as_str() {
                    "" => "No response received.",
                    detail => detail,
                };
                for reply in waiting.into_iter().flatten().map(|(_, reply)| reply) {
                    let _ = reply.send(Err(anyhow!("Device worker failed. {reason}")));
                }
                // Still locked: nothing of a next process may come before this.
                (self.sink)(DeviceMessage::Exited { detail });
                self.ended.notify_all();
                return;
            }
            drop(state);
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// `None` if the line is not one of the protocol.
    fn pass_on(&self, line: &[u8]) -> Option<()> {
        let message: Value = serde_json::from_slice(line).ok()?;
        if message.get("type").is_some() {
            let session = message["session"].as_u64()?;
            let event = serde_json::from_value(message).ok()?;
            (self.sink)(DeviceMessage::Event { session, event });
            return Some(());
        }
        let id = message["id"].as_u64()?;
        let waiting = self.state().running.as_mut()?.waiting.remove(&id);
        let error = (message["ok"] != true).then(|| {
            let error = message["error"].as_str();
            error.unwrap_or("Device request failed.").to_owned()
        });
        match (waiting, error) {
            (Some(reply), error) => {
                // The caller may have given up.
                let _ = reply.send(error.map_or(Ok(message), |error| Err(anyhow!(error))));
            }
            (None, Some(error)) => (self.sink)(DeviceMessage::Refused { id, error }),
            (None, None) => {}
        }
        Some(())
    }
}

/// Read one line of at most `limit` bytes; `false` at the end.
fn read_line(input: &mut impl BufRead, limit: u64, line: &mut Vec<u8>) -> bool {
    line.clear();
    let read = input.take(limit).read_until(b'\n', line);
    read.is_ok_and(|length| length > 0)
}

/// Copy the messages of the device to our stderr and pass on the last ones at the end.
fn copy_errors(errors: ChildStderr, diagnosis: &Sender<String>) {
    let mut errors = BufReader::new(errors);
    let mut last = VecDeque::new();
    let mut line = Vec::new();
    while read_line(&mut errors, 65536, &mut line) {
        let text = String::from_utf8_lossy(&line);
        // Not `eprintln!`: our stderr may be closed.
        let _ = writeln!(io::stderr(), "{}", text.trim_end());
        if last.len() == 8 {
            last.pop_front();
        }
        last.push_back(text.trim_end().chars().take(500).collect::<String>());
    }
    let _ = diagnosis.send(Vec::from(last).join(" "));
}

#[cfg(test)]
mod tests {
    use super::*;
    use mx4_device::listener::{Applied, Event as Sent};
    use serde_json::json;

    #[test]
    fn events_are_read_as_the_device_writes_them() {
        let warning = |reconnected| Event::Warning {
            message: "text".to_owned(),
            reconnected,
        };
        let error = |reason| Event::Error {
            message: "text".to_owned(),
            reason,
        };
        let button = |cancelled: bool| Event::Button {
            control: 416,
            pressed: !cancelled,
            cancelled,
        };
        let applied = || Applied {
            controls: vec![416],
            ring_button: Some(416),
            raw_xy: true,
            thumb_wheel: None,
        };
        let sent_button = |cancelled: bool| Sent::Button {
            control: 416,
            pressed: !cancelled,
            cancelled,
        };
        let sent_warning = |source, reconnected| Sent::Warning {
            source,
            reconnected,
            message: "text".to_owned(),
        };
        let sent_error = |reason| Sent::Error {
            message: "text".to_owned(),
            reason,
        };
        // The device's own type, so a field renamed on one side only fails here.
        for (sent, event) in [
            (Sent::Ready(applied()), Event::Ready),
            (
                Sent::Configured {
                    config_id: 3,
                    applied: applied(),
                },
                Event::Configured { config_id: 3 },
            ),
            (sent_button(false), button(false)),
            (sent_button(true), button(true)),
            (
                Sent::Motion { dx: -4, dy: 1 },
                Event::Motion { dx: -4, dy: 1 },
            ),
            (
                Sent::Thumb {
                    rotation: 1,
                    timestamp: 2,
                    status: 0,
                    flags: 0,
                },
                Event::Thumb,
            ),
            (sent_warning(Some("haptic"), false), warning(false)),
            (sent_warning(None, true), warning(true)),
            (sent_error(None), error(None)),
            (
                sent_error(Some("ownership-conflict")),
                error(Some(Reason::OwnershipConflict)),
            ),
            (sent_error(Some("new")), error(Some(Reason::Other))),
            (
                Sent::Stopped { restored: None },
                Event::Stopped { restored: None },
            ),
            (
                Sent::Stopped {
                    restored: Some(false),
                },
                Event::Stopped {
                    restored: Some(false),
                },
            ),
        ] {
            let line = json!(sent);
            assert_eq!(serde_json::from_value::<Event>(line).unwrap(), event);
        }
    }

    /// A process that runs this shell script in place of the device.
    macro_rules! device {
        ($script:literal) => {{
            let (sender, messages) = mpsc::channel();
            let command = || {
                let mut command = Command::new("sh");
                command.args(["-c", $script]);
                command
            };
            let process = DeviceProcess::with_command(command, move |message| {
                let _ = sender.send(message);
            });
            (process, messages)
        }};
    }

    const LIMIT: Duration = Duration::from_secs(10);

    fn exited(detail: &str) -> DeviceMessage {
        DeviceMessage::Exited {
            detail: detail.to_owned(),
        }
    }

    #[test]
    fn requests_events_and_refusals_find_their_receivers() {
        let (process, messages) = device!(
            r#"
            read first; read second; read third
            echo "{\"id\":3,\"ok\":true,\"request\":$third}"
            echo '{"type":"ready","session":1}'
            echo '{"id":1,"ok":true}'
            echo '{"id":2,"ok":false,"error":"refused"}'
            read fourth; echo '{"id":4,"ok":false,"error":"asleep"}'
            while read line; do :; done
            echo '{"type":"stopped","session":1,"restored":true}'
            "#
        );
        assert_eq!(process.send(json!({"op": "listen"})).unwrap(), 1);
        assert_eq!(process.send(json!({"op": "configure"})).unwrap(), 2);
        let reply = process.request(json!({"op": "scan"})).unwrap();
        assert_eq!(reply["request"], json!({"op": "scan", "id": 3}));
        let ready = DeviceMessage::Event {
            session: 1,
            event: Event::Ready,
        };
        assert_eq!(messages.recv_timeout(LIMIT), Ok(ready));
        let refused = DeviceMessage::Refused {
            id: 2,
            error: "refused".to_owned(),
        };
        assert_eq!(messages.recv_timeout(LIMIT), Ok(refused));
        let error = process.request(json!({"op": "battery"})).unwrap_err();
        assert_eq!(error.to_string(), "asleep");
        assert!(process.serves(1));
        process.shutdown();
        let stopped = DeviceMessage::Event {
            session: 1,
            event: Event::Stopped {
                restored: Some(true),
            },
        };
        assert_eq!(messages.recv_timeout(LIMIT), Ok(stopped));
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));
        assert!(!process.serves(1));
        for error in [
            process.request(json!({"op": "scan"})).unwrap_err(),
            process.send(json!({"op": "listen"})).unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "MX4 Linux is closing.");
        }
    }

    #[test]
    fn a_dead_process_explains_itself_and_the_next_request_starts_another() {
        let (process, messages) = device!("read line; echo first >&2; echo no access >&2; exit 1");
        // Only `listen` and a blocking request start it.
        assert!(process.send(json!({"op": "stop"})).is_err());
        for first in [2, 3] {
            let error = process.request(json!({"op": "scan"})).unwrap_err();
            assert_eq!(error.to_string(), "Device worker failed. first no access");
            assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("first no access")));
            assert!(!process.serves(first));
        }
        let (process, _messages) = device!("exit 0");
        let error = process.request(json!({"op": "scan"})).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Device worker failed. No response received."
        );
        let missing = DeviceProcess::with_command(|| Command::new("/nonexistent/mx4"), |_| {});
        let error = missing.request(json!({"op": "scan"})).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Cannot start the device process: ")
        );
    }

    #[test]
    fn a_hung_request_ends_the_process_and_the_next_one_waits_for_that() {
        // The first process ignores everything but SIGKILL, and so does its successor.
        let (mut process, messages) = device!("trap '' TERM; while :; do sleep 0.02; done");
        process.reply = Duration::from_millis(100);
        for _ in 0..2 {
            let error = process.request(json!({"op": "scan"})).unwrap_err();
            assert!(error.to_string().contains("within 90 seconds"), "{error}");
        }
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));

        // Told to end, it stays: the next request loses its patience.
        process.send(json!({"op": "listen"})).unwrap();
        process.terminate();
        let error = process.send(json!({"op": "listen"})).unwrap_err();
        assert!(error.to_string().contains("still stopping"));
        process.patience = Duration::from_millis(100);
        assert!(process.request(json!({"op": "scan"})).is_err());
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));
        process.kill();
    }

    #[test]
    fn sigterm_leaves_time_to_restore() {
        let (process, messages) = device!(
            r#"
            trap 'echo "{\"type\":\"stopped\",\"session\":1,\"restored\":true}"; exit' TERM
            echo '{"type":"ready","session":1}'
            while :; do sleep 0.02; done
            "#
        );
        process.send(json!({"op": "listen"})).unwrap();
        messages.recv_timeout(LIMIT).unwrap();
        process.terminate();
        let stopped = messages.recv_timeout(LIMIT).unwrap();
        assert!(matches!(
            stopped,
            DeviceMessage::Event {
                event: Event::Stopped { .. },
                ..
            }
        ));
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));
    }

    #[test]
    fn an_invalid_line_ends_the_process_and_everything_that_waits() {
        for (process, messages) in [
            device!("echo '{bad'; while read line; do :; done"),
            device!("echo '[]'; while read line; do :; done"),
            device!("echo '{\"type\":12,\"session\":1}'; while read line; do :; done"),
            device!("echo '{\"ok\":true}'; while read line; do :; done"),
            device!("head -c 1100000 /dev/zero | tr '\\0' x; echo; while read line; do :; done"),
        ] {
            let error = process.request(json!({"op": "scan"})).unwrap_err();
            let detail = "Invalid response from the device process.";
            assert_eq!(error.to_string(), format!("Device worker failed. {detail}"));
            assert_eq!(messages.recv_timeout(LIMIT), Ok(exited(detail)));
        }
    }
}

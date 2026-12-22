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

const REPLY: Duration = Duration::from_secs(90);
const PATIENCE: Duration = Duration::from_secs(30);
const MAX_LINE: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum DeviceMessage {
    Event { session: u64, event: Event },
    Refused { id: u64, error: String },
    Exited { detail: String },
}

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
        #[serde(default)]
        cancelled: bool,
    },
    Warning {
        message: String,
        #[serde(default)]
        reconnected: bool,
    },
    Error {
        message: String,
        #[serde(default)]
        reason: Option<Reason>,
    },
    Stopped {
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

pub struct DeviceProcess {
    program: Program,
    shared: Arc<Shared>,
    reply: Duration,
    patience: Duration,
}

enum Program {
    Command(fn() -> Command),
    #[cfg(test)]
    Recorder(Mutex<Vec<Value>>),
}

struct Shared {
    state: Mutex<State>,
    ended: Condvar,
    sink: Box<dyn Fn(DeviceMessage) + Send + Sync>,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    last_id: u64,
    closed: bool,
}

struct Running {
    child: Child,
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
    pub fn new(sink: impl Fn(DeviceMessage) + Send + Sync + 'static) -> Self {
        Self::with_command(Self::own_command, sink)
    }

    pub fn one_shot() -> Self {
        let command = || {
            let mut command = Self::own_command();
            command.arg("--one-shot");
            command
        };
        Self::with_command(command, |_| {})
    }

    pub fn with_command(
        command: fn() -> Command,
        sink: impl Fn(DeviceMessage) + Send + Sync + 'static,
    ) -> Self {
        Self::with_program(Program::Command(command), sink)
    }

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
                sink: Box::new(sink),
            }),
            reply: REPLY,
            patience: PATIENCE,
        }
    }

    #[cfg(test)]
    pub fn sent(&self) -> Vec<Value> {
        match &self.program {
            Program::Recorder(sent) => std::mem::take(&mut sent.lock().unwrap()),
            Program::Command(_) => Vec::new(),
        }
    }

    fn own_command() -> Command {
        use std::os::unix::process::CommandExt;
        // Unlike `current_exe`, it works after an update has replaced the file.
        let mut command = Command::new("/proc/self/exe");
        command.arg0("mx4-linux").arg("device");
        command
    }

    pub fn request(&self, request: Value) -> Result<Value> {
        let (sender, reply) = mpsc::channel();
        let mut state = self.replaceable();
        self.start(&mut state)?;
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

    pub fn serves(&self, id: u64) -> bool {
        self.shared.state().serves(id)
    }

    pub fn report(&self, message: DeviceMessage) {
        (self.shared.sink)(message);
    }

    pub fn terminate(&self) {
        self.signal("terminate", libc::SIGTERM);
    }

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

    pub fn shutdown(&self) {
        let mut state = self.shared.state();
        state.closed = true;
        state.end(None);
    }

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

impl Drop for DeviceProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, output: ChildStdout, diagnosis: &Receiver<String>) {
        let mut output = BufReader::new(output);
        let mut valid = true;
        let mut line = Vec::new();
        while read_line(&mut output, MAX_LINE, &mut line) {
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
                // Under the lock, so that no message of a next process comes first.
                (self.sink)(DeviceMessage::Exited { detail });
                self.ended.notify_all();
                return;
            }
            drop(state);
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn pass_on(&self, line: &[u8]) -> Option<()> {
        let message: Value = serde_json::from_slice(line).ok()?;
        if message["type"] == "motion" {
            return Some(());
        }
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
                let _ = reply.send(error.map_or(Ok(message), |error| Err(anyhow!(error))));
            }
            (None, Some(error)) => (self.sink)(DeviceMessage::Refused { id, error }),
            (None, None) => {}
        }
        Some(())
    }
}

fn read_line(input: &mut impl BufRead, limit: u64, line: &mut Vec<u8>) -> bool {
    line.clear();
    let read = input.take(limit).read_until(b'\n', line);
    read.is_ok_and(|length| length > 0)
}

fn copy_errors(errors: ChildStderr, diagnosis: &Sender<String>) {
    let mut errors = BufReader::new(errors);
    let mut last = VecDeque::new();
    let mut line = Vec::new();
    while read_line(&mut errors, 65536, &mut line) {
        let text = String::from_utf8_lossy(&line);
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
            echo '{"type":"motion","session":1,"dx":1,"dy":0}'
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
        let (mut process, messages) = device!("trap '' TERM; while :; do sleep 0.02; done");
        process.reply = Duration::from_millis(100);
        for _ in 0..2 {
            let error = process.request(json!({"op": "scan"})).unwrap_err();
            assert!(error.to_string().contains("within 90 seconds"), "{error}");
        }
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));
        assert_eq!(messages.recv_timeout(LIMIT), Ok(exited("")));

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

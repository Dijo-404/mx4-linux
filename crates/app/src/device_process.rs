//! The client side of `mx4-linux device`, the only process that opens the mouse.
//!
//! One child serves both the blocking requests of a worker thread and the listening session of the
//! main thread. It starts with the first request, and again after it has died.

#![allow(dead_code, unused_variables, reason = "skeleton")]

use std::process::Command;
use std::sync::Arc;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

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
    sink: Sink,
}

enum Program {
    Command(fn() -> Command),
    /// Accepts every request without a process, for tests of the session and the controller.
    #[cfg(test)]
    Recorder(std::sync::Mutex<Vec<Value>>),
}

impl DeviceProcess {
    /// `sink` is called on a reading thread: it may only queue the message.
    pub fn new(sink: impl Fn(DeviceMessage) + Send + Sync + 'static) -> Self {
        Self::with_command(Self::own_command, sink)
    }

    /// With another program in place of the device, for tests.
    pub fn with_command(
        command: fn() -> Command,
        sink: impl Fn(DeviceMessage) + Send + Sync + 'static,
    ) -> Self {
        Self {
            program: Program::Command(command),
            sink: Arc::new(sink),
        }
    }

    /// Without a process: [`Self::send`] only records, and the test answers with messages.
    #[cfg(test)]
    pub fn recorder(sink: impl Fn(DeviceMessage) + Send + Sync + 'static) -> Self {
        Self {
            program: Program::Recorder(Default::default()),
            sink: Arc::new(sink),
        }
    }

    /// The requests sent to a [`Self::recorder`] since the last call.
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
        todo!("agent runtime: port Backend.request")
    }

    /// Send a request without waiting and return its ID. The reply comes as a message only if it
    /// is a refusal.
    pub fn send(&self, request: Value) -> Result<u64> {
        #[cfg(test)]
        if let Program::Recorder(sent) = &self.program {
            static ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            sent.lock().unwrap().push(request);
            return Ok(ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        }
        todo!("agent runtime")
    }

    /// Queue a message as if the device had sent it.
    pub fn report(&self, message: DeviceMessage) {
        (self.sink)(message);
    }

    /// SIGTERM: the device restores the buttons and exits.
    pub fn terminate(&self) {
        todo!("agent runtime")
    }

    /// SIGKILL, for a device that hangs in a request to the mouse.
    pub fn kill(&self) {
        todo!("agent runtime")
    }

    /// Close its input, which makes it restore the buttons and exit, and start no new one.
    pub fn shutdown(&self) {
        crate::not_ported("DeviceProcess::shutdown");
    }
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
}

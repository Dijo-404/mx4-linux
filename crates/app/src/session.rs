//! The opt-in listening session: diverted buttons, haptic pulses and their restoration.
//!
//! It lives on the main thread. Its state changes only in its own functions and when the
//! controller passes it a message, so it always matches the events the controller has handled.

use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use mx4_core::config::Config;
use serde_json::{Value, json};

use crate::device_process::{DeviceMessage, DeviceProcess, Event};
use crate::timer::{self, Timer};

/// What the mouse has to report for a configuration. Everything else stays on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reporting {
    /// Sorted.
    pub controls: Vec<u16>,
    pub ring_button: Option<u16>,
    pub raw_xy: bool,
}

impl Reporting {
    pub fn of(config: &Config) -> Self {
        let ring_button = config.ring_button;
        let mut controls: Vec<_> = config
            .button_bindings
            .keys()
            .copied()
            .chain(ring_button)
            .collect();
        controls.sort_unstable();
        controls.dedup();
        Self {
            controls,
            ring_button,
            raw_xy: ring_button.is_some(),
        }
    }

    fn request(&self, op: &str) -> Value {
        json!({
            "op": op,
            "controls": self.controls,
            "ring_button": self.ring_button,
            "raw_xy": self.raw_xy,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Off,
    Starting,
    Ready,
    Stopping,
}

pub struct Session {
    process: Arc<DeviceProcess>,
    phase: Cell<Phase>,
    /// The ID of the latest `listen` request, 0 before the first.
    id: Cell<u64>,
    device_id: RefCell<String>,
    restored: Cell<Option<bool>>,
    config_id: Cell<u64>,
    /// The last unforced pulse.
    pulsed_at: Cell<Option<Instant>>,
    /// Escalates a stop that the device does not answer: SIGTERM, then SIGKILL.
    impatience: Timer,
    /// It came to SIGTERM, so the session ends with the process and not before.
    terminated: Rc<Cell<bool>>,
}

impl Session {
    pub fn new(process: Arc<DeviceProcess>) -> Self {
        Self {
            process,
            phase: Cell::default(),
            id: Cell::default(),
            device_id: RefCell::default(),
            restored: Cell::default(),
            config_id: Cell::default(),
            pulsed_at: Cell::default(),
            impatience: Timer::default(),
            terminated: Rc::default(),
        }
    }

    /// From `start` until the device confirmed the end, including while stopping.
    pub fn running(&self) -> bool {
        self.phase.get() != Phase::Off
    }

    /// The buttons are diverted and events count.
    pub fn ready(&self) -> bool {
        self.phase.get() == Phase::Ready
    }

    pub fn stopping(&self) -> bool {
        self.phase.get() == Phase::Stopping
    }

    /// Whether a session was started at all (`process is not None` in 0.2).
    pub fn used(&self) -> bool {
        self.id.get() != 0
    }

    pub fn id(&self) -> u64 {
        self.id.get()
    }

    pub fn device_id(&self) -> String {
        self.device_id.borrow().clone()
    }

    /// The outcome of the last session that ended.
    pub fn restored(&self) -> Option<bool> {
        self.restored.get()
    }

    /// Send the `listen` request for this mouse; the `ready` event follows.
    pub fn start(&self, device_id: &str, config: &Config, identity: &str) -> Result<()> {
        ensure!(!self.running(), "Mouse integration is already running.");
        let mut request = Reporting::of(config).request("listen");
        request["device_id"] = device_id.into();
        request["expected_stable_id"] = identity.into();
        self.id.set(self.process.send(request)?);
        self.phase.set(Phase::Starting);
        self.device_id.replace(device_id.to_owned());
        self.restored.set(None);
        self.config_id.set(0);
        self.pulsed_at.set(None);
        self.terminated.set(false);
        Ok(())
    }

    /// Request another control set. A `configured` event with the returned number confirms it.
    pub fn configure(&self, config: &Config) -> Option<u64> {
        if !self.ready() {
            return None;
        }
        let config_id = self.config_id.get() + 1;
        self.config_id.set(config_id);
        let mut request = Reporting::of(config).request("configure");
        request["config_id"] = config_id.into();
        if self.process.send(request).is_err() {
            self.stop();
            return None;
        }
        Some(config_id)
    }

    /// Send a pulse; only repeated unforced (hover) pulses throttle each other.
    pub fn feedback(&self, waveform: u8, force: bool) {
        if !self.ready() {
            return;
        }
        if !force {
            let now = timer::now();
            let last = self.pulsed_at.get();
            if last.is_some_and(|last| now - last < Duration::from_millis(75)) {
                return;
            }
            self.pulsed_at.set(Some(now));
        }
        // A dead process reports its end itself.
        let _ = self
            .process
            .send(json!({"op": "haptic", "waveform": waveform}));
    }

    /// Ask for restoration. `stopped` follows, after 30 seconds at the latest.
    pub fn stop(&self) {
        if !self.running() || self.stopping() {
            return;
        }
        self.phase.set(Phase::Stopping);
        // A dead process reports its end itself.
        let _ = self.process.send(json!({"op": "stop"}));
        let (process, terminated) = (self.process.clone(), self.terminated.clone());
        let session = self.id.get();
        let mut waited = 0;
        self.impatience.repeat(Duration::from_secs(10), move || {
            waited += 10;
            match waited {
                20 => {
                    terminated.set(true);
                    process.terminate();
                }
                30 => {
                    process.report(DeviceMessage::Event {
                        session,
                        event: Event::Error {
                            message: "The mouse listener is still restoring device reporting \
                                      after 30 seconds. Reconnect the mouse or receiver if its \
                                      buttons remain unavailable."
                                .to_owned(),
                            reason: None,
                        },
                    });
                    // A wedged request ignores SIGTERM. Its journal survives a kill, so the next
                    // reconnect recovers the mouse before starting again.
                    process.kill();
                    return ControlFlow::Break(());
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
    }

    /// Follow a message and return the events that the controller has to handle, in order.
    ///
    /// Events of an earlier session are dropped. A refused `listen` and a process that ends without
    /// a `stopped` event give `Error` and `Stopped { restored: None }`; the error is left out if
    /// the session was stopping anyway.
    pub fn receive(&self, message: DeviceMessage) -> Vec<Event> {
        if !self.running() {
            return Vec::new();
        }
        match message {
            DeviceMessage::Event { session, event } if session == self.id() => match event {
                Event::Ready if self.stopping() => Vec::new(),
                Event::Ready => {
                    self.phase.set(Phase::Ready);
                    vec![event]
                }
                Event::Stopped { restored } => {
                    self.restored.set(restored);
                    if self.terminated.get() {
                        // The next session needs a new process, and this one still has to end.
                        return Vec::new();
                    }
                    self.end(None)
                }
                event => vec![event],
            },
            DeviceMessage::Refused { id, error } if id == self.id() => self.end(Some(error)),
            // Otherwise it was an earlier process.
            DeviceMessage::Exited { detail } if !self.process.serves(self.id()) => {
                let error = format!("Mouse listener exited unexpectedly. {detail}");
                self.end((!self.stopping()).then_some(error))
            }
            _ => Vec::new(),
        }
    }

    fn end(&self, error: Option<String>) -> Vec<Event> {
        self.phase.set(Phase::Off);
        self.impatience.cancel();
        let error = error.map(|message| Event::Error {
            message,
            reason: None,
        });
        let restored = self.restored.get();
        error
            .into_iter()
            .chain([Event::Stopped { restored }])
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::virtual_time::VirtualTime;
    use std::sync::Mutex;

    const MOUSE: &str = "unit:a1b2c3d4";

    struct Test {
        session: Session,
        process: Arc<DeviceProcess>,
        /// What was reported in place of the device.
        reported: Arc<Mutex<Vec<DeviceMessage>>>,
        time: VirtualTime,
    }

    impl Test {
        fn new() -> Self {
            let reported = Arc::new(Mutex::new(Vec::new()));
            let sink = reported.clone();
            let process = Arc::new(DeviceProcess::recorder(move |message| {
                sink.lock().unwrap().push(message);
            }));
            Self {
                session: Session::new(process.clone()),
                process,
                reported,
                time: VirtualTime::new(),
            }
        }

        fn started() -> Self {
            let test = Self::new();
            test.session.start("mouse", &config(&[]), MOUSE).unwrap();
            test
        }

        fn ready() -> Self {
            let test = Self::started();
            assert_eq!(test.event(Event::Ready), [Event::Ready]);
            test.process.sent();
            test
        }

        fn event(&self, event: Event) -> Vec<Event> {
            let session = self.session.id();
            self.session
                .receive(DeviceMessage::Event { session, event })
        }

        fn exit(&self) -> Vec<Event> {
            let detail = "receiver vanished".to_owned();
            self.session.receive(DeviceMessage::Exited { detail })
        }
    }

    /// The default ring button with these bindings.
    fn config(bindings: &[u16]) -> Config {
        let mut config = mx4_core::config::default_config();
        config.button_bindings = bindings
            .iter()
            .map(|cid| (*cid, "copy".to_owned()))
            .collect();
        config
    }

    fn error(message: &str) -> Event {
        Event::Error {
            message: message.to_owned(),
            reason: None,
        }
    }

    fn stopped(restored: Option<bool>) -> Event {
        Event::Stopped { restored }
    }

    #[test]
    fn only_real_assignments_are_requested_and_raw_motion_only_for_the_ring() {
        for (ring, bindings, controls) in [
            (Some(416), &[86, 83][..], json!([83, 86, 416])),
            (Some(416), &[416], json!([416])),
            (None, &[], json!([])),
            (None, &[416, 82], json!([82, 416])),
        ] {
            let test = Test::new();
            let mut config = config(bindings);
            config.ring_button = ring;
            test.session.start("selected", &config, MOUSE).unwrap();
            assert!(test.session.running() && !test.session.ready());
            let error = test.session.start("other", &config, MOUSE).unwrap_err();
            assert_eq!(error.to_string(), "Mouse integration is already running.");
            test.event(Event::Ready);
            assert_eq!(test.session.configure(&config), Some(1));
            let raw = ring.is_some();
            assert_eq!(
                test.process.sent(),
                [
                    json!({"op": "listen", "device_id": "selected", "expected_stable_id": MOUSE,
                        "controls": controls, "ring_button": ring, "raw_xy": raw}),
                    json!({"op": "configure", "config_id": 1,
                        "controls": controls, "ring_button": ring, "raw_xy": raw}),
                ]
            );
        }
    }

    #[test]
    fn a_session_is_configured_only_while_it_is_ready() {
        let test = Test::started();
        assert_eq!(test.session.configure(&config(&[])), None);
        test.event(Event::Ready);
        assert_eq!(test.session.configure(&config(&[82])), Some(1));
        assert_eq!(test.session.configure(&config(&[83])), Some(2));
        test.session.stop();
        assert_eq!(test.session.configure(&config(&[])), None);
        test.event(stopped(Some(true)));
        test.session.start("mouse", &config(&[]), MOUSE).unwrap();
        test.event(Event::Ready);
        assert_eq!(test.session.configure(&config(&[])), Some(1));
    }

    #[test]
    fn hover_pulses_throttle_each_other_and_nothing_else() {
        let test = Test::started();
        test.session.feedback(9, true);
        test.event(Event::Ready);
        test.process.sent();
        test.session.feedback(1, false);
        test.session.feedback(2, false);
        test.session.feedback(7, true);
        test.time.advance(Duration::from_millis(75));
        test.session.feedback(8, true);
        test.session.feedback(3, false);
        test.session.stop();
        test.session.feedback(4, false);
        test.session.feedback(4, true);
        let sent = test.process.sent();
        let waveforms: Vec<_> = sent.iter().map(|item| item["waveform"].as_u64()).collect();
        assert_eq!(waveforms, [Some(1), Some(7), Some(8), Some(3), None]);
        assert_eq!(sent[4], json!({"op": "stop"}));
    }

    #[test]
    fn a_stop_is_sent_once_and_ends_with_the_outcome_of_this_session() {
        for restored in [Some(true), Some(false), None] {
            let test = Test::ready();
            test.session.stop();
            test.session.stop();
            assert_eq!(test.process.sent(), [json!({"op": "stop"})]);
            assert!(test.session.running() && test.session.stopping() && !test.session.ready());
            assert_eq!(test.event(stopped(restored)), [stopped(restored)]);
            assert!(!test.session.running() && !test.session.stopping());
            assert_eq!(test.session.restored(), restored);
            assert_eq!(test.event(stopped(restored)), []);
            // Nothing escalates any more, and a new session knows no outcome.
            test.time.advance(Duration::from_secs(60));
            test.session.start("mouse", &config(&[]), MOUSE).unwrap();
            assert_eq!(test.session.restored(), None);
            assert_eq!(test.process.sent().len(), 1);
        }
    }

    #[test]
    fn a_hung_stop_is_terminated_then_reported_and_killed() {
        let test = Test::ready();
        test.session.stop();
        test.process.sent();
        test.time.advance(Duration::from_secs(19));
        assert_eq!(test.process.sent(), [] as [Value; 0]);
        test.time.advance(Duration::from_secs(1));
        assert_eq!(test.process.sent(), [json!({"signal": "terminate"})]);
        test.time.advance(Duration::from_secs(9));
        assert!(test.reported.lock().unwrap().is_empty());
        test.time.advance(Duration::from_secs(1));
        assert_eq!(test.process.sent(), [json!({"signal": "kill"})]);
        let reported = test.reported.lock().unwrap().remove(0);
        let events = test.session.receive(reported);
        assert!(
            matches!(&events[..], [Event::Error { message, .. }] if message.contains("30 seconds"))
        );
        assert!(test.session.stopping());
        assert_eq!(test.exit(), [stopped(None)]);
        assert!(!test.session.running());
    }

    #[test]
    fn a_terminated_session_ends_with_its_process() {
        let test = Test::ready();
        test.session.stop();
        test.time.advance(Duration::from_secs(20));
        assert_eq!(test.event(stopped(Some(true))), []);
        assert!(test.session.stopping());
        assert_eq!(test.exit(), [stopped(Some(true))]);
        assert_eq!(test.session.restored(), Some(true));
    }

    #[test]
    fn a_refusal_and_an_unexpected_end_become_an_error_and_a_stop() {
        let test = Test::started();
        let refused = |id| DeviceMessage::Refused {
            id,
            error: "No".to_owned(),
        };
        assert_eq!(test.session.receive(refused(test.session.id() + 1)), []);
        assert_eq!(
            test.session.receive(refused(test.session.id())),
            [error("No"), stopped(None)]
        );
        assert!(test.session.used() && !test.session.running());

        let test = Test::ready();
        assert_eq!(
            test.exit(),
            [
                error("Mouse listener exited unexpectedly. receiver vanished"),
                stopped(None)
            ]
        );
        assert_eq!(test.exit(), []);
        assert!(!test.session.ready() && !test.session.running());
    }

    #[test]
    fn events_of_an_earlier_session_are_dropped() {
        let test = Test::ready();
        let old = test.session.id();
        test.session.stop();
        test.event(stopped(Some(true)));
        test.session.start("new", &config(&[]), MOUSE).unwrap();
        for event in [Event::Ready, error("stale"), stopped(None)] {
            let message = DeviceMessage::Event {
                session: old,
                event,
            };
            assert_eq!(test.session.receive(message), []);
        }
        assert!(test.session.running() && !test.session.ready());
        assert_eq!(test.session.device_id(), "new");
        // A late `ready` does not revive a session that is stopping.
        test.session.stop();
        assert_eq!(test.event(Event::Ready), []);
        assert!(!test.session.ready());
    }
}

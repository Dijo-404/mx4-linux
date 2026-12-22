//! The opt-in listening session: diverted buttons, haptic pulses and their restoration.
//!
//! It lives on the main thread. Its state changes only in its own functions and when the
//! controller passes it a message, so it always matches the events the controller has handled.

#![allow(dead_code, unused_variables, reason = "skeleton")]

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use mx4_core::config::Config;

use crate::device_process::{DeviceMessage, DeviceProcess, Event};
use crate::timer::Timer;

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
        todo!("agent runtime")
    }

    /// Request another control set. A `configured` event with the returned number confirms it.
    pub fn configure(&self, config: &Config) -> Option<u64> {
        todo!("agent runtime")
    }

    /// Send a pulse; only repeated unforced (hover) pulses throttle each other.
    pub fn feedback(&self, waveform: u8, force: bool) {
        todo!("agent runtime")
    }

    /// Ask for restoration. `stopped` follows, after 30 seconds at the latest.
    pub fn stop(&self) {
        if self.running() && !self.stopping() {
            todo!("agent runtime: port _stop_process with timer.rs instead of a thread")
        }
    }

    /// Follow a message and return the events that the controller has to handle, in order.
    ///
    /// Events of an earlier session are dropped. A refused `listen` and a process that ends without
    /// a `stopped` event give `Error` and `Stopped { restored: None }`.
    pub fn receive(&self, message: DeviceMessage) -> Vec<Event> {
        todo!("agent runtime: port the reader thread of EventSession.start")
    }
}

//! Mouse integration: enable, disable, the saved intent, reconnecting and confirmed stops.

use std::cell::{Cell, RefCell};

use crate::backend::Scan;
use crate::background::{Epoch, Flag};
use crate::timer::Timer;

use super::Controller;

/// Gets the outcome of a stop: `Some(true)` only if the original buttons are confirmed.
pub type Waiter = Box<dyn FnOnce(Option<bool>)>;

/// The result of a reconnect job.
pub struct Reconnected {
    /// The scan after recovery, or the first one if the mouse is not there.
    pub scan: Scan,
    /// Why remembered settings were not applied. The listener starts anyway.
    pub replay_error: Option<String>,
}

#[derive(Default)]
pub(super) struct Integration {
    /// The user wants it, also while the mouse is away. Changes together with `intent`.
    requested: Cell<bool>,
    /// The unit it was requested for.
    target: RefCell<Option<String>>,
    /// Renewed by every explicit change of what the user wants (`_intent_generation`): a renewed
    /// flag cancels a reconnect job and the resumption after a hardware job.
    intent: Epoch,
    /// A hardware job of the window has stopped the listener and will resume it.
    paused: Cell<bool>,
    /// From `start` until its Niri query has answered.
    starting: Cell<bool>,
    restoration_confirmed: Cell<Option<bool>>,
    /// Another application owns the buttons; only an explicit Enable or Recover may continue.
    reacquire_blocked: Cell<bool>,
    reconnect: Timer,
    attempt: Cell<usize>,
    reconnect_busy: Cell<bool>,
    /// With an ID, so that the 31 second timeout finds its own.
    waiters: RefCell<Vec<(u64, Waiter)>>,
}

impl Controller {
    /// Running, starting, or requested while waiting for the mouse.
    pub fn integration_active(&self) -> bool {
        self.session.running() || self.starting() || self.requested()
    }

    pub fn requested(&self) -> bool {
        self.integration.requested.get()
    }

    pub fn starting(&self) -> bool {
        self.integration.starting.get()
    }

    pub fn target_identity(&self) -> Option<String> {
        self.integration.target.borrow().clone()
    }

    /// Set as soon as the user changes what they want.
    pub fn intent(&self) -> Flag {
        self.integration.intent.flag()
    }

    pub fn restoration_confirmed(&self) -> Option<bool> {
        self.integration.restoration_confirmed.get()
    }

    pub fn reacquire_blocked(&self) -> bool {
        self.integration.reacquire_blocked.get()
    }

    /// A reconnect job is queued or running in the window.
    pub fn reconnect_busy(&self) -> bool {
        self.integration.reconnect_busy.get()
    }

    /// A reconnect is waiting for its next attempt.
    pub fn reconnect_scheduled(&self) -> bool {
        self.integration.reconnect.is_set()
    }

    /// The window recovered the buttons itself.
    pub fn recovered(&self) {
        self.integration.restoration_confirmed.set(Some(true));
        self.integration.reacquire_blocked.set(false);
    }

    /// Hold back reconnects while a hardware job of the window needs a stopped listener.
    pub fn set_paused(&self, paused: bool) {
        self.integration.paused.set(paused);
    }

    /// The window cancelled the reconnect job; its completion will not come.
    pub fn reconnect_cancelled(&self) {
        self.integration.reconnect_busy.set(false);
    }

    /// Enable for the selected mouse, or resume (`automatic`) for the requested one.
    pub fn start(&self, automatic: bool) {
        crate::not_ported("Controller::start");
    }

    /// The user's Disable, which is remembered for the next login; other stops are not.
    pub fn disable(&self) {
        crate::not_ported("Controller::disable");
    }

    /// Stop the listener, the ring and the running action. With `preserve_intent` the integration
    /// stays requested, and the caller resumes it.
    pub fn stop(&self, preserve_intent: bool) {
        crate::not_ported("Controller::stop");
    }

    /// [`Self::stop`], then call back with the outcome, at the latest after 31 seconds.
    ///
    /// Without a running listener the callback runs before this returns.
    pub fn wait_stopped(&self, preserve_intent: bool, stopped: Waiter) {
        self.stop(preserve_intent);
        if self.session.running() {
            todo!("agent controller: wait_stopped");
        }
        let unused = !self.session.used() || self.restoration_confirmed() == Some(true);
        stopped(if unused {
            Some(true)
        } else {
            self.session.restored()
        });
    }

    /// Resume the integration of the last login. Returns whether there was one.
    pub fn restore_intent(&self) -> bool {
        crate::not_ported("Controller::restore_intent");
        false
    }

    /// A device node changed, so the requested mouse may be back: do not wait for the backoff.
    /// Returns whether a reconnect started, which then scans by itself.
    pub fn reconnect_now(&self) -> bool {
        crate::not_ported("Controller::reconnect_now");
        false
    }

    /// Try to reconnect after the next backoff delay, unless nothing is requested. `replay` is
    /// false after the user cancelled a replay of remembered settings.
    pub fn schedule_reconnect(&self, replay: bool) {
        crate::not_ported("Controller::schedule_reconnect");
    }

    /// `desktop.json` is broken: poll the file, not the mouse, before reconnecting.
    pub(super) fn await_config(&self) {
        todo!("agent controller: _await_config")
    }

    /// One attempt: scan, recover, replay, scan again, start.
    pub(super) fn reconnect(&self, intent: &Flag, replay: bool) {
        todo!("agent controller: _reconnect")
    }
}

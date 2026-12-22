//! Mouse integration: enable, disable, the saved intent, reconnecting and confirmed stops.

use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use gtk::glib;
use mx4_core::niri::FocusedWindow;
use mx4_core::profiles::{read_integration_intent, save_integration_intent};

use crate::backend::{Backend, Device, Scan};
use crate::background::{Epoch, Flag, Token};
use crate::timer::{self, Timer};

use super::Controller;

/// Seconds before a reconnect, by the number of attempts so far. The first cover a quick wake; a
/// changed device node does not wait at all, see [`Controller::reconnect_now`].
const RECONNECT_DELAYS: [u64; 6] = [1, 2, 3, 5, 10, 30];
/// A little longer than a session takes to give up on a stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(31);

/// Gets the outcome of a stop: `Some(true)` only if the original buttons are confirmed.
pub type Waiter = Box<dyn FnOnce(Option<bool>)>;

/// The result of a reconnect job.
#[derive(Debug)]
pub struct Reconnected {
    /// The scan after recovery, or the first one if the mouse is not there.
    pub scan: Scan,
    /// Why remembered settings were not applied. The listener starts anyway.
    pub replay_error: Option<String>,
}

#[derive(Default)]
pub(super) struct Integration {
    /// The user wants it, also while the mouse is away. Changes together with `intent`.
    pub requested: Cell<bool>,
    /// The unit it was requested for.
    pub target: RefCell<Option<String>>,
    /// Renewed by every explicit change of what the user wants (`_intent_generation`): a renewed
    /// flag cancels a reconnect job and the resumption after a hardware job.
    pub intent: Epoch,
    /// A hardware job of the window has stopped the listener and will resume it.
    pub paused: Cell<bool>,
    /// From `start` until its Niri query has answered.
    pub starting: Cell<bool>,
    pub restoration_confirmed: Cell<Option<bool>>,
    /// Another application owns the buttons; only an explicit Enable or Recover may continue.
    pub reacquire_blocked: Cell<bool>,
    pub reconnect: Timer,
    pub attempt: Cell<usize>,
    pub reconnect_busy: Cell<bool>,
    /// With an ID, so that the 31 second timeout finds its own.
    pub waiters: RefCell<Vec<(u64, Waiter)>>,
    pub waiter_id: Token,
    /// What went wrong before the listener started. It is shown again with the news that the
    /// listener runs, which would otherwise replace it within a moment.
    pub note: RefCell<Option<String>>,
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

    pub(super) fn set_starting(&self, starting: bool) {
        self.integration.starting.set(starting);
    }

    pub(super) fn take_note(&self) -> Option<String> {
        self.integration.note.take()
    }

    /// The user, or a conflict, changed whether the integration is wanted.
    pub(super) fn want(&self, requested: bool) {
        self.integration.requested.set(requested);
        self.integration.intent.renew();
        self.integration.reconnect.cancel();
        self.integration.note.take();
    }

    /// Another application took the buttons. Only an explicit Enable may take them back, now or
    /// after the next login.
    pub(super) fn give_way(&self) -> Result<()> {
        self.integration.reacquire_blocked.set(true);
        self.want(false);
        self.save_intent(false)
    }

    /// The listener runs: the next loss of the mouse starts with short delays again.
    pub(super) fn connected(&self) {
        self.integration.reconnect.cancel();
        self.integration.attempt.set(0);
    }

    /// Remember only an explicit Enable or Disable, for the next login.
    fn save_intent(&self, enabled: bool) -> Result<()> {
        let target = self.target_identity();
        save_integration_intent(&self.intent_path, enabled, target.as_deref()).map_err(|error| {
            anyhow!("Cannot remember mouse integration for the next login: {error}")
        })
    }

    /// Enable for the selected mouse, or resume (`automatic`) for the requested one.
    pub fn start(&self, automatic: bool) {
        if self.demo {
            self.notify("Preview mode does not access mouse buttons. Use Preview ring.");
            return;
        }
        let Some(host) = self.host() else { return };
        let not_now = |message: &str| {
            self.notify(message);
            if automatic {
                self.schedule_reconnect(true);
            }
        };
        if host.busy() {
            return not_now("Wait for the device operation to finish.");
        }
        if self.starting() || self.session.running() {
            self.notify("Mouse integration is already starting or running.");
            return;
        }
        let unreadable = self.config().is_none();
        self.reload_config();
        if let Some(error) = self.error() {
            self.notify(error);
            if automatic {
                self.await_config();
            }
            return;
        }
        if unreadable {
            self.config_became_readable();
        }
        let Some(device) = host.current().filter(|device| device.unit.online) else {
            return not_now("Wake and refresh the mouse before enabling integration.");
        };
        let identity = device.identity().filter(|id| !id.starts_with("demo:"));
        let Some(identity) = identity.map(str::to_owned) else {
            return not_now(
                "Wake and refresh this mouse to read its identity before enabling integration.",
            );
        };
        if automatic {
            let requested = self.requested() && self.target_identity().as_ref() == Some(&identity);
            if self.reacquire_blocked() || !requested {
                return;
            }
        } else {
            self.integration.reacquire_blocked.set(false);
            // An explicit Enable supersedes a pause that a device job left behind.
            self.integration.paused.set(false);
            host.allow_replay();
            self.want(true);
            self.integration.target.replace(Some(identity.clone()));
            self.integration.attempt.set(0);
            if let Err(error) = self.save_intent(true) {
                self.integration.note.replace(Some(error.to_string()));
            }
        }
        self.set_starting(true);
        let token = self.focus.token.renew();
        self.notify("Reading active application before enabling mouse integration…");
        let niri = self.executor.niri.clone();
        let focused = glib::clone!(
            #[weak(rename_to = controller)]
            self,
            move |window: Result<_>| {
                if !controller.closed.get() && token == controller.focus.token.get() {
                    controller.set_starting(false);
                    let started = window
                        .and_then(|window| controller.begin(window, &device.unit.id, &identity));
                    if let Err(error) = started {
                        controller.notify(error.to_string());
                        controller.schedule_reconnect(true);
                    }
                }
            }
        );
        self.worker.run(move || Ok(niri.focused_window()), focused);
    }

    /// Start listening with the assignments of the focused window.
    fn begin(&self, window: Option<FocusedWindow>, id: &str, identity: &str) -> Result<()> {
        // The integration stays requested: the reconnect waits for a device job of the window and
        // verifies this unit again.
        let same = |device: &Device| {
            device.unit.online && device.unit.id == id && device.identity() == Some(identity)
        };
        let host = self.host().filter(|host| !host.busy());
        ensure!(
            host.and_then(|host| host.current())
                .is_some_and(|device| same(&device)),
            "The mouse was busy or changed; retrying mouse integration…"
        );
        self.focus.context.replace(window);
        let config = self.resolved()?;
        self.effective.replace(Some(config.clone()));
        self.focus.pending.take();
        self.focus.active_revision.set(self.focus.revision.renew());
        self.focus.available.set(None);
        self.focus.attempt.set(0);
        self.integration.restoration_confirmed.set(None);
        self.session.start(id, &config, identity)?;
        self.observe_focus();
        self.notify("Enabling configured mouse assignments…");
        Ok(())
    }

    /// The user's Disable, which is remembered for the next login; other stops are not.
    pub fn disable(&self) {
        self.stop(false);
        // Last, so that its message is not replaced.
        if let Err(error) = self.save_intent(false) {
            self.notify(error.to_string());
        }
    }

    /// Stop the listener, the ring and the running action. With `preserve_intent` the integration
    /// stays requested, and the caller resumes it.
    pub fn stop(&self, preserve_intent: bool) {
        let active = self.integration_active();
        if !preserve_intent {
            self.integration.paused.set(false);
            self.want(false);
        }
        self.abandon_input();
        self.stop_context();
        if self.session.running() {
            self.session.stop();
            self.notify("Restoring the mouse's previous button behavior…");
        } else if active && !preserve_intent {
            // No listener will report its end, so say so here.
            if self.session.used() && self.restoration_confirmed() != Some(true) {
                self.notify("Mouse integration disabled; previous button behavior was not confirmed. Wake/reconnect this mouse and retry recovery.");
            } else {
                let error = self.error();
                self.notify(error.unwrap_or_else(|| "Mouse integration disabled.".to_owned()));
            }
        }
    }

    /// [`Self::stop`], then call back with the outcome, at the latest after 31 seconds.
    ///
    /// Without a running listener the callback runs before this returns.
    pub fn wait_stopped(&self, preserve_intent: bool, stopped: Waiter) {
        self.stop(preserve_intent);
        if !self.session.running() {
            let unused = !self.session.used() || self.restoration_confirmed() == Some(true);
            stopped(if unused {
                Some(true)
            } else {
                self.session.restored()
            });
            return;
        }
        let id = self.integration.waiter_id.renew();
        self.integration.waiters.borrow_mut().push((id, stopped));
        timer::after(
            STOP_TIMEOUT,
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || {
                    let late = {
                        let mut waiters = controller.integration.waiters.borrow_mut();
                        let position = waiters.iter().position(|(waiter, _)| *waiter == id);
                        position.map(|position| waiters.remove(position))
                    };
                    if let Some((_, stopped)) = late {
                        stopped(None);
                    }
                }
            ),
        );
    }

    /// The session ended with this outcome.
    pub(super) fn stopped(&self, restored: Option<bool>) {
        self.abandon_input();
        self.stop_context();
        // Before the message: the window shows both together.
        self.integration.restoration_confirmed.set(restored);
        self.notify(if restored == Some(true) {
            self.error().unwrap_or_else(|| {
                "Mouse integration disabled. Previous button behavior restored.".to_owned()
            })
        } else {
            "Mouse integration stopped; previous button behavior was not confirmed. Wake/reconnect this mouse and retry recovery.".to_owned()
        });
        for (_, stopped) in self.integration.waiters.take() {
            stopped(restored);
        }
        self.schedule_reconnect(true);
    }

    pub(super) fn forget_waiters(&self) {
        self.integration.waiters.take();
    }

    /// Resume the integration of the last login. Returns whether there was one.
    pub fn restore_intent(&self) -> bool {
        if self.demo || self.requested() {
            return false;
        }
        let Some(identity) = read_integration_intent(&self.intent_path) else {
            return false;
        };
        self.want(true);
        self.integration.target.replace(Some(identity));
        self.integration.attempt.set(0);
        if self.error().is_none() {
            self.notify("Waiting for the mouse to resume mouse integration…");
        }
        self.schedule_reconnect(true);
        true
    }

    /// Nothing but a missing mouse keeps the integration from resuming.
    fn may_reconnect(&self) -> bool {
        !self.closed.get()
            && self.requested()
            && !self.reacquire_blocked()
            && !self.integration.paused.get()
            && !self.reconnect_busy()
    }

    /// A device node changed, so the requested mouse may be back: do not wait for the backoff.
    /// Returns whether a reconnect started, which then scans by itself.
    pub fn reconnect_now(&self) -> bool {
        if !self.may_reconnect() || self.starting() || self.session.running() {
            return false;
        }
        self.integration.attempt.set(0);
        self.reconnect(&self.intent(), true);
        true
    }

    /// Try to reconnect after the next backoff delay, unless nothing is requested. `replay` is
    /// false after the user cancelled a replay of remembered settings.
    ///
    /// A mouse that disappeared could not confirm its cleanup, so the reconnect recovers the
    /// buttons of the same unit before it replays settings or starts to listen.
    pub fn schedule_reconnect(&self, replay: bool) {
        if self.may_reconnect() && !self.reconnect_scheduled() {
            let last = RECONNECT_DELAYS.len() - 1;
            let delay = RECONNECT_DELAYS[self.integration.attempt.get().min(last)];
            self.reconnect_after(Duration::from_secs(delay), self.intent(), replay);
        }
    }

    fn reconnect_after(&self, delay: Duration, intent: Flag, replay: bool) {
        self.integration.reconnect.start(
            delay,
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || controller.reconnect(&intent, replay)
            ),
        );
    }

    /// `desktop.json` is broken: poll the file, not the mouse, before reconnecting.
    fn await_config(&self) {
        if self.closed.get()
            || !self.requested()
            || self.reacquire_blocked()
            || self.reconnect_scheduled()
        {
            return;
        }
        let intent = self.intent();
        self.integration.reconnect.repeat(
            Duration::from_secs(5),
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                #[upgrade_or]
                ControlFlow::Break(()),
                move || {
                    if controller.store.read().is_err() {
                        return ControlFlow::Continue(());
                    }
                    controller.reconnect(&intent, true);
                    ControlFlow::Break(())
                }
            ),
        );
    }

    /// One attempt: scan, recover, replay, scan again, start.
    fn reconnect(&self, intent: &Flag, replay: bool) {
        self.integration.reconnect.cancel();
        let Some(host) = self.host().filter(|_| !intent.is_set()) else {
            return;
        };
        if self.session.running() && !self.session.stopping() {
            return;
        }
        if host.busy()
            || self.session.stopping()
            || self.starting()
            || self.integration.paused.get()
        {
            self.reconnect_after(Duration::from_millis(500), intent.clone(), replay);
            return;
        }
        let Some(identity) = self.target_identity() else {
            return;
        };
        self.integration
            .attempt
            .set(self.integration.attempt.get() + 1);
        self.integration.reconnect_busy.set(true);
        let work = {
            let (backend, identity, intent) = (host.backend(), identity.clone(), intent.clone());
            move || recover_and_replay(&backend, &identity, &intent, replay)
        };
        let intent = intent.clone();
        let done = glib::clone!(
            #[weak(rename_to = controller)]
            self,
            move |result: Result<_>| {
                controller.integration.reconnect_busy.set(false);
                if intent.is_set() {
                    return;
                }
                match result {
                    Ok(result) => controller.reconnected(result, &identity),
                    Err(error) => {
                        controller.notify(error.to_string());
                        controller.schedule_reconnect(replay);
                    }
                }
            }
        );
        host.reconnect_job(Box::new(work), Box::new(done));
    }

    fn reconnected(&self, result: Reconnected, identity: &str) {
        let Some(host) = self.host() else { return };
        let Reconnected { scan, replay_error } = result;
        let Some(device) = scan.online(identity).cloned() else {
            // A receiver, a mouse or its access came or went: drop stale rows. An unchanged scan
            // must not rebuild the page at every attempt.
            if !host.shows(&scan) {
                host.show_scan(scan, None);
            }
            self.notify("The same mouse is not awake yet.");
            self.schedule_reconnect(true);
            return;
        };
        host.show_scan(scan, Some(&device.unit.id));
        host.settings_replayed(&device);
        self.integration.restoration_confirmed.set(Some(true));
        self.start(true);
        if let Some(error) = replay_error {
            let note = format!("Remembered settings were not fully applied: {error}");
            self.integration.note.replace(Some(note.clone()));
            self.notify(note);
        }
    }
}

/// The work of a reconnect, on the worker of the window.
fn recover_and_replay(
    backend: &Backend,
    identity: &str,
    intent: &Flag,
    replay: bool,
) -> Result<Reconnected> {
    let wanted = || {
        ensure!(!intent.is_set(), "Reconnect cancelled");
        Ok(())
    };
    let scan = backend.scan()?;
    wanted()?;
    let Some(device) = scan.online(identity).map(|device| device.unit.clone()) else {
        return Ok(Reconnected {
            scan,
            replay_error: None,
        });
    };
    backend.recover(&device)?;
    wanted()?;
    // Remembered settings are optional: their failure must not keep the listener off.
    let replayed = if replay {
        backend.replay_remembered(&device, &|| intent.is_set())
    } else {
        Ok(0)
    };
    wanted()?;
    Ok(Reconnected {
        scan: backend.scan()?,
        replay_error: replayed.err().map(|error| error.to_string()),
    })
}

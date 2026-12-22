//! Messages from the device and from Niri, and the assignments for the focused application.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use gtk::glib;
use mx4_core::config::{BUTTON_IDS, Config, LocalStep, button_name};
use mx4_core::niri::{CONTEXT_UNAVAILABLE, ContextEvent, FocusObserver, FocusedWindow};

use crate::background::{Flag, Token};
use crate::device_process::{Event, Reason};
use crate::session::Reporting;
use crate::timer::{self, Timer};

use super::{Controller, Message, Request};

/// How long a press waits for the assignments that it was meant for.
const PRESS_WAITS: Duration = Duration::from_secs(2);
/// Seconds before a dead observer is started again, by the number of failures so far.
const RESTART_DELAYS: [u64; 5] = [1, 2, 5, 10, 30];

/// The focused application and which assignments the mouse has for it.
#[derive(Default)]
pub(super) struct Focus {
    /// The focused window, but never the ring's own.
    pub context: RefCell<Option<FocusedWindow>>,
    /// Whether Niri can be observed; `None` until the first event.
    pub available: Cell<Option<bool>>,
    pub observer: RefCell<Option<FocusObserver>>,
    /// Restarts a dead observer with a backoff.
    pub restart: Timer,
    pub attempt: Cell<usize>,
    /// Stale messages of earlier observers and starts are recognized by it.
    pub token: Token,
    /// Counts changes of the context or the document...
    pub revision: Token,
    /// ...and this is the revision whose assignments the mouse has confirmed.
    pub active_revision: Cell<u64>,
    /// The latest unconfirmed request: its number, assignments and revision.
    pub pending: RefCell<Option<(u64, Arc<Config>, u64)>>,
    /// A press before that confirmation; it runs under the new assignments within 2 seconds.
    pub pending_press: Cell<Option<(u16, Instant)>>,
}

impl Controller {
    pub(super) fn receive(&self, message: Message) {
        if self.closed.get() {
            return;
        }
        match message {
            Message::Device(message) => {
                for event in self.session.receive(message) {
                    self.event(event);
                }
            }
            Message::Focus { token, event } => {
                if token == self.focus.token.get() {
                    self.focus_event(event);
                }
            }
            Message::RingFocus { token } => {
                if token == self.ring.observer_token.get() && self.ring_focus_lost() {
                    self.dismiss_ring();
                }
            }
            Message::ConfigSaved => {
                self.reconcile_config();
                if self.error().is_none()
                    && let Some(host) = self.host()
                {
                    host.desktop_config_changed();
                }
            }
            Message::AssignmentCleared => {
                if let Some(host) = self.host() {
                    host.local_assignment_cleared();
                }
            }
            Message::ShowUtility {
                operation,
                abandoned,
                shown,
            } => {
                // Nobody listens if the action has given up meanwhile.
                let _ = shown.send(self.show_utility(&operation, &abandoned));
            }
        }
    }

    fn show_utility(&self, operation: &LocalStep, abandoned: &Flag) -> Result<()> {
        let cancelled = abandoned.is_set() || self.running.cancel.borrow().is_set();
        let host = self.host().filter(|_| !cancelled);
        ensure!(host.is_some(), "Local utility request was cancelled.");
        host.map_or(Ok(()), |host| host.show_utility(operation))
    }

    /// One event of the present session.
    fn event(&self, event: Event) {
        if self.closed.get() {
            return;
        }
        match event {
            Event::Ready => self.listening(),
            Event::Configured { config_id } => {
                let mut pending = self.focus.pending.take();
                match pending.take_if(|(id, ..)| *id == config_id) {
                    Some((_, config, revision)) if self.session.ready() => {
                        self.effective.replace(Some(config));
                        self.focus.active_revision.set(revision);
                        self.run_pending_press();
                    }
                    // An older request: its assignments are not wanted any more.
                    _ => drop(self.focus.pending.replace(pending)),
                }
            }
            Event::Button {
                cancelled: true, ..
            } => self.abandon_input(),
            Event::Button {
                control, pressed, ..
            } => {
                if self.session.ready() && BUTTON_IDS.contains(&control) {
                    self.button(control, pressed);
                }
            }
            Event::Motion { .. } | Event::Thumb => {}
            Event::Warning {
                message,
                reconnected,
            } => {
                self.notify(message);
                if reconnected && let Some(host) = self.host() {
                    host.replay_after_wake();
                }
            }
            Event::Error { message, reason } => self.failed(message, reason),
            Event::Stopped { restored } => self.stopped(restored),
        }
    }

    fn listening(&self) {
        self.connected();
        self.error.take();
        let trigger = self.active_config().and_then(|config| config.ring_button);
        self.notify(match trigger {
            None => "Enabled · manual Actions Ring and configured button shortcuts.".to_owned(),
            Some(cid) => {
                let name = button_name(cid).map_or(format!("button {cid}"), str::to_lowercase);
                format!("Enabled · press the {name} once, then click an action.")
            }
        });
        let unavailable = self.focus.available.get() == Some(false);
        for note in [
            unavailable.then(|| CONTEXT_UNAVAILABLE.to_owned()),
            self.take_note(),
        ]
        .into_iter()
        .flatten()
        {
            self.notify(format!("{} {note}", self.message()));
        }
        self.configure_context();
    }

    fn button(&self, cid: u16, pressed: bool) {
        let Some(active) = self.active_config() else {
            return;
        };
        let held = self.ring.held_button.get() == Some(cid);
        if !pressed {
            // The ring stays open, and other releases mean nothing.
            if held {
                self.ring.held_button.set(None);
            }
        } else if active.ring_button == Some(cid) {
            if held || !self.assignments_current() {
                return;
            }
            self.ring.held_button.set(Some(cid));
            if self.ring.opening.get() || self.ring_visible() {
                self.ring.open_token.renew();
                self.ring.opening.set(false);
                self.dismiss_ring();
            } else {
                self.open_ring(false, true);
            }
        } else if !self.assignments_current() {
            self.focus.pending_press.set(Some((cid, timer::now())));
        } else {
            self.run_binding(cid, active);
        }
    }

    /// Hardware buttons never move the focus: act on the present one, not on a possibly stale
    /// context.
    fn run_binding(&self, cid: u16, config: Arc<Config>) {
        if let Some(action_id) = config.button_bindings.get(&cid).cloned() {
            self.execute(Request {
                action_id,
                config: Some(config),
                binding: true,
                ..Request::default()
            });
        }
    }

    /// Run a press that arrived while the mouse had not yet confirmed other assignments.
    fn run_pending_press(&self) {
        if !self.assignments_current() {
            return;
        }
        if let Some((cid, pressed_at)) = self.focus.pending_press.take()
            && timer::now().duration_since(pressed_at) <= PRESS_WAITS
            && let Some(active) = self.active_config()
            && active.ring_button != Some(cid)
        {
            self.run_binding(cid, active);
        }
    }

    fn failed(&self, mut message: String, reason: Option<Reason>) {
        if reason == Some(Reason::OwnershipConflict)
            && let Err(error) = self.give_way()
        {
            message = format!("{message} {error}");
        }
        self.abandon_input();
        self.stop_context();
        self.session.stop();
        self.error.replace(Some(message.clone()));
        self.notify(message);
    }

    fn stopped(&self, restored: Option<bool>) {
        self.abandon_input();
        self.stop_context();
        self.notify(if restored == Some(true) {
            self.error().unwrap_or_else(|| {
                "Mouse integration disabled. Previous button behavior restored.".to_owned()
            })
        } else {
            "Mouse integration stopped; previous button behavior was not confirmed. Wake/reconnect this mouse and retry recovery.".to_owned()
        });
        self.stop_finished(restored);
    }

    /// Forget an opening or open ring, a held button, and everything chosen so far.
    pub(super) fn abandon_input(&self) {
        self.ring.open_token.renew();
        self.ring.opening.set(false);
        self.ring.held_button.set(None);
        self.dismissed();
        self.dismiss_ring();
    }

    fn focus_event(&self, event: ContextEvent) {
        let context = match event {
            ContextEvent::Unavailable => {
                if self.focus.available.replace(Some(false)) != Some(false) {
                    self.notify(CONTEXT_UNAVAILABLE);
                }
                self.restart_observer();
                None
            }
            // The ring itself has taken the focus; its application is still the context.
            ContextEvent::Focus(None) if self.ring.opening.get() || self.ring_visible() => return,
            ContextEvent::Focus(context) => {
                self.focus.available.set(Some(true));
                self.focus.attempt.set(0);
                if context == *self.focus.context.borrow() {
                    return;
                }
                context
            }
        };
        if self.ring_visible() && context != self.ring_target() {
            self.dismiss_ring();
        }
        self.focus.context.replace(context);
        self.focus.revision.renew();
        self.configure_context();
    }

    /// Ask the mouse for the controls of the present context, unless it reports them already.
    pub(super) fn configure_context(&self) {
        if !self.session.ready() {
            return;
        }
        let resolved = match self.resolved() {
            Ok(resolved) => resolved,
            Err(error) => return self.notify(error.to_string()),
        };
        let effective = self.effective.borrow().clone();
        if self.focus.pending.borrow().is_none()
            && effective.is_some_and(|now| Reporting::of(&now) == Reporting::of(&resolved))
        {
            // Another window often diverts the same controls, and labels, actions or haptic
            // choices never reach the mouse. That reporting is confirmed already: asking again
            // would suppress the next press and could interrupt reporting during a click. A
            // pending request for other controls must still be answered first.
            self.effective.replace(Some(resolved));
            self.focus.active_revision.set(self.focus.revision.get());
            self.run_pending_press();
            return;
        }
        if let Some(id) = self.session.configure(&resolved) {
            let revision = self.focus.revision.get();
            self.focus.pending.replace(Some((id, resolved, revision)));
        }
    }

    /// Watch the focus for the integration, in place of an earlier observer.
    pub(super) fn observe_focus(&self) {
        let (mailbox, token) = (self.mailbox.clone(), self.focus.token.get());
        // The old one ends first, or its last event could follow the first of the new one.
        self.focus.observer.take();
        let observer = self
            .executor
            .niri
            .observe(move |event| mailbox.push(Message::Focus { token, event }));
        self.focus.observer.replace(Some(observer));
    }

    /// Start a dead observer again, for example after a restart of niri or an early login.
    fn restart_observer(&self) {
        if self.focus.observer.borrow().is_none() || self.focus.restart.is_set() {
            return;
        }
        let attempt = self.focus.attempt.get();
        self.focus.attempt.set(attempt + 1);
        let delay = RESTART_DELAYS[attempt.min(RESTART_DELAYS.len() - 1)];
        self.focus.restart.start(
            Duration::from_secs(delay),
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || controller.observe_focus()
            ),
        );
    }

    /// End the observer and everything that waits for it.
    pub(super) fn stop_context(&self) {
        self.set_starting(false);
        self.focus.token.renew();
        self.focus.revision.renew();
        self.focus.pending.take();
        self.focus.pending_press.take();
        self.focus.restart.cancel();
        self.focus.observer.take();
    }

    /// Whether the mouse has confirmed the assignments of the present context.
    pub(super) fn assignments_current(&self) -> bool {
        self.focus.active_revision.get() == self.focus.revision.get()
    }
}

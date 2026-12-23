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

const PRESS_WAITS: Duration = Duration::from_secs(2);
const FOCUS_RETURNS: Duration = Duration::from_millis(500);
const RESTART_DELAYS: [u64; 5] = [1, 2, 5, 10, 30];

#[derive(Default)]
pub(super) struct Focus {
    pub context: RefCell<Option<FocusedWindow>>,
    pub available: Cell<Option<bool>>,
    pub lost_under_ring: Cell<bool>,
    pub observer: RefCell<Option<FocusObserver>>,
    pub restart: Timer,
    pub attempt: Cell<usize>,
    pub token: Token,
    pub revision: Token,
    pub active_revision: Cell<u64>,
    pub pending: RefCell<Option<(u64, Arc<Config>, u64)>>,
    pending_press: Cell<Option<(u16, Instant)>>,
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
            None => {
                "Enabled · your button shortcuts work. No button opens the Actions Ring.".to_owned()
            }
            Some(cid) => {
                let name = button_name(cid).map_or(format!("button {cid}"), str::to_lowercase);
                format!("Enabled · press the {name} once, then click an action.")
            }
        });
        let unavailable = self.focus.available.get() == Some(false);
        for note in [
            unavailable.then(|| CONTEXT_UNAVAILABLE.to_owned()),
            self.integration.note.take(),
            self.integration.replay_note.take(),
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
            // Niri reports no focused window while the ring, a layer surface, has the keyboard.
            ContextEvent::Focus(None) if self.ring.opening.get() || self.ring_visible() => {
                self.focus.lost_under_ring.set(true);
                return;
            }
            ContextEvent::Focus(context) => {
                self.focus.lost_under_ring.set(false);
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

    pub(super) fn settle_focus(&self) {
        if !self.focus.lost_under_ring.get() {
            return;
        }
        timer::after(
            FOCUS_RETURNS,
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || {
                    if controller.focus.lost_under_ring.get() {
                        controller.focus_event(ContextEvent::Focus(None));
                    }
                }
            ),
        );
    }

    pub(super) fn configure_context(&self) {
        if !self.session.ready() {
            return;
        }
        let resolved = match self.resolved() {
            Ok(resolved) => resolved,
            Err(error) => return self.notify(error.to_string()),
        };
        let effective = self.effective.borrow().clone();
        // Asking the mouse again for the same controls would suppress the next press.
        if self.focus.pending.borrow().is_none()
            && effective.is_some_and(|now| Reporting::of(&now) == Reporting::of(&resolved))
        {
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

    fn restart_observer(&self) {
        if self.focus.observer.borrow().is_none()
            || self.focus.restart.is_set()
            || !self.executor.niri.is_configured()
        {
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

    pub(super) fn stop_context(&self) {
        self.integration.starting.set(false);
        self.focus.token.renew();
        self.focus.revision.renew();
        self.focus.pending.take();
        self.focus.pending_press.take();
        self.focus.lost_under_ring.set(false);
        self.focus.restart.cancel();
        self.focus.observer.take();
    }

    pub fn assignments_current(&self) -> bool {
        self.focus.active_revision.get() == self.focus.revision.get()
    }
}

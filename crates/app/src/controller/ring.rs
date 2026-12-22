//! Opening the Actions Ring for the focused application, and what the user chose in it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use gtk::glib;
use mx4_core::config::{Config, HapticSource};
use mx4_core::execute::{CycleToken, Direction};
use mx4_core::niri::{ContextEvent, FocusObserver, FocusedWindow};
use mx4_core::ring_model;

use crate::backend::Battery;
use crate::background::{Flag, Token};
use crate::ring::{ActionsRing, RingCallbacks};
use crate::timer;

use super::{Controller, Message, Request, RingView, assignments};

/// How long the compositor may take to unmap the ring or to move its keyboard.
pub(super) const SURFACE_DELAY: Duration = Duration::from_millis(80);

#[derive(Default)]
pub(super) struct Ring {
    pub view: RefCell<Option<Rc<dyn RingView>>>,
    /// The assignments, the window and the action definitions from when it opened.
    pub invocation: RefCell<Option<Rc<Invocation>>>,
    /// The Niri query before showing it is running.
    pub opening: Cell<bool>,
    /// Renewed to forget a ring that is still opening.
    pub open_token: Token,
    /// The button that opened it and is still down.
    pub held_button: Cell<Option<u16>>,
    /// Watches the focus when no integration does.
    pub observer: RefCell<Option<FocusObserver>>,
    pub observer_token: Token,
    /// Set from the observer's thread, so that it stops an action before the main loop reacts.
    pub focus_lost: RefCell<Flag>,
    /// The choice that waits for the ring to unmap and for an adjustment to finish.
    pub selection: RefCell<Option<Choice>>,
}

pub(super) struct Invocation {
    pub config: Arc<Config>,
    pub target: Option<FocusedWindow>,
    pub cycles: HashMap<String, CycleToken>,
}

pub(super) struct Choice {
    pub action_id: String,
    pub preview: bool,
    pub invocation: Option<Rc<Invocation>>,
    /// The dispatch epoch it belongs to.
    pub dispatch: Flag,
    /// The 80 ms for unmapping have passed.
    pub ready: bool,
}

impl Controller {
    pub fn ring_visible(&self) -> bool {
        self.visible_ring().is_some()
    }

    pub(super) fn visible_ring(&self) -> Option<Rc<dyn RingView>> {
        let view = self.ring.view.borrow().clone();
        view.filter(|view| view.visible())
    }

    /// Close the ring if it is open; [`Self::dismissed`] follows before this returns.
    pub(super) fn dismiss_ring(&self) {
        if let Some(view) = self.visible_ring() {
            view.dismiss();
        }
    }

    pub(super) fn invocation(&self) -> Option<Rc<Invocation>> {
        self.ring.invocation.borrow().clone()
    }

    /// The window that the present or last ring acts on.
    pub(super) fn ring_target(&self) -> Option<FocusedWindow> {
        self.invocation()
            .and_then(|invocation| invocation.target.clone())
    }

    /// Another window took the focus while the ring was open.
    pub(super) fn ring_focus_lost(&self) -> bool {
        self.ring.focus_lost.borrow().is_set()
    }

    /// The ring is opening or open, or its choice has not finished (`_quit_after_ring`).
    pub fn ring_in_use(&self) -> bool {
        self.ring.opening.get()
            || self.ring.selection.borrow().is_some()
            || self.action_busy()
            || self.ring_visible()
    }

    /// Listening, with no press, ring or action in progress: the listener may be paused.
    pub fn idle(&self) -> bool {
        self.session.ready()
            && !self.starting()
            && !self.action_busy()
            && !self.ring.opening.get()
            && self.ring.held_button.get().is_none()
            && !self.ring_visible()
    }

    /// Open the ring for the focused application, or close it if it is open.
    pub fn open_ring(&self, preview: bool, from_button: bool) {
        if self.closed.get() || self.action_busy() {
            self.notify("A Smart Action is running; wait or cancel it first.");
            return;
        }
        if self.ring_visible() {
            self.dismiss_ring();
            return;
        }
        if self.ring.opening.get() {
            return;
        }
        self.reconcile_config();
        if let Some(error) = self.error() {
            self.notify(error);
            return;
        }
        if from_button && self.session.ready() && !self.assignments_current() {
            self.notify(
                "Assignments are updating; release and press the configured ring button again.",
            );
            return;
        }
        let Some(document) = self.config() else {
            return;
        };
        self.ring.opening.set(true);
        self.revoke_choices();
        let opening = Opening {
            token: self.ring.open_token.renew(),
            revision: self.focus.revision.get(),
            session: self.session.id(),
            trigger: self.active_config().and_then(|config| config.ring_button),
            document,
            cycles: self.toggles.tokens(),
            preview: preview || self.demo,
            from_button,
        };
        let niri = self.executor.niri.clone();
        let focused = glib::clone!(
            #[weak(rename_to = controller)]
            self,
            move |target: Result<_>| {
                if controller.closed.get() || opening.token != controller.ring.open_token.get() {
                    return;
                }
                controller.ring.opening.set(false);
                if let Err(error) = target.and_then(|target| controller.show_ring(target, opening))
                {
                    controller.stop_ring_context();
                    controller.notify(format!("Cannot show Actions Ring: {error}"));
                }
            }
        );
        self.worker.run(move || Ok(niri.focused_window()), focused);
    }

    /// Show the opening ring for the window that has the focus.
    fn show_ring(&self, target: Option<FocusedWindow>, opening: Opening) -> Result<()> {
        // A later observation or configuration wins over this older query.
        let stale =
            opening.revision != self.focus.revision.get() || opening.session != self.session.id();
        if !stale && target != *self.focus.context.borrow() {
            self.focus.context.replace(target.clone());
            self.focus.revision.renew();
            if self.session.running() {
                self.configure_context();
            }
        }
        let config = assignments(&opening.document, target.as_ref())?;
        let same_trigger = || {
            self.session.ready()
                && self.assignments_current()
                && opening.trigger.is_some()
                && config.ring_button == opening.trigger
        };
        if stale || (opening.from_button && !same_trigger()) {
            self.notify("Application assignments changed; release and open the ring again.");
            return Ok(());
        }
        let known = self.ring.view.borrow().clone();
        let view = match known {
            Some(view) => view,
            None => {
                let host = self.host().context("The window is closed.")?;
                let view = host.create_ring(self.ring_callbacks());
                self.ring.view.replace(Some(view.clone()));
                view
            }
        };
        self.ring.invocation.replace(Some(Rc::new(Invocation {
            config: config.clone(),
            target,
            cycles: opening.cycles,
        })));
        self.watch_ring_context();
        view.show(&config, opening.preview)?;
        self.feedback(HapticSource::Open, &config, opening.preview);
        Ok(())
    }

    /// The ring's callbacks. They hold the controller weakly, since it owns the ring.
    fn ring_callbacks(&self) -> RingCallbacks {
        RingCallbacks {
            selected: Box::new(glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move |action_id: &str| controller.selected(action_id)
            )),
            dismissed: Box::new(glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || controller.dismissed()
            )),
            hovered: Box::new(glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || controller.hovered()
            )),
            adjusted: Box::new(glib::clone!(
                #[weak(rename_to = controller)]
                self,
                #[upgrade_or]
                false,
                move |action_id: &str, direction| {
                    let direction = match direction {
                        ring_model::Direction::Increase => Direction::Increase,
                        ring_model::Direction::Decrease => Direction::Decrease,
                    };
                    controller.adjusted(action_id, direction)
                }
            )),
        }
    }

    pub(super) fn ring_is_preview(&self) -> bool {
        let view = self.ring.view.borrow().clone();
        view.is_some_and(|view| view.preview())
    }

    fn selected(&self, action_id: &str) {
        let preview = self.ring_is_preview();
        let invocation = self.invocation();
        self.stop_ring_context();
        self.cancel_adjustments();
        if let Some(invocation) = &invocation {
            self.feedback(HapticSource::Select, &invocation.config, preview);
        }
        let dispatch = self.running.dispatch.flag();
        self.ring.selection.replace(Some(Choice {
            action_id: action_id.to_owned(),
            preview,
            invocation,
            dispatch: dispatch.clone(),
            ready: false,
        }));
        timer::after(
            SURFACE_DELAY,
            glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move || {
                    if let Some(choice) = &mut *controller.ring.selection.borrow_mut()
                        && choice.dispatch.same(&dispatch)
                    {
                        choice.ready = true;
                    }
                    controller.dispatch_selection();
                }
            ),
        );
    }

    /// Run the choice once the ring is unmapped and no adjustment runs.
    pub(super) fn dispatch_selection(&self) {
        if self.adjusting.running.get() {
            return;
        }
        let choice = self
            .ring
            .selection
            .borrow_mut()
            .take_if(|choice| choice.ready);
        let Some(choice) = choice.filter(|choice| !choice.dispatch.is_set()) else {
            return;
        };
        let invocation = choice.invocation.as_ref();
        let cycles = invocation.map(|invocation| &invocation.cycles);
        self.execute(Request {
            config: invocation.map(|invocation| invocation.config.clone()),
            target: invocation.and_then(|invocation| invocation.target.clone()),
            cycle: cycles.and_then(|cycles| cycles.get(&choice.action_id).copied()),
            preview: choice.preview,
            action_id: choice.action_id,
            ..Request::default()
        });
    }

    /// The ring closed, or has to be forgotten.
    pub(super) fn dismissed(&self) {
        self.stop_ring_context();
        self.cancel_adjustments();
        self.revoke_choices();
    }

    /// Nothing chosen so far may run any more, and what runs has to end.
    fn revoke_choices(&self) {
        self.ring.selection.take();
        self.running.dispatch.renew();
        self.stop_action();
    }

    fn hovered(&self) {
        if let Some(invocation) = self.invocation() {
            let preview = self.ring_is_preview();
            self.feedback(HapticSource::Hover, &invocation.config, preview);
        }
    }

    /// A haptic pulse, if the configuration, the battery and the session allow it.
    pub(super) fn feedback(&self, source: HapticSource, config: &Config, preview: bool) {
        if self.closed.get()
            || preview
            || self.demo
            || !self.session.ready()
            || !config.haptic_feedback
            || !config.haptic_event(source)
        {
            return;
        }
        // Without a current device a scan is running or has failed; the listener still owns its
        // mouse.
        if let Some(device) = self.host().and_then(|host| host.current()) {
            let listening = device.unit.online && device.unit.id == self.session.device_id();
            let saving = config.haptic_power_save == Some(true) && battery_low(&device.battery);
            if !listening || saving {
                return;
            }
        }
        let waveforms = config.haptic_waveforms.as_ref();
        let waveform = waveforms.and_then(|waveforms| waveforms.get(&source).copied());
        self.session
            .feedback(waveform.unwrap_or(0), source != HapticSource::Hover);
    }

    /// Notice when another window takes the focus while the ring is open.
    fn watch_ring_context(&self) {
        self.stop_ring_context();
        let lost = Flag::default();
        self.ring.focus_lost.replace(lost.clone());
        if self.focus.observer.borrow().is_some() && self.focus.available.get() != Some(false) {
            return; // The observer of the integration works; actions verify the focus as well.
        }
        let (mailbox, target) = (self.mailbox.clone(), self.ring_target());
        let token = self.ring.observer_token.get();
        let observer = self.executor.niri.observe(move |event| {
            if let ContextEvent::Focus(Some(window)) = event
                && Some(&window) != target.as_ref()
            {
                lost.set(); // At once, for the delays of an action on the worker.
            }
            mailbox.push(Message::RingFocus { token });
        });
        self.ring.observer.replace(Some(observer));
    }

    fn stop_ring_context(&self) {
        self.ring.observer_token.renew();
        self.ring.observer.take();
    }
}

/// What was true when the ring was asked for.
struct Opening {
    token: u64,
    revision: u64,
    session: u64,
    trigger: Option<u16>,
    document: Arc<Config>,
    cycles: HashMap<String, CycleToken>,
    preview: bool,
    from_button: bool,
}

/// Whether the battery was read as low within the last minute. An unknown state is not low.
pub(super) fn battery_low(battery: &Battery) -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let age = now.ok().zip(battery.battery_observed_at);
    let recent = age.is_some_and(|(now, at)| (0.0..=60.0).contains(&(now.as_secs_f64() - at)));
    recent
        && battery
            .battery_percent
            .is_some_and(|percent| (0.0..=10.0).contains(&percent))
}

impl RingView for ActionsRing {
    fn show(&self, config: &Config, preview: bool) -> Result<()> {
        self.show_ring(config.clone(), false, preview)
    }

    fn visible(&self) -> bool {
        self.visible()
    }

    fn preview(&self) -> bool {
        self.preview()
    }

    fn dismiss(&self) {
        self.dismiss();
    }

    fn hide(&self) {
        self.hide_ring(false);
    }

    fn yield_keyboard(&self) {
        self.yield_keyboard();
    }

    fn resume_keyboard(&self) {
        self.resume_keyboard();
    }

    fn overlay_supported(&self) -> bool {
        self.overlay_supported()
    }
}

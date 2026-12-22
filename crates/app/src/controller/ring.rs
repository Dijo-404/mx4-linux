//! Opening the Actions Ring for the focused application, and what the user chose in it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use mx4_core::config::{Config, HapticSource};
use mx4_core::execute::CycleToken;
use mx4_core::niri::{FocusObserver, FocusedWindow};

use crate::background::{Flag, Token};

use super::{Controller, RingView};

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
        let view = self.ring.view.borrow().clone();
        view.is_some_and(|view| view.visible())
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
        crate::not_ported("Controller::open_ring");
    }

    /// The ring's callbacks. They hold the controller weakly, since it owns the ring.
    fn ring_callbacks(&self) -> crate::ring::RingCallbacks {
        todo!("agent controller: selected, dismissed, hovered, adjusted")
    }

    /// The preview flag is that of the ring.
    fn selected(&self, action_id: &str) {
        todo!("agent controller: selected")
    }

    /// Run the choice once the ring is unmapped and no adjustment runs.
    pub(super) fn dispatch_selection(&self) {
        todo!("agent controller: _dispatch_selection")
    }

    /// The ring closed, or has to be forgotten.
    pub(super) fn dismissed(&self) {
        todo!("agent controller: dismissed")
    }

    /// A haptic pulse, if the configuration, the battery and the session allow it.
    pub(super) fn feedback(&self, source: HapticSource, config: &Config, preview: bool) {
        todo!("agent controller: feedback")
    }

    pub(super) fn watch_ring_context(&self) {
        todo!("agent controller: _watch_ring_context")
    }

    pub(super) fn stop_ring_context(&self) {
        todo!("agent controller: _stop_ring_context")
    }
}

//! Messages from the device and from Niri, and the assignments for the focused application.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Instant;

use mx4_core::config::Config;
use mx4_core::niri::{ContextEvent, FocusObserver, FocusedWindow};

use crate::background::Token;
use crate::device_process::Event;
use crate::timer::Timer;

use super::{Controller, Message};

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
        todo!("agent controller: session.receive(..) for each event, focus_event, and the others")
    }

    /// One event of the present session.
    fn event(&self, event: Event) {
        todo!("agent controller: event")
    }

    /// The end of an open ring, a press and an adjustment that `error`, `stopped` and `cancelled`
    /// share.
    fn abandon_input(&self) {
        todo!("agent controller")
    }

    fn focus_event(&self, event: ContextEvent) {
        todo!("agent controller: _context_event")
    }

    /// Ask the mouse for the controls of the present context, unless it reports them already.
    pub(super) fn configure_context(&self) {
        todo!("agent controller: _configure_context")
    }

    /// End the observer and everything that waits for it.
    pub(super) fn stop_context(&self) {
        todo!("agent controller: _stop_context")
    }

    /// Whether the mouse has confirmed the assignments of the present context.
    pub(super) fn assignments_current(&self) -> bool {
        self.focus.active_revision.get() == self.focus.revision.get()
    }
}

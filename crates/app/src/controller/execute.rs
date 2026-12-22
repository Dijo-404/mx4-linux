//! Running one Smart Action on the worker, with its focus guards and local steps.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use mx4_core::config::Config;
use mx4_core::execute::{CycleToken, Direction};
use mx4_core::niri::FocusedWindow;

use crate::background::{Epoch, Flag};

use super::Controller;

/// One trigger of an action.
#[derive(Default)]
pub struct Request {
    pub action_id: String,
    /// The document of the trigger; the present assignments if there is none.
    pub config: Option<Arc<Config>>,
    /// The window to act on. Without it, the focused one.
    pub target: Option<FocusedWindow>,
    pub preview: bool,
    pub adjustment: Option<Direction>,
    /// From when the user saw the action, so that a changed toggle does not advance.
    pub cycle: Option<CycleToken>,
    /// A mouse button: it needs no focused window, but never types into our own.
    pub binding: bool,
    /// Called with the success when the action ended. Not called if it was never started.
    pub completed: Option<Box<dyn FnOnce(bool)>>,
}

#[derive(Default)]
pub(super) struct Running {
    pub busy: Cell<bool>,
    /// The cancellation of the running action (`cancelled` in 0.2), fresh for every one.
    pub cancel: RefCell<Flag>,
    /// Renewed when choices made so far must not run any more (`_dispatch_token`). Both flags stop
    /// an action; only this one also stops a choice that has not started.
    pub dispatch: Epoch,
}

impl Controller {
    pub fn action_busy(&self) -> bool {
        self.running.busy.get()
    }

    /// The user's Stop: later steps do not run, and held keys are released.
    pub fn stop_action(&self) {
        self.running.cancel.borrow().set();
    }

    /// Start an action, or say why it was skipped.
    pub(super) fn execute(&self, request: Request) {
        todo!("agent runtime: execute, _local_step (as LocalUtilities), _preflight_local")
    }
}

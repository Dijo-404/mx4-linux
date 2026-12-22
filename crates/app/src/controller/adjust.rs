//! Wheel adjustments in the open ring: at most four coalesced steps behind the running one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use mx4_core::execute::Direction;

use crate::background::Token;

use super::Controller;
use super::ring::Invocation;

#[derive(Default)]
pub(super) struct Adjusting {
    /// Renewed to forget everything that is in progress.
    pub token: Token,
    pub pending: RefCell<Option<Pending>>,
    /// The ring has given the keyboard away for adjustments.
    pub active: Cell<bool>,
    /// An adjustment action is running.
    pub running: Cell<bool>,
}

pub(super) struct Pending {
    pub action_id: String,
    pub invocation: Rc<Invocation>,
    /// The ring opening it belongs to, with the session.
    pub open_token: u64,
    pub session: u64,
    /// Positive to increase; -4 to 4.
    pub count: i32,
}

impl Controller {
    /// One wheel step on an action. Returns whether it was accepted.
    pub(super) fn adjusted(&self, action_id: &str, direction: Direction) -> bool {
        todo!("agent controller: adjusted")
    }

    fn drain_adjustment(&self, token: u64) {
        todo!("agent controller: _drain_adjustment")
    }

    fn adjustment_finished(&self, token: u64, success: bool) {
        todo!("agent controller: _adjustment_finished")
    }

    /// Forget pending steps and the pending choice, and stop a running adjustment.
    pub(super) fn cancel_adjustments(&self) {
        todo!("agent controller: _cancel_adjustments")
    }
}

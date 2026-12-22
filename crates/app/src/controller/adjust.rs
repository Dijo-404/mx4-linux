//! Wheel adjustments in the open ring: at most four coalesced steps behind the running one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use mx4_core::execute::Direction;

use crate::background::Token;
use crate::timer;

use super::ring::{Invocation, SURFACE_DELAY};
use super::{Controller, Request};

const MAX_PENDING: i32 = 4;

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
    /// Positive to increase; -4 to 4, never 0.
    pub count: i32,
}

impl Controller {
    /// One wheel step on an action. Returns whether it was accepted.
    pub(super) fn adjusted(&self, action_id: &str, direction: Direction) -> bool {
        let adjusting = &self.adjusting;
        let Some(view) = self.visible_ring() else {
            return false;
        };
        if self.closed.get()
            || self.demo
            || view.preview()
            || self.ring.opening.get()
            || self.error().is_some()
            || (self.action_busy() && !adjusting.running.get())
        {
            return false;
        }
        let Some(invocation) = self.invocation() else {
            return false;
        };
        let action = invocation.config.actions.get(action_id);
        if action.is_none_or(|action| action.adjustment.is_none()) {
            return false;
        }
        let step = match direction {
            Direction::Increase => 1,
            Direction::Decrease => -1,
        };
        let (open_token, session) = (self.ring.open_token.get(), self.session.id());
        let earlier = adjusting.pending.take().filter(|pending| {
            pending.action_id == action_id
                && Rc::ptr_eq(&pending.invocation, &invocation)
                && (pending.open_token, pending.session) == (open_token, session)
        });
        let count = earlier.map_or(0, |pending| pending.count) + step;
        adjusting.pending.replace((count != 0).then(|| Pending {
            action_id: action_id.to_owned(),
            invocation,
            open_token,
            session,
            count: count.clamp(-MAX_PENDING, MAX_PENDING),
        }));
        if !adjusting.active.replace(true) {
            let token = adjusting.token.get();
            view.yield_keyboard();
            timer::after(
                SURFACE_DELAY,
                glib::clone!(
                    #[weak(rename_to = controller)]
                    self,
                    move || controller.drain_adjustment(token)
                ),
            );
        }
        true
    }

    /// Run the next pending step, or return the keyboard to the ring after the last one.
    fn drain_adjustment(&self, token: u64) {
        let adjusting = &self.adjusting;
        if token != adjusting.token.get() || !adjusting.active.get() {
            return;
        }
        let opening = (self.ring.open_token.get(), self.session.id());
        let stale = adjusting
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| (pending.open_token, pending.session) != opening);
        let view = self.visible_ring().filter(|_| !stale && !self.closed.get());
        let Some(view) = view else {
            self.cancel_adjustments();
            return;
        };
        if adjusting.running.get() {
            return;
        }
        let Some(mut pending) = adjusting.pending.take() else {
            adjusting.active.set(false);
            if view.overlay_supported() {
                view.resume_keyboard();
            } else {
                view.dismiss();
            }
            return;
        };
        let request = Request {
            action_id: pending.action_id.clone(),
            config: Some(pending.invocation.config.clone()),
            target: pending.invocation.target.clone(),
            adjustment: Some(if pending.count > 0 {
                Direction::Increase
            } else {
                Direction::Decrease
            }),
            completed: Some(Box::new(glib::clone!(
                #[weak(rename_to = controller)]
                self,
                move |success| controller.adjustment_finished(token, success)
            ))),
            ..Request::default()
        };
        pending.count -= pending.count.signum();
        if pending.count != 0 {
            adjusting.pending.replace(Some(pending));
        }
        adjusting.running.set(true);
        self.execute(request);
        if !self.action_busy() {
            // It was refused, for example because desktop.json broke meanwhile, so nothing will
            // call back. The ring must not wait for it.
            self.adjustment_finished(token, false);
        }
    }

    fn adjustment_finished(&self, token: u64, success: bool) {
        self.adjusting.running.set(false);
        if !success {
            self.adjusting.pending.take();
        }
        if token == self.adjusting.token.get() {
            if self.ring_focus_lost() {
                self.dismiss_ring();
            } else {
                self.drain_adjustment(token);
            }
        }
        self.dispatch_selection();
    }

    /// Forget pending steps and the pending choice, and stop a running adjustment.
    pub(super) fn cancel_adjustments(&self) {
        self.adjusting.token.renew();
        self.adjusting.pending.take();
        self.adjusting.active.set(false);
        self.ring.selection.take();
        if self.adjusting.running.get() {
            self.stop_action();
        }
    }
}

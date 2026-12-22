//! Running one Smart Action on the worker, with its focus guards and local steps.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use gtk::glib;
use mx4_core::config::{
    Config, DesktopConfigStore, HapticSource, LocalStep, Step, apply_local_assignment,
    steps_send_input,
};
use mx4_core::execute::{
    CycleToken, Direction, Executor, Guard, LocalUtilities, Outcome, Selection, ToggleState,
};
use mx4_core::niri::FocusedWindow;

use crate::background::{Epoch, Flag, Mailbox};

use super::{Controller, Message};

/// The app IDs of all our windows start with it.
const OWN_WINDOWS: &str = "io.github.mx4linux";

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
    /// The dispatch flag of the running action.
    dispatched: RefCell<Flag>,
}

impl Controller {
    pub fn action_busy(&self) -> bool {
        self.running.busy.get()
    }

    /// The user's Stop: later steps do not run, and held keys are released.
    pub fn stop_action(&self) {
        self.running.cancel.borrow().set();
    }

    /// Whether the running action must have no further effect.
    pub(super) fn action_cancelled(&self) -> bool {
        self.running.cancel.borrow().is_set() || self.running.dispatched.borrow().is_set()
    }

    /// Start an action, or say why it was skipped.
    pub(super) fn execute(&self, request: Request) {
        if self.closed.get() {
            return;
        }
        let adjusting = request.adjustment.is_some();
        if self.action_busy()
            || self.ring.opening.get()
            || (self.adjusting.active.get() && !adjusting)
        {
            self.notify("A Smart Action is already running; this trigger was skipped.");
            return;
        }
        let config = request.config.or_else(|| self.active_config());
        let (None, Some(config)) = (self.error(), config) else {
            let error = self.error();
            self.notify(
                error
                    .as_deref()
                    .unwrap_or("Desktop configuration is unavailable."),
            );
            return;
        };
        let selection = match self.toggles.select(
            &config,
            &request.action_id,
            request.adjustment,
            request.cycle,
        ) {
            Ok(selection) => selection,
            Err(error) => {
                self.notify(error.to_string());
                return;
            }
        };
        let (cancel, dispatch) = (Flag::default(), self.running.dispatch.flag());
        self.running.busy.set(true);
        self.running.cancel.replace(cancel.clone());
        self.running.dispatched.replace(dispatch.clone());
        self.notify(if request.preview {
            "Previewing action…"
        } else {
            "Running Smart Action…"
        });
        let run = Run {
            executor: self.executor.clone(),
            toggles: self.toggles.clone(),
            mailbox: self.mailbox.clone(),
            store: self.store.clone(),
            selection,
            target: request.target,
            preview: request.preview,
            adjusting,
            binding: request.binding,
            cancel: cancel.clone(),
            dispatch: dispatch.clone(),
            focus_lost: self.ring.focus_lost.borrow().clone(),
        };
        let session = self.session.id();
        let completed = request.completed;
        let finished = glib::clone!(
            #[weak(rename_to = controller)]
            self,
            move |result: Result<Outcome>| {
                controller.running.busy.set(false);
                let success =
                    !controller.closed.get() && controller.report(&result) && !cancel.is_set();
                if success
                    && !request.preview
                    && !dispatch.is_set()
                    && session == controller.session.id()
                {
                    controller.feedback(HapticSource::Complete, &config, false);
                }
                if let Some(completed) = completed {
                    completed(success);
                }
            }
        );
        self.worker.run(move || run.perform(), finished);
    }

    /// Show how an action ended. Returns whether it did what it was asked for.
    fn report(&self, result: &Result<Outcome>) -> bool {
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                self.notify(error.to_string());
                return false;
            }
        };
        if let Some(skipped) = &outcome.skipped {
            self.notify(skipped.reason.as_str());
        } else if outcome.dry_run {
            self.notify(format!(
                "Preview · {} · {}",
                outcome.label,
                one_line(&outcome.steps)
            ));
        } else {
            let bell = outcome.steps.iter().any(|step| step["operation"] == "bell");
            self.notify(format!(
                "Completed {} · {} steps.{}",
                outcome.label,
                outcome.completed,
                if bell {
                    " System bell requested; the desktop may suppress sound."
                } else {
                    ""
                }
            ));
        }
        outcome.ok
    }
}

/// JSON in one line that can wrap at its spaces.
fn one_line(steps: &[serde_json::Value]) -> String {
    let text = serde_json::to_string_pretty(steps).unwrap_or_default();
    // Strings end with a quote, so a comma at the end of a line always separates.
    text.lines()
        .flat_map(|line| {
            [
                line.trim_start(),
                if line.ends_with(',') { " " } else { "" },
            ]
        })
        .collect()
}

/// One run on the worker's thread, detached from the controller.
struct Run {
    executor: Arc<Executor>,
    toggles: Arc<ToggleState>,
    mailbox: Arc<Mailbox<Message>>,
    store: DesktopConfigStore,
    selection: Selection,
    target: Option<FocusedWindow>,
    preview: bool,
    adjusting: bool,
    binding: bool,
    cancel: Flag,
    dispatch: Flag,
    /// Of the ring that it was chosen in.
    focus_lost: Flag,
}

impl Run {
    fn stopped(&self) -> bool {
        self.cancel.is_set() || self.dispatch.is_set()
    }

    fn perform(self) -> Result<Outcome> {
        ensure!(!self.stopped(), "Action cancelled before dispatch.");
        if self.preview {
            return self.selection.preview();
        }
        let origin = self.focus()?;
        ensure!(!self.stopped(), "Action cancelled before execution.");
        let local = Local {
            app_id: origin.as_ref().map(|window| window.app_id.as_str()),
            store: &self.store,
            mailbox: &self.mailbox,
        };
        let cancelled = |completed| self.cancelled(completed, origin.as_ref());
        self.executor
            .execute(&self.selection, &self.toggles, &cancelled, Some(&local))
    }

    /// Focus the window to act on, and refuse to type into the wrong one.
    fn focus(&self) -> Result<Option<FocusedWindow>> {
        let niri = &self.executor.niri;
        let origin = match &self.target {
            Some(target) => {
                if self.adjusting
                    && (self.focus_lost.is_set() || niri.focused_window().as_ref() != Some(target))
                {
                    self.focus_lost.set();
                    bail!("The original window lost focus; the adjustment was cancelled.");
                }
                Some(niri.restore_focus(target.window_id)?)
            }
            None => niri.focused_window(),
        };
        let steps = self.selection.steps();
        ensure!(
            origin.is_some() || !steps.iter().any(needs_origin),
            "The originating application context is unavailable; the utility was cancelled."
        );
        if steps_send_input(steps) {
            let own = origin
                .as_ref()
                .is_some_and(|window| window.app_id.starts_with(OWN_WINDOWS));
            if self.binding {
                // Without a focused window (an empty workspace, or niri unreachable) a button may
                // still type.
                ensure!(
                    !own,
                    "Focus another application first: MX4 Linux windows do not receive button \
                     shortcuts or text."
                );
            } else {
                ensure!(
                    origin.is_some() && !own && (self.target.is_some() || !self.adjusting),
                    "Open the ring from another application using the haptic panel or mx4-linux \
                     ring before sending shortcuts or text."
                );
            }
        }
        Ok(origin)
    }

    /// Asked at every step, delay and input boundary.
    fn cancelled(&self, completed: usize, origin: Option<&FocusedWindow>) -> bool {
        if self.stopped() || (self.adjusting && self.focus_lost.is_set()) {
            return true;
        }
        let niri = &self.executor.niri;
        // Date and clipboard steps stop when the focus leaves their application; the steps after
        // the last of them may move it.
        let mut left = self.selection.steps().iter().skip(completed);
        if left.any(needs_origin) {
            let now = niri.focused_window();
            // `None` is a failed query, not a change of the focus.
            if now.is_some() && now.as_ref() != origin {
                return true;
            }
        }
        if self.adjusting && self.target.is_some() && niri.focused_window() != self.target {
            self.focus_lost.set();
            return true;
        }
        false
    }
}

fn needs_origin(step: &Step) -> bool {
    matches!(step, Step::Date { .. } | Step::Clipboard { .. })
}

/// The local steps of one run.
struct Local<'a> {
    /// The application that had the focus when the action started.
    app_id: Option<&'a str>,
    store: &'a DesktopConfigStore,
    mailbox: &'a Mailbox<Message>,
}

impl LocalUtilities for Local<'_> {
    /// Check every change of assignments before the first step has an effect.
    fn preflight(&self, steps: &[Step]) -> Result<()> {
        let mut changes = steps
            .iter()
            .filter_map(|step| match step {
                Step::Local(step) if changes_assignments(step) => Some(step),
                _ => None,
            })
            .peekable();
        if changes.peek().is_some() {
            let mut document = self.store.read()?;
            for step in changes {
                apply_local_assignment(&mut document, step, self.app_id)?;
            }
        }
        Ok(())
    }

    fn perform(&self, step: &LocalStep, guard: &Guard) -> Result<()> {
        guard.check()?;
        if changes_assignments(step) {
            self.store.update(|document| {
                guard.check()?; // Waiting for the lock may have taken a while.
                apply_local_assignment(document, step, self.app_id)
            })?;
            self.mailbox.push(Message::ConfigSaved);
            return Ok(());
        }
        let (sender, shown) = mpsc::channel();
        let abandoned = Flag::default();
        self.mailbox.push(Message::ShowUtility {
            operation: step.clone(),
            abandoned: abandoned.clone(),
            shown: sender,
        });
        let wait = || {
            loop {
                let result = shown.recv_timeout(Duration::from_millis(20));
                guard.check()?;
                match result {
                    Ok(result) => return result.context(NOT_SHOWN),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => bail!(NOT_SHOWN),
                }
            }
        };
        let result = wait();
        if result.is_err() {
            abandoned.set();
        }
        result
    }
}

const NOT_SHOWN: &str = "The native utility could not be opened or requested.";

fn changes_assignments(step: &LocalStep) -> bool {
    matches!(
        step,
        LocalStep::SwitchProfile { .. } | LocalStep::AdaptToApp { .. }
    )
}

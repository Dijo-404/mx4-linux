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

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::thread;

    use mx4_core::config::{Action, ClipboardOperation, DateFormat, Profile, default_config};
    use serde_json::{Value, json};

    use super::super::fake::{Fixture, fixture};
    use super::*;
    use crate::device_process::{DeviceMessage, Event};
    use crate::testing::FakeNiri;

    const OWN: &str = "io.github.mx4linux.Control";

    fn launch(id: &str) -> Step {
        Step::Application {
            desktop_id: format!("{id}.desktop"),
        }
    }

    fn keys() -> Step {
        Step::Shortcut {
            keys: vec!["CTRL".to_owned(), "C".to_owned()],
        }
    }

    const DATE: Step = Step::Date {
        format: DateFormat::IsoDate,
    };
    const CLIPBOARD: Step = Step::Clipboard {
        operation: ClipboardOperation::Plain,
    };

    fn switch(profile_id: &str) -> Step {
        Step::Local(LocalStep::SwitchProfile {
            profile_id: profile_id.to_owned(),
        })
    }

    /// The defaults with these steps for "copy".
    fn document(steps: Vec<Step>) -> Config {
        let mut config = default_config();
        config.actions["copy"].steps = steps;
        config
    }

    fn window(window_id: u64, app_id: &str) -> FocusedWindow {
        FocusedWindow {
            window_id,
            app_id: app_id.to_owned(),
        }
    }

    /// A run that is only asked for its decisions: its steps would type for real.
    fn decisions(niri: &FakeNiri, steps: Vec<Step>, target: Option<FocusedWindow>) -> Run {
        let toggles = Arc::new(ToggleState::default());
        let selection = toggles.select(&document(steps), "copy", None, None);
        let mut executor = Executor::new(|_| panic!("No step may run"));
        executor.niri = niri.niri.clone();
        Run {
            executor: Arc::new(executor),
            toggles,
            mailbox: Arc::default(),
            store: DesktopConfigStore::new("/nonexistent/desktop.json"),
            selection: selection.unwrap(),
            target,
            preview: false,
            adjusting: false,
            binding: false,
            cancel: Flag::default(),
            dispatch: Flag::default(),
            focus_lost: Flag::default(),
        }
    }

    #[test]
    fn input_goes_only_into_another_application() {
        const RING: &str = "Open the ring from another application";
        const BUTTON: &str = "Focus another application first";
        const ORIGIN: &str = "The originating application context is unavailable";
        const LOST: &str = "The original window lost focus";
        const GONE: &str = "The original window could not be focused";
        let own = 9;
        let (button, wheel) = ((true, false), (false, true));
        let ring = (false, false);
        // The focused window, the target, how it was triggered, a step, and why it is refused.
        for (focused, target, (binding, adjusting), step, refusal) in [
            (Some(7), None, button, keys(), None),
            (None, None, button, keys(), None),
            (Some(own), None, button, keys(), Some(BUTTON)),
            (Some(own), None, button, launch("a"), None),
            (Some(7), None, ring, keys(), None),
            (None, None, ring, keys(), Some(RING)),
            (None, None, ring, launch("a"), None),
            (Some(own), None, ring, DATE, Some(RING)),
            (Some(own), None, ring, CLIPBOARD, None),
            (None, None, button, DATE, Some(ORIGIN)),
            (None, None, ring, CLIPBOARD, Some(ORIGIN)),
            (Some(8), Some(window(7, "editor")), ring, keys(), None),
            (Some(7), Some(window(own, OWN)), ring, keys(), Some(RING)),
            (
                Some(8),
                Some(window(6, "gone")),
                ring,
                launch("a"),
                Some(GONE),
            ),
            (Some(7), Some(window(7, "editor")), wheel, keys(), None),
            (
                Some(8),
                Some(window(7, "editor")),
                wheel,
                launch("a"),
                Some(LOST),
            ),
            (
                Some(own),
                Some(window(7, "editor")),
                wheel,
                launch("a"),
                Some(LOST),
            ),
            (Some(own), Some(window(own, OWN)), wheel, keys(), Some(RING)),
            // Nobody knows where the wheel was turned, so it must not type into what comes later.
            (Some(7), None, wheel, keys(), Some(RING)),
            (None, None, wheel, launch("a"), None),
        ] {
            let case = format!("{focused:?} {target:?} {binding} {adjusting} {step:?}");
            let directory = tempfile::tempdir().unwrap();
            let niri = FakeNiri::new(
                directory.path(),
                &[(7, "editor"), (8, "browser"), (own, OWN)],
            );
            niri.focus(focused);
            let mut run = decisions(&niri, vec![step], target.clone());
            (run.binding, run.adjusting) = (binding, adjusting);
            match (run.focus(), refusal) {
                (Ok(origin), None) => {
                    let origin = origin.map(|window| window.window_id);
                    assert_eq!(
                        origin,
                        target.map(|window| window.window_id).or(focused),
                        "{case}"
                    );
                }
                (Err(error), Some(refusal)) => {
                    assert!(error.to_string().contains(refusal), "{case}: {error}");
                }
                (result, _) => panic!("{case}: {result:?}"),
            }
            assert_eq!(run.focus_lost.is_set(), refusal == Some(LOST), "{case}");
            if binding || refusal == Some(LOST) {
                assert_eq!(niri.actions(), [] as [Value; 0], "{case}");
            }
        }
    }

    #[test]
    fn a_run_stops_when_the_focus_leaves_what_it_works_on() {
        let directory = tempfile::tempdir().unwrap();
        let niri = FakeNiri::new(directory.path(), &[(7, "editor"), (8, "browser")]);
        let editor = window(7, "editor");
        let run = decisions(&niri, vec![CLIPBOARD, launch("a"), DATE, keys()], None);
        let cancelled = |completed| run.cancelled(completed, Some(&editor));
        assert!(!cancelled(0) && !cancelled(4));
        niri.focus(Some(8));
        // The steps after the last date or clipboard step may move the focus.
        assert_eq!(
            [0, 1, 2, 3, 4].map(cancelled),
            [true, true, true, false, false]
        );
        // No answer is not another window.
        niri.focus(None);
        assert!(!cancelled(0));
        run.dispatch.set();
        assert!(cancelled(4));

        niri.focus(Some(7));
        let mut run = decisions(&niri, vec![launch("a")], Some(editor.clone()));
        run.adjusting = true;
        assert!(!run.cancelled(0, Some(&editor)));
        niri.focus(Some(8));
        assert!(run.cancelled(0, Some(&editor)) && run.focus_lost.is_set());
        // The ring closes, so coming back does not revive the adjustment.
        niri.focus(Some(7));
        assert!(run.cancelled(0, Some(&editor)));
        assert!(!run.cancel.is_set());
    }

    impl Fixture<'_> {
        /// Run "copy" of this document to its end and return whether it succeeded.
        fn copy(&self, config: &Config, request: Request) -> bool {
            let success = Rc::new(Cell::new(None));
            let result = success.clone();
            self.controller.execute(Request {
                action_id: "copy".to_owned(),
                config: Some(Arc::new(config.clone())),
                completed: Some(Box::new(move |success| result.set(Some(success)))),
                ..request
            });
            self.settle(|| success.get().is_some());
            assert!(!self.controller.action_busy());
            success.get().unwrap()
        }

        fn become_ready(&self) {
            let session = &self.controller.session;
            let mouse = self.host.current.borrow().clone().unwrap();
            let config = self.controller.config().unwrap();
            session
                .start(&mouse.unit.id, &config, "unit:a1b2c3d4")
                .unwrap();
            session.receive(DeviceMessage::Event {
                session: session.id(),
                event: Event::Ready,
            });
            self.process.sent();
        }

        fn launches(&self) -> Vec<String> {
            std::mem::take(&mut self.launched.lock().unwrap())
        }
    }

    #[test]
    fn a_completed_action_gives_feedback_and_any_other_does_not() {
        fixture(|test| {
            test.become_ready();
            let mut config = document(vec![launch("a"), Step::Delay { milliseconds: 1 }]);
            config.haptic_events = Some([(HapticSource::Complete, true)].into_iter().collect());
            let target = || Some(window(8, "browser"));
            let request = Request {
                target: target(),
                ..Request::default()
            };
            assert!(test.copy(&config, request));
            assert_eq!(test.controller.message(), "Completed Copy · 2 steps.");
            assert_eq!(test.launches(), ["a.desktop"]);
            assert_eq!(test.niri.niri.focused_window(), target());
            let pulse = json!({"op": "haptic", "waveform": 0});
            assert_eq!(test.process.sent(), [pulse]);

            let preview = Request {
                preview: true,
                ..Request::default()
            };
            assert!(test.copy(&config, preview));
            assert_eq!(
                test.controller.message(),
                "Preview · Copy · [{\"type\": \"application\", \"desktop_id\": \"a.desktop\"}, \
                 {\"type\": \"delay\", \"milliseconds\": 1}]"
            );
            let mut guarded = config.clone();
            guarded.actions["copy"].app_id = Some("editor".to_owned());
            assert!(!test.copy(&guarded, Request::default()));
            assert_eq!(
                test.controller.message(),
                "Requires focused app_id 'editor'."
            );
            // The saved document does not have this profile.
            let failing = profiles(vec![switch("new")]);
            assert!(!test.copy(&failing, Request::default()));
            assert!(test.controller.message().contains("no longer exists"));
            assert!(test.launches().is_empty() && test.process.sent().is_empty());

            // A second trigger is skipped and does not disturb the first.
            config.actions["copy"].steps = vec![Step::Delay {
                milliseconds: 20_000,
            }];
            test.controller.execute(Request {
                action_id: "copy".to_owned(),
                config: Some(Arc::new(config)),
                ..Request::default()
            });
            test.controller.execute(Request::default());
            assert!(
                test.controller
                    .message()
                    .contains("this trigger was skipped")
            );
            test.controller.stop_action();
            test.settle(|| !test.controller.action_busy());
            // It may not have begun yet.
            assert!(test.controller.message().contains("cancelled"));
            assert_eq!(test.process.sent(), [] as [Value; 0]);
            test.controller.execute(Request {
                action_id: "missing".to_owned(),
                ..Request::default()
            });
            assert_eq!(test.controller.message(), "Unknown Smart Action 'missing'.");
            assert!(!test.controller.action_busy());
        });
    }

    #[test]
    fn nothing_happens_when_it_is_cancelled_before_its_turn() {
        for dispatch in [false, true] {
            fixture(|test| {
                let (release, wait) = mpsc::channel::<()>();
                let blocked = move || Ok(wait.recv()?);
                test.controller.worker.run(blocked, |_| {});
                test.controller.execute(Request {
                    action_id: "copy".to_owned(),
                    config: Some(Arc::new(document(vec![launch("a")]))),
                    target: Some(window(8, "browser")),
                    ..Request::default()
                });
                if dispatch {
                    test.controller.running.dispatch.renew();
                } else {
                    test.controller.stop_action();
                }
                release.send(()).unwrap();
                test.settle(|| !test.controller.action_busy());
                let message = test.controller.message();
                assert_eq!(message, "Action cancelled before dispatch.");
                assert!(test.launches().is_empty() && test.niri.actions().is_empty());
                // The next action is not affected.
                assert!(test.copy(&document(vec![launch("b")]), Request::default()));
            });
        }
    }

    /// Two assignment profiles for "editor" and one for "browser".
    fn profiles(steps: Vec<Step>) -> Config {
        let mut config = document(steps);
        let profile = |app_id: &str| Profile {
            label: app_id.to_owned(),
            app_id: app_id.to_owned(),
            ring: config.ring.clone(),
            button_bindings: Default::default(),
            ring_groups: None,
            ring_button: None,
            thumb_wheel: None,
        };
        let known = [("old", "editor"), ("new", "editor"), ("web", "browser")];
        let known = known.map(|(id, app_id)| (id.to_owned(), profile(app_id)));
        config.assignment_profiles = Some(known.into_iter().collect());
        let active = [("editor".to_owned(), "old".to_owned())];
        config.active_profiles = Some(active.into_iter().collect());
        config
    }

    #[test]
    fn a_local_switch_changes_the_latest_document_and_keeps_other_edits() {
        fixture(|test| {
            let config = profiles(vec![switch("new"), Step::Delay { milliseconds: 0 }]);
            let mut latest = config.clone();
            latest.actions["undo"].label = "Edited meanwhile".to_owned();
            test.controller.store.save(&latest).unwrap();
            let dispatch = test.controller.running.dispatch.flag();
            assert!(test.copy(&config, Request::default()));
            let saved = test.controller.store.read().unwrap();
            assert_eq!(saved.active_profiles.unwrap()["editor"], "new");
            assert_eq!(saved.actions["undo"].label, "Edited meanwhile");
            let changed = || test.host.calls.borrow().contains(&"desktop_config_changed");
            test.settle(changed);
            let document = test.controller.config().unwrap();
            assert_eq!(document.active_profiles.as_ref().unwrap()["editor"], "new");
            assert!(!dispatch.is_set());
        });
    }

    #[test]
    fn an_impossible_switch_is_noticed_before_the_first_step() {
        let adapt = Step::Local(LocalStep::AdaptToApp { enabled: false });
        for (first, profile_id, expected) in [
            (launch("a"), "web", "incompatible"),
            (adapt, "deleted", "no longer exists"),
        ] {
            fixture(|test| {
                let mut config = profiles(vec![launch("a")]);
                test.controller.store.save(&config).unwrap();
                let before = std::fs::read(&test.controller.store.path).unwrap();
                let deleted = config.assignment_profiles.as_ref().unwrap()["old"].clone();
                let known = config.assignment_profiles.as_mut().unwrap();
                known.insert("deleted".to_owned(), deleted);
                config.actions["copy"].steps = vec![first, switch(profile_id)];
                assert!(!test.copy(&config, Request::default()));
                let message = test.controller.message();
                assert!(message.contains(expected), "{message}");
                assert_eq!(test.launches(), [] as [String; 0]);
                let after = std::fs::read(&test.controller.store.path).unwrap();
                assert_eq!(after, before);
            });
        }
    }

    #[test]
    fn a_native_utility_is_shown_by_the_window() {
        fixture(|test| {
            let local = |step| document(vec![Step::Local(step)]);
            assert!(test.copy(&local(LocalStep::Stopwatch), Request::default()));
            assert_eq!(*test.host.calls.borrow(), ["show_utility"]);
            assert_eq!(test.controller.message(), "Completed Copy · 1 steps.");
            assert!(test.copy(&local(LocalStep::Bell), Request::default()));
            assert_eq!(
                test.controller.message(),
                "Completed Copy · 1 steps. System bell requested; the desktop may suppress sound."
            );
            // The fake window refuses this one.
            assert!(!test.copy(&local(LocalStep::TapTempo), Request::default()));
            let message = test.controller.message();
            assert!(
                message.ends_with("could not be opened or requested."),
                "{message}"
            );
        });
    }

    #[test]
    fn a_cancelled_native_utility_is_not_shown_late() {
        fixture(|test| {
            test.controller.execute(Request {
                action_id: "copy".to_owned(),
                config: Some(Arc::new(document(vec![Step::Local(LocalStep::Stopwatch)]))),
                ..Request::default()
            });
            // The main loop does not run meanwhile, so the request waits in the mailbox.
            while test.controller.mailbox.is_empty() {
                thread::sleep(Duration::from_millis(1));
            }
            test.controller.stop_action();
            test.settle(|| !test.controller.action_busy());
            assert!(test.controller.message().ends_with("cancelled."));
            assert!(test.host.calls.borrow().is_empty());
        });
    }

    #[test]
    fn a_changed_document_starts_a_toggle_again() {
        fixture(|test| {
            let mut config = document(vec![launch("first")]);
            config.actions["copy"].toggle_steps = Some(vec![vec![launch("second")]]);
            test.controller.store.save(&config).unwrap();
            test.controller.reconcile_config();
            for _ in 0..3 {
                assert!(test.copy(&config, Request::default()));
            }
            let expected = ["first.desktop", "second.desktop", "first.desktop"];
            assert_eq!(test.launches(), expected);
            let action: &mut Action = &mut config.actions["copy"];
            action.label = "Changed".to_owned();
            test.controller.store.save(&config).unwrap();
            test.controller.reconcile_config();
            assert!(test.copy(&config, Request::default()));
            assert_eq!(test.launches(), ["first.desktop"]);
        });
    }

    #[test]
    fn a_closed_controller_reports_no_success() {
        fixture(|test| {
            let success = Rc::new(Cell::new(None));
            let result = success.clone();
            test.controller.execute(Request {
                action_id: "copy".to_owned(),
                config: Some(Arc::new(document(vec![launch("a")]))),
                completed: Some(Box::new(move |success| result.set(Some(success)))),
                ..Request::default()
            });
            test.controller.close();
            test.settle(|| success.get().is_some());
            assert_eq!(success.get(), Some(false));
            test.controller.execute(Request::default());
            assert!(!test.controller.action_busy());
        });
    }
}

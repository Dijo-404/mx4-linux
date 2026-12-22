//! Smart Actions: choosing the steps of an action and running them, without a shell.
//!
//! Previewing an action has no effects at all. Command steps launch applications and return after
//! starting them, so that an editor can stay open.

use std::cell::Cell;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Local;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Action, Config, LocalStep, MAX_RUN_SECONDS, Step, quoted, validate_config};
use crate::input::Input;
use crate::niri::Niri;
use crate::{pointer, utilities};

/// Stops an action when it is cancelled or takes too long. Everything that waits checks it.
pub struct Guard<'a> {
    cancelled: &'a dyn Fn() -> bool,
    deadline: Instant,
}

impl<'a> Guard<'a> {
    pub fn new(cancelled: &'a dyn Fn() -> bool, limit: Duration) -> Self {
        Guard {
            cancelled,
            deadline: Instant::now() + limit,
        }
    }

    pub fn check(&self) -> Result<()> {
        ensure!(!(self.cancelled)(), "cancelled.");
        ensure!(
            Instant::now() < self.deadline,
            "the action exceeded its two-minute time limit."
        );
        Ok(())
    }

    pub fn delay(&self, duration: Duration) -> Result<()> {
        let finish = Instant::now() + duration;
        loop {
            self.check()?;
            let left = finish.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    /// How long one helper may take.
    pub fn timeout(&self) -> Duration {
        self.deadline
            .saturating_duration_since(Instant::now())
            .clamp(Duration::from_millis(100), Duration::from_secs(5))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Increase,
    Decrease,
}

/// Identifies one definition of an action, from [`ToggleState::observe`] until it changes.
pub type CycleToken = u64;

/// Which choice every toggle has reached. It lives as long as the controller.
#[derive(Default)]
pub struct ToggleState(Mutex<Toggles>);

#[derive(Default)]
struct Toggles {
    /// The last completed run's definition and next choice, by action ID.
    entries: HashMap<String, Arc<(Action, usize)>>,
    /// `None` until definitions are observed; then every selection must match them.
    definitions: Option<HashMap<String, (Action, CycleToken)>>,
    last_token: CycleToken,
}

impl ToggleState {
    fn lock(&self) -> MutexGuard<'_, Toggles> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take over a loaded document: changed and removed actions start again at their first choice,
    /// and a run of an old definition cannot advance the new one.
    pub fn observe(&self, actions: &IndexMap<String, Action>) {
        let toggles = &mut *self.lock();
        let mut previous = toggles.definitions.take().unwrap_or_default();
        let definitions = actions.iter().map(|(id, action)| {
            let known = previous.remove(id).filter(|(known, _)| known == action);
            let definition = known.unwrap_or_else(|| {
                toggles.last_token += 1;
                (action.clone(), toggles.last_token)
            });
            (id.clone(), definition)
        });
        toggles.definitions = Some(definitions.collect());
        toggles
            .entries
            .retain(|id, entry| actions.get(id) == Some(&entry.0));
    }

    /// The token of every observed action, for a ring that selects one later.
    pub fn tokens(&self) -> HashMap<String, CycleToken> {
        let toggles = self.lock();
        let definitions = toggles.definitions.iter().flatten();
        definitions
            .map(|(id, (_, token))| (id.clone(), *token))
            .collect()
    }

    /// Choose the steps that a run of this action performs.
    ///
    /// `expected` is the token from when the user saw the action: if its definition has changed
    /// since, the run does not advance the toggle.
    pub fn select(
        &self,
        config: &Config,
        action_id: &str,
        adjustment: Option<Direction>,
        expected: Option<CycleToken>,
    ) -> Result<Selection> {
        validate_config(config)?;
        let action = config
            .actions
            .get(action_id)
            .with_context(|| format!("Unknown Smart Action {}.", quoted(action_id)))?;
        let toggles = self.lock();
        let entry = toggles.entries.get(action_id).cloned();
        let position = entry
            .as_ref()
            .filter(|entry| entry.0 == *action)
            .map_or(0, |entry| entry.1);
        let steps = if let Some(direction) = adjustment {
            let adjustment = action.adjustment.as_ref().with_context(|| {
                format!(
                    "Smart Action {} does not support adjustment.",
                    quoted(action_id)
                )
            })?;
            match direction {
                Direction::Increase => &adjustment.increase,
                Direction::Decrease => &adjustment.decrease,
            }
        } else {
            let choices = action.toggle_steps.iter().flatten();
            let mut choices = std::iter::once(&action.steps).chain(choices);
            choices.nth(position).unwrap_or(&action.steps)
        };
        let token = toggles.token(action_id);
        let current = match &toggles.definitions {
            None => true,
            Some(definitions) => definitions.get(action_id).is_some_and(|(known, token)| {
                known == action && expected.is_none_or(|expected| expected == *token)
            }),
        };
        Ok(Selection {
            action_id: action_id.to_owned(),
            action: action.clone(),
            adjustment,
            steps: steps.clone(),
            position,
            entry,
            token,
            current,
        })
    }

    /// Move to the next choice, unless the action was changed or run by someone else meanwhile.
    fn advance(&self, selection: &Selection) {
        let mut toggles = self.lock();
        let entry = toggles.entries.get(&selection.action_id);
        let unchanged = match (entry, &selection.entry) {
            (Some(now), Some(then)) => Arc::ptr_eq(now, then),
            (None, None) => true,
            _ => false,
        };
        if selection.adjustment.is_some()
            || !selection.current
            || !unchanged
            || toggles.token(&selection.action_id) != selection.token
        {
            return;
        }
        let id = selection.action_id.clone();
        if let Some(further) = &selection.action.toggle_steps {
            let next = (selection.position + 1) % (1 + further.len());
            let entry = Arc::new((selection.action.clone(), next));
            toggles.entries.insert(id, entry);
        } else {
            toggles.entries.remove(&id);
        }
    }
}

impl Toggles {
    fn token(&self, action_id: &str) -> Option<CycleToken> {
        let (_, token) = self.definitions.as_ref()?.get(action_id)?;
        Some(*token)
    }
}

/// One branch of an action, detached from the document, for one run.
pub struct Selection {
    action_id: String,
    action: Action,
    adjustment: Option<Direction>,
    steps: Vec<Step>,
    position: usize,
    entry: Option<Arc<(Action, usize)>>,
    token: Option<CycleToken>,
    current: bool,
}

impl Selection {
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// What a run would do, without any effect or query.
    pub fn preview(&self) -> Result<Outcome> {
        let steps = self.steps.iter().map(serde_json::to_value);
        Ok(Outcome {
            dry_run: true,
            steps: steps.collect::<Result<_, _>>()?,
            condition: self.action.app_id.clone().map(|app_id| Condition {
                app_id,
                evaluated: false,
            }),
            ..self.outcome()
        })
    }

    fn outcome(&self) -> Outcome {
        Outcome {
            ok: true,
            action_id: self.action_id.clone(),
            label: self.action.label.clone(),
            completed: 0,
            dry_run: false,
            steps: Vec::new(),
            adjustment: self.adjustment,
            condition: None,
            skipped: None,
        }
    }
}

/// The result, serialized as `mx4-linux actions run` prints it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    /// false if the action was skipped.
    pub ok: bool,
    pub action_id: String,
    pub label: String,
    pub completed: usize,
    pub dry_run: bool,
    /// The steps of a preview, or what was performed: never typed text or clipboard content.
    pub steps: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adjustment: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<Condition>,
    #[serde(flatten)]
    pub skipped: Option<Skipped>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Condition {
    pub app_id: String,
    pub evaluated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Skipped {
    pub skipped: bool,
    pub reason: String,
}

/// The operations of the running application, which the command line does not have.
pub trait LocalUtilities {
    /// Called once with all steps, before any of them runs.
    fn preflight(&self, steps: &[Step]) -> Result<()>;
    fn perform(&self, step: &LocalStep, guard: &Guard) -> Result<()>;
}

type Launch = Box<dyn Fn(&str) -> Result<()> + Send + Sync>;

/// Runs actions. Keep one for the whole session: it owns the virtual keyboard.
pub struct Executor {
    pub niri: Niri,
    pub input: Input,
    launch: Launch,
}

impl Executor {
    /// `launch` opens the installed application with this desktop ID (GIO, in the app crate).
    pub fn new(launch: impl Fn(&str) -> Result<()> + Send + Sync + 'static) -> Self {
        Executor {
            niri: Niri::default(),
            input: Input::default(),
            launch: Box::new(launch),
        }
    }

    /// Run the selected steps on this thread.
    ///
    /// `cancelled` gets the number of completed steps and is asked before, between and during
    /// steps. A toggle advances only after a complete run.
    pub fn execute(
        &self,
        selection: &Selection,
        toggles: &ToggleState,
        cancelled: &dyn Fn(usize) -> bool,
        local: Option<&dyn LocalUtilities>,
    ) -> Result<Outcome> {
        let completed = Cell::new(0);
        let cancelled = || cancelled(completed.get());
        let guard = Guard::new(&cancelled, Duration::from_secs(MAX_RUN_SECONDS));
        let mut outcome = selection.outcome();
        let result = self.run(selection, &guard, local, &completed, &mut outcome);
        outcome.completed = completed.get();
        if let Err(error) = result {
            bail!(
                "Smart Action {} stopped after {}/{} steps: {error}",
                quoted(&outcome.label),
                outcome.completed,
                selection.steps.len()
            );
        }
        if outcome.ok {
            toggles.advance(selection);
        }
        Ok(outcome)
    }

    fn run(
        &self,
        selection: &Selection,
        guard: &Guard,
        local: Option<&dyn LocalUtilities>,
        completed: &Cell<usize>,
        outcome: &mut Outcome,
    ) -> Result<()> {
        guard.check()?;
        if let Some(app_id) = &selection.action.app_id {
            let focused = self.niri.focused_window();
            if focused.is_none_or(|window| window.app_id != *app_id) {
                outcome.ok = false;
                outcome.skipped = Some(Skipped {
                    skipped: true,
                    reason: format!("Requires focused app_id {}.", quoted(app_id)),
                });
                return Ok(());
            }
        }
        let steps = &selection.steps;
        if steps.iter().any(|step| matches!(step, Step::Local(_))) {
            local.context(NO_CONTROLLER)?.preflight(steps)?;
        }
        for step in steps {
            guard.check()?;
            outcome.steps.push(self.step(step, guard, local)?);
            completed.set(completed.get() + 1);
        }
        guard.check()
    }

    fn step(
        &self,
        step: &Step,
        guard: &Guard,
        local: Option<&dyn LocalUtilities>,
    ) -> Result<Value> {
        let mut performed = json!({"type": step.kind()});
        match step {
            Step::Niri { action, args } => {
                let args = args.as_deref().unwrap_or_default();
                self.niri.action(action, args, guard.timeout())?;
            }
            Step::Application { desktop_id } => {
                (self.launch)(desktop_id)?;
                performed["desktop_id"] = desktop_id.as_str().into();
            }
            Step::Command { argv } => performed["pid"] = launch_command(argv)?.into(),
            Step::Shortcut { keys } => self.input.shortcut(keys, guard)?,
            Step::Text { text } => self.input.text(text, guard)?,
            Step::Date { format } => {
                let text = utilities::date_text(*format, Local::now().fixed_offset());
                self.input.text(&text, guard).map_err(|error| {
                    // Keep the cause for diagnosis, but never echo the text from a helper's output.
                    let reason = error.to_string().replace(&text, "<date>");
                    anyhow!("Date text could not be inserted; input may be partial: {reason}")
                })?;
            }
            Step::Clipboard { operation } => self.input.clipboard(*operation, guard)?,
            Step::Pointer(step) => pointer::perform(*step, guard)?,
            Step::Local(operation) => {
                local.context(NO_CONTROLLER)?.perform(operation, guard)?;
                performed["operation"] = serde_json::to_value(operation)?["operation"].take();
                if *operation == LocalStep::Bell {
                    performed["requested"] = true.into();
                }
            }
            Step::Delay { milliseconds } => {
                guard.delay(Duration::from_millis((*milliseconds).into()))?;
            }
        }
        Ok(performed)
    }
}

const NO_CONTROLLER: &str = "Local utilities require the native controller.";

/// Start a program in its own session and return its process ID.
fn launch_command(argv: &[String]) -> Result<u32> {
    let (program, arguments) = argv.split_first().context("Cannot launch: no command.")?;
    let mut child = utilities::own_session(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| anyhow!("Cannot launch {program}: {error}"))?;
    let pid = child.id();
    // Reap a launched app when it exits; a long-lived terminal must not block the next step or
    // leave zombies in this process.
    let _ = thread::Builder::new()
        .name("mx4-action-child".to_owned())
        .spawn(move || child.wait());
    Ok(pid)
}

#[cfg(test)]
mod tests;

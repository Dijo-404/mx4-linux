//! The edited routines as text, without any widget.

use anyhow::Result;
use indexmap::IndexMap;
use mx4_core::config::{Action, Config, Step};
use serde_json::Value;

/// The step kinds that the builder can edit. Others need the JSON view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepKind {
    Shortcut,
    Command,
    Text,
    Delay,
    Niri,
    Application,
}

/// One step as the user types it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepForm {
    pub kind: StepKind,
    pub value: String,
    /// The arguments of a niri action.
    pub extra: String,
}

/// How the steps of a draft are edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Steps {
    Form(Vec<StepForm>),
    Json(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Draft {
    pub id: String,
    pub label: String,
    /// Empty for every application.
    pub app_id: String,
    pub steps: Steps,
}

/// The drafts by the action IDs that the edited document uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Drafts(pub IndexMap<String, Draft>);

/// A draft that cannot be saved, so that the editor can show it.
#[derive(Debug)]
pub(super) struct DraftError {
    /// The key of the draft.
    pub action_id: String,
    pub message: String,
}

impl Drafts {
    pub fn of(config: &Config) -> Self {
        // SKELETON: labels only.
        let draft = |(id, action): (&String, &Action)| {
            let draft = Draft {
                id: id.clone(),
                label: action.label.clone(),
                app_id: action.app_id.clone().unwrap_or_default(),
                steps: Steps::Form(Vec::new()),
            };
            (id.clone(), draft)
        };
        Self(config.actions.iter().map(draft).collect())
    }

    /// The key of the first draft.
    pub fn first(&self) -> Option<&str> {
        self.0.keys().next().map(String::as_str)
    }

    /// The document with all drafts, their renames followed in every assignment and profile.
    pub fn candidate(&self, config: &Config) -> Result<Config, DraftError> {
        todo!("agent editor: _candidate")
    }
}

/// Represent a step as editable text without changing its data; `None` if the builder cannot.
pub(super) fn step_form(step: &Step) -> Option<StepForm> {
    todo!("agent editor: _step_values, with shlex.join")
}

/// Parse a form. Command text becomes literal arguments, never a shell command. The result is raw
/// JSON, so that `Config::from_value` reports its mistakes as before.
pub(super) fn form_step(form: &StepForm) -> Result<Value> {
    todo!("agent editor: _values_step")
}

/// Remove a routine: ring positions fall back to `fallback`, bindings and group entries go away.
pub(super) fn remove_action(config: &mut Config, action_id: &str, fallback: &str) {
    todo!("agent editor: answered() of _delete_selected")
}

/// Apply only the fields edited here onto the latest file: bound routines and the command line may
/// have changed others since the editor opened.
pub(super) fn merge(document: &mut Config, candidate: &Config, opened: &Config) -> Result<()> {
    todo!("agent editor: merge() of _save")
}

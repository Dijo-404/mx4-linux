//! The edited routines as text, without any widget.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow};
use indexmap::IndexMap;
use mx4_core::config::{
    Action, ButtonBindings, Config, RingGroups, Step, quoted, split_command, valid_action_id,
};
use serde_json::{Value, json};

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

impl StepKind {
    /// In the order of the list that adds a step.
    pub const ALL: [Self; 6] = [
        Self::Shortcut,
        Self::Command,
        Self::Text,
        Self::Delay,
        Self::Niri,
        Self::Application,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Shortcut => "Keyboard shortcut",
            Self::Command => "Run command",
            Self::Text => "Insert text",
            Self::Delay => "Wait",
            Self::Niri => "Niri desktop action",
            Self::Application => "Open application",
        }
    }

    /// What a new step holds; `None` if the user has to choose an application first.
    pub fn example(self) -> Option<StepForm> {
        let value = match self {
            Self::Shortcut => "CTRL + C".to_owned(),
            Self::Command => {
                let home = std::env::home_dir().unwrap_or_else(|| "/".into());
                join_command(&["xdg-open".to_owned(), home.to_string_lossy().into_owned()])
            }
            Self::Text => "Hello".to_owned(),
            Self::Delay => "150".to_owned(),
            Self::Niri => "toggle-overview".to_owned(),
            Self::Application => return None,
        };
        Some(StepForm::new(self, value))
    }
}

/// One step as the user types it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepForm {
    pub kind: StepKind,
    pub value: String,
    /// The arguments of a niri action.
    pub extra: String,
}

impl StepForm {
    pub fn new(kind: StepKind, value: String) -> Self {
        let extra = String::new();
        Self { kind, value, extra }
    }

    /// One line for the closed row.
    pub fn summary(&self) -> String {
        let mut text = self.value.replace('\n', " ↵ ");
        if self.kind == StepKind::Delay {
            text += " ms";
        }
        if text.is_empty() {
            return "Needs a value".to_owned();
        }
        text.chars().take(100).collect()
    }
}

/// How the steps of a draft are edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Steps {
    Form(Vec<StepForm>),
    Json(String),
}

impl Steps {
    /// Fields for the builder, or JSON if it does not know one of the steps.
    pub fn of(steps: &[Step]) -> Result<Self> {
        Ok(match steps.iter().map(step_form).collect() {
            Some(forms) => Self::Form(forms),
            None => Self::Json(serde_json::to_string_pretty(steps)?),
        })
    }

    /// The steps as raw JSON, not validated yet.
    pub fn value(&self) -> Result<Value> {
        match self {
            Self::Json(text) => Ok(serde_json::from_str(text)?),
            Self::Form(forms) => (1..)
                .zip(forms)
                .map(|(number, form)| {
                    form_step(form).map_err(|error| {
                        anyhow!("Step {number}: {error}. Check the field and any quotation marks.")
                    })
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Draft {
    pub id: String,
    pub label: String,
    /// Empty for every application.
    pub app_id: String,
    pub steps: Steps,
}

impl Draft {
    fn of(id: &str, action: &Action) -> Result<Self> {
        Ok(Self {
            id: id.to_owned(),
            label: action.label.clone(),
            app_id: action.app_id.clone().unwrap_or_default(),
            steps: Steps::of(&action.steps)?,
        })
    }

    /// For the lists of routines.
    pub fn title(&self) -> &str {
        if self.label.is_empty() {
            "Untitled routine"
        } else {
            &self.label
        }
    }
}

/// The drafts by the action IDs that the edited document uses, which has an action for each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Drafts(pub IndexMap<String, Draft>);

/// A draft that cannot be saved, so that the editor can show it.
#[derive(Debug)]
pub(super) struct DraftError {
    /// The key of the draft.
    pub action_id: String,
    pub message: String,
}

/// Where the user has to correct a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Name,
    Id,
    Steps,
}

impl Drafts {
    pub fn of(config: &Config) -> Result<Self> {
        let actions = config.actions.iter();
        actions
            .map(|(id, action)| Ok((id.clone(), Draft::of(id, action)?)))
            .collect::<Result<_>>()
            .map(Self)
    }

    /// The key of the first draft.
    pub fn first(&self) -> Option<&str> {
        self.0.keys().next().map(String::as_str)
    }

    /// The routine that takes over the ring positions of a deleted one.
    pub fn fallback(&self, action_id: &str) -> Option<&str> {
        let mut keys = self.0.keys().map(String::as_str);
        keys.find(|key| *key != action_id)
    }

    /// Add a routine under the first free `prefix-NUMBER`, also to the document, and return its key.
    pub fn add(
        &mut self,
        config: &mut Config,
        prefix: &str,
        label: &str,
        steps: Vec<Step>,
    ) -> Result<String> {
        let keys = self.0.keys().chain(self.0.values().map(|draft| &draft.id));
        let used: HashSet<&String> = keys.collect();
        let id = (1..)
            .map(|number| format!("{prefix}-{number}"))
            .find(|id| !used.contains(id))
            .context("No action ID is free.")?;
        let action = Action {
            label: label.chars().take(80).collect(),
            icon: None,
            steps,
            adjustment: None,
            toggle_steps: None,
            app_id: None,
        };
        self.0.insert(id.clone(), Draft::of(&id, &action)?);
        config.actions.insert(id.clone(), action);
        Ok(id)
    }

    /// What is wrong with a draft, for the message next to the field.
    pub fn check(&self, config: &Config, key: &str) -> Result<(), (Field, String)> {
        let Some(draft) = self.0.get(key) else {
            return Ok(());
        };
        self.check_details(key, draft)?;
        let action =
            steps_value(config, key, draft).and_then(|steps| finish(config, key, draft, steps));
        action
            .map(drop)
            .map_err(|error| (Field::Steps, reason(&error)))
    }

    fn check_details(&self, key: &str, draft: &Draft) -> Result<(), (Field, String)> {
        let (field, message) = if draft.label.is_empty() {
            (Field::Name, "Give this routine a name.")
        } else if !valid_action_id(&draft.id) {
            (
                Field::Id,
                "Use 1–64 lowercase letters, numbers, hyphens or underscores for the action ID.",
            )
        } else if (self.0.iter()).any(|(other, value)| other != key && value.id == draft.id) {
            (
                Field::Id,
                "This action ID already belongs to another routine. Choose a unique ID.",
            )
        } else {
            return Ok(());
        };
        Err((field, message.to_owned()))
    }

    /// The document with all drafts, their renames followed in every assignment and profile.
    pub fn candidate(&self, config: &Config) -> Result<Config, DraftError> {
        let mut candidate = config.clone();
        candidate.actions.clear();
        for (key, draft) in &self.0 {
            let failed = |message| DraftError {
                action_id: key.clone(),
                message,
            };
            self.check_details(key, draft)
                .map_err(|(_, message)| failed(message))?;
            let steps = steps_value(config, key, draft).map_err(|error| {
                let label = if draft.label.is_empty() {
                    key
                } else {
                    &draft.label
                };
                failed(format!("Cannot read steps for {label}: {error}"))
            })?;
            let action =
                finish(config, key, draft, steps).map_err(|error| failed(reason(&error)))?;
            candidate.actions.insert(draft.id.clone(), action);
        }
        each_assignment(&mut candidate, |ring, bindings, groups| {
            let grouped = groups.iter_mut().flat_map(IndexMap::values_mut).flatten();
            for id in ring.iter_mut().chain(bindings.values_mut()).chain(grouped) {
                if let Some(draft) = self.0.get(id.as_str()) {
                    id.clone_from(&draft.id);
                }
            }
        });
        Ok(candidate)
    }
}

/// The message without the introduction that only makes sense for a whole file.
pub(super) fn reason(error: &anyhow::Error) -> String {
    let text = error.to_string();
    match text.strip_prefix("Invalid desktop configuration: ") {
        Some(reason) => reason.to_owned(),
        None => text,
    }
}

/// Steps that were not edited stay exactly as the file has them: the form would add an empty list
/// of niri arguments, for example, and saving would then replace what others changed meanwhile.
fn steps_value(config: &Config, key: &str, draft: &Draft) -> Result<Value> {
    if let Some(action) = config.actions.get(key)
        && Steps::of(&action.steps)? == draft.steps
    {
        return Ok(serde_json::to_value(&action.steps)?);
    }
    draft.steps.value()
}

/// Validate a draft as the only action of the document, so that neither the unfinished renames of
/// others nor the limit of actions interfere. Its icon, adjustment and toggle steps are kept.
fn finish(config: &Config, key: &str, draft: &Draft, steps: Value) -> Result<Action> {
    let action = config.actions.get(key);
    let mut action = action.cloned().context("The routine no longer exists.")?;
    action.label.clone_from(&draft.label);
    action.app_id = (!draft.app_id.is_empty()).then(|| draft.app_id.clone());
    let mut action = serde_json::to_value(action)?;
    action["steps"] = steps;

    let mut alone = config.clone();
    alone.actions.clear();
    each_assignment(&mut alone, |ring, bindings, groups| {
        ring.fill(draft.id.clone());
        bindings.clear();
        *groups = None;
    });
    let mut document = serde_json::to_value(alone)?;
    document["actions"] = json!({ &draft.id: action });
    let mut document = Config::from_value(document)?;
    let action = document.actions.swap_remove(&draft.id);
    action.context("The routine no longer exists.")
}

/// Change the assignments of the document and of every profile.
fn each_assignment(
    config: &mut Config,
    mut change: impl FnMut(&mut Vec<String>, &mut ButtonBindings, &mut Option<RingGroups>),
) {
    change(
        &mut config.ring,
        &mut config.button_bindings,
        &mut config.ring_groups,
    );
    let profiles = config.assignment_profiles.iter_mut();
    for profile in profiles.flat_map(IndexMap::values_mut) {
        change(
            &mut profile.ring,
            &mut profile.button_bindings,
            &mut profile.ring_groups,
        );
    }
}

/// Represent a step as editable text without changing its data; `None` if the builder cannot.
pub(super) fn step_form(step: &Step) -> Option<StepForm> {
    let (kind, value) = match step {
        Step::Shortcut { keys } => (StepKind::Shortcut, keys.join(" + ")),
        Step::Command { argv } => (StepKind::Command, join_command(argv)),
        Step::Application { desktop_id } => (StepKind::Application, desktop_id.clone()),
        Step::Text { text } => (StepKind::Text, text.clone()),
        Step::Delay { milliseconds } => (StepKind::Delay, milliseconds.to_string()),
        Step::Niri { action, args } => {
            let extra = join_command(args.as_deref().unwrap_or_default());
            let form = StepForm::new(StepKind::Niri, action.clone());
            return Some(StepForm { extra, ..form });
        }
        Step::Date { .. } | Step::Pointer(_) | Step::Clipboard { .. } | Step::Local(_) => {
            return None;
        }
    };
    Some(StepForm::new(kind, value))
}

/// Parse a form. Command text becomes literal arguments, never a shell command. The result is raw
/// JSON, so that `Config::from_value` reports its mistakes as before.
pub(super) fn form_step(form: &StepForm) -> Result<Value> {
    let value = &form.value;
    Ok(match form.kind {
        StepKind::Shortcut => {
            let keys = value.split('+').map(|key| key.trim().to_uppercase());
            let keys: Vec<_> = keys.filter(|key| !key.is_empty()).collect();
            json!({"type": "shortcut", "keys": keys})
        }
        StepKind::Command => json!({"type": "command", "argv": split_command(value)?}),
        StepKind::Application => json!({"type": "application", "desktop_id": value}),
        StepKind::Text => json!({"type": "text", "text": value}),
        StepKind::Delay => {
            let milliseconds: i64 = value
                .trim()
                .parse()
                .map_err(|_| anyhow!("{} is not a whole number", quoted(value)))?;
            json!({"type": "delay", "milliseconds": milliseconds})
        }
        StepKind::Niri => {
            json!({"type": "niri", "action": value, "args": split_command(&form.extra)?})
        }
    })
}

/// The inverse of [`split_command`].
fn join_command(arguments: &[String]) -> String {
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte);
    let quote = |argument: &String| {
        if !argument.is_empty() && argument.bytes().all(safe) {
            argument.clone()
        } else {
            format!("'{}'", argument.replace('\'', r#"'"'"'"#))
        }
    };
    let arguments: Vec<_> = arguments.iter().map(quote).collect();
    arguments.join(" ")
}

/// The starting points for a new routine.
pub(super) const TEMPLATES: [&str; 4] = [
    "Keyboard shortcut",
    "Open application",
    "Insert text",
    "Multiple steps",
];

/// The ID prefix, name and steps of a template; `None` if the user has to choose an application.
pub(super) fn template(index: usize) -> Option<(&'static str, &'static str, Vec<Step>)> {
    let control = |key: &str| Step::Shortcut {
        keys: vec!["CTRL".to_owned(), key.to_owned()],
    };
    Some(match index {
        0 => ("shortcut", "Keyboard shortcut", vec![control("C")]),
        2 => {
            let text = "Hello from MX4 Linux".to_owned();
            ("text", "Insert text", vec![Step::Text { text }])
        }
        3 => {
            let milliseconds = 150;
            let wait = Step::Delay { milliseconds };
            let steps = vec![control("C"), wait, control("V")];
            ("routine", "Copy and paste", steps)
        }
        _ => return None,
    })
}

/// Remove a routine: ring positions fall back to `fallback`, bindings and group entries go away.
pub(super) fn remove_action(config: &mut Config, action_id: &str, fallback: &str) {
    config.actions.shift_remove(action_id);
    each_assignment(config, |ring, bindings, groups| {
        for id in ring.iter_mut().filter(|id| *id == action_id) {
            *id = fallback.to_owned();
        }
        bindings.retain(|_, id| id != action_id);
        if let Some(groups) = groups {
            for children in groups.values_mut() {
                children.retain(|id| id != action_id);
            }
            groups.retain(|_, children| !children.is_empty());
        }
    });
}

/// Apply only the fields edited here onto the latest file: bound routines and the command line may
/// have changed others since the editor opened. The caller validates the result.
pub(super) fn merge(document: &mut Config, candidate: &Config, opened: &Config) -> Result<()> {
    let (Value::Object(mut latest), Value::Object(candidate), Value::Object(opened)) = (
        serde_json::to_value(&*document)?,
        serde_json::to_value(candidate)?,
        serde_json::to_value(opened)?,
    ) else {
        return Ok(()); // A `Config` is always an object.
    };
    for key in opened.keys().filter(|key| !candidate.contains_key(*key)) {
        latest.shift_remove(key);
    }
    for (key, value) in candidate {
        if opened.get(&key) != Some(&value) {
            latest.insert(key, value);
        }
    }
    *document = serde_json::from_value(latest.into())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use mx4_core::config::{MAX_ACTIONS, default_config, validate_config};

    use super::*;

    fn config(fields: Value) -> Config {
        let mut document = serde_json::to_value(default_config()).unwrap();
        for (key, value) in fields.as_object().unwrap() {
            document[key] = value.clone();
        }
        Config::from_value(document).unwrap()
    }

    fn edit<'a>(drafts: &'a mut Drafts, key: &str) -> &'a mut Draft {
        drafts.0.get_mut(key).unwrap()
    }

    #[test]
    fn step_fields_preserve_values_and_literal_arguments() {
        for step in [
            json!({"type": "shortcut", "keys": ["CTRL", "SHIFT", "S"]}),
            json!({"type": "command", "argv": ["kitty", "--title", "Hello $(touch nope)", "", "it's \"\\"]}),
            json!({"type": "application", "desktop_id": "org.example.Editor.desktop"}),
            json!({"type": "text", "text": "Hello\n世界"}),
            json!({"type": "delay", "milliseconds": 150}),
            json!({"type": "niri", "action": "focus-workspace", "args": ["work space"]}),
        ] {
            let form = step_form(&serde_json::from_value(step.clone()).unwrap()).unwrap();
            assert_eq!(form_step(&form).unwrap(), step);
        }
        assert_eq!(
            join_command(&["a b".into(), "x=1".into(), "it's".into()]),
            r#"'a b' x=1 'it'"'"'s'"#
        );
    }

    #[test]
    fn typed_steps_are_read_leniently_and_mistakes_name_the_step() {
        let form = |kind, value: &str| StepForm::new(kind, value.to_owned());
        let read = |kind, value| form_step(&form(kind, value)).unwrap();
        assert_eq!(
            read(StepKind::Shortcut, " ctrl +c+ ")["keys"],
            json!(["CTRL", "C"])
        );
        assert_eq!(read(StepKind::Delay, " 20 ")["milliseconds"], 20);
        for (kind, value, message) in [
            (StepKind::Delay, "soon", "'soon' is not a whole number"),
            (StepKind::Command, "kitty \"x", "No closing quotation"),
        ] {
            let steps = Steps::Form(vec![form(StepKind::Text, "x"), form(kind, value)]);
            assert_eq!(
                steps.value().unwrap_err().to_string(),
                format!("Step 2: {message}. Check the field and any quotation marks.")
            );
        }
    }

    #[test]
    fn summaries_are_one_short_line() {
        for (kind, value, summary) in [
            (StepKind::Text, "a\nb", "a ↵ b".to_owned()),
            (StepKind::Delay, "150", "150 ms".to_owned()),
            (StepKind::Niri, "", "Needs a value".to_owned()),
            (StepKind::Text, &"é".repeat(101), "é".repeat(100)),
        ] {
            assert_eq!(StepForm::new(kind, value.to_owned()).summary(), summary);
        }
    }

    #[test]
    fn every_template_and_example_is_a_valid_routine() {
        let mut config = default_config();
        let mut drafts = Drafts::of(&config).unwrap();
        for (index, name) in TEMPLATES.into_iter().enumerate() {
            let template = template(index);
            assert_eq!(template.is_none(), name == "Open application");
            if let Some((prefix, label, steps)) = template {
                drafts.add(&mut config, prefix, label, steps).unwrap();
            }
        }
        let examples: Vec<_> = StepKind::ALL
            .iter()
            .filter_map(|kind| kind.example())
            .collect();
        assert_eq!(examples.len(), 5);
        edit(&mut drafts, "copy").steps = Steps::Form(examples);
        validate_config(&drafts.candidate(&config).unwrap()).unwrap();
    }

    #[test]
    fn new_routines_avoid_the_ids_of_documents_and_of_edited_fields() {
        let mut config = default_config();
        let mut drafts = Drafts::of(&config).unwrap();
        edit(&mut drafts, "copy").id = "text-1".to_owned();
        let label = "é".repeat(90);
        let mut add = || drafts.add(&mut config, "text", &label, vec![]).unwrap();
        assert_eq!([add(), add()], ["text-2", "text-3"]);
        assert_eq!(config.actions["text-3"].label.chars().count(), 80);
    }

    #[test]
    fn renames_and_deletion_reach_groups_buttons_and_profiles() {
        let assignments = json!({
            "ring": ["copy", "undo", "copy", "copy", "copy", "copy", "copy", "copy"],
            "button_bindings": {"83": "copy", "86": "paste"},
            "ring_groups": {"0": ["copy", "paste"], "1": ["copy"]},
        });
        let mut profile = assignments.clone();
        profile["label"] = json!("Terminal");
        profile["app_id"] = json!("kitty");
        let mut fields = assignments;
        fields["assignment_profiles"] = json!({ "term": profile });
        let mut config = config(fields);
        let mut drafts = Drafts::of(&config).unwrap();
        edit(&mut drafts, "copy").id = "copy-x".to_owned();
        let candidate = drafts.candidate(&config).unwrap();
        validate_config(&candidate).unwrap();
        assert!(
            candidate.actions.contains_key("copy-x") && !candidate.actions.contains_key("copy")
        );
        let scopes = |config: &Config| {
            let profile = config.assignment_profiles.as_ref().unwrap()["term"].clone();
            [
                (
                    config.ring.clone(),
                    config.button_bindings.clone(),
                    config.ring_groups.clone(),
                ),
                (profile.ring, profile.button_bindings, profile.ring_groups),
            ]
        };
        for (ring, bindings, groups) in scopes(&candidate) {
            assert_eq!(ring[..3], ["copy-x", "undo", "copy-x"]);
            assert_eq!(json!(bindings), json!({"83": "copy-x", "86": "paste"}));
            assert_eq!(
                json!(groups),
                json!({"0": ["copy-x", "paste"], "1": ["copy-x"]})
            );
        }

        assert_eq!(drafts.fallback("copy"), Some("overview"));
        assert_eq!(drafts.fallback("overview"), Some("screenshot"));
        drafts.0.shift_remove("copy");
        remove_action(&mut config, "copy", "overview");
        let candidate = drafts.candidate(&config).unwrap();
        validate_config(&candidate).unwrap();
        for (ring, bindings, groups) in scopes(&candidate) {
            assert_eq!(ring[..3], ["overview", "undo", "overview"]);
            assert_eq!(json!(bindings), json!({"86": "paste"}));
            assert_eq!(json!(groups), json!({"0": ["paste"]}));
        }
    }

    #[test]
    fn swapped_ids_are_no_conflict_and_a_shared_one_is() {
        let config = config(json!({"ring_groups": {"0": ["copy", "paste"]}}));
        let mut drafts = Drafts::of(&config).unwrap();
        edit(&mut drafts, "copy").id = "paste".to_owned();
        assert_eq!(drafts.check(&config, "copy").unwrap_err().0, Field::Id);
        assert!(drafts.candidate(&config).is_err());
        edit(&mut drafts, "paste").id = "copy".to_owned();
        assert_eq!(drafts.check(&config, "copy"), Ok(()));
        let candidate = drafts.candidate(&config).unwrap();
        assert_eq!(candidate.actions["paste"].label, "Copy");
        assert_eq!(candidate.ring_groups.unwrap()[&0], ["paste", "copy"]);
    }

    #[test]
    fn a_full_document_can_still_rename_a_routine() {
        let mut config = default_config();
        let mut drafts = Drafts::of(&config).unwrap();
        while drafts.0.len() < MAX_ACTIONS {
            let steps = vec![Step::Delay { milliseconds: 0 }];
            drafts.add(&mut config, "extra", "Extra", steps).unwrap();
        }
        edit(&mut drafts, "copy").id = "copy-x".to_owned();
        assert_eq!(drafts.check(&config, "copy"), Ok(()));
        validate_config(&drafts.candidate(&config).unwrap()).unwrap();
    }

    #[test]
    fn what_the_builder_does_not_show_survives() {
        let mut config = config(json!({"assignment_profiles": {"work": {
            "label": "Work", "app_id": "*", "ring": default_config().ring,
            "button_bindings": {}, "ring_button": null,
        }}}));
        // Python wrote an empty list as soon as such a routine was selected.
        config.actions["overview"].steps = vec![Step::Niri {
            action: "toggle-overview".to_owned(),
            args: None,
        }];
        config.actions["copy"] = serde_json::from_value(json!({
            "label": "Copy",
            "icon": "edit-copy-symbolic",
            "steps": [{"type": "local", "operation": "switch-profile", "profile_id": "work"}],
            "adjustment": {
                "increase": [{"type": "clipboard", "operation": "upper"}],
                "decrease": [{"type": "clipboard", "operation": "lower"}],
            },
            "toggle_steps": [[{"type": "date", "format": "moon-phase"}]],
        }))
        .unwrap();
        let mut drafts = Drafts::of(&config).unwrap();
        assert!(matches!(drafts.0["copy"].steps, Steps::Json(_)));
        assert_eq!(drafts.candidate(&config).unwrap(), config);
        edit(&mut drafts, "copy").label = "New label".to_owned();
        edit(&mut drafts, "copy").app_id = "kitty".to_owned();
        let mut expected = config.clone();
        expected.actions["copy"].label = "New label".to_owned();
        expected.actions["copy"].app_id = Some("kitty".to_owned());
        assert_eq!(drafts.candidate(&config).unwrap(), expected);
        edit(&mut drafts, "copy").app_id.clear();
        expected.actions["copy"].app_id = None;
        assert_eq!(drafts.candidate(&config).unwrap(), expected);
    }

    #[test]
    fn mistakes_are_reported_for_their_field_without_the_introduction() {
        let config = default_config();
        let unknown = "shortcut step 1 of copy: Unknown shortcut key 'NOPE'; use Linux KEY_* names or CTRL, ALT, SHIFT, SUPER.";
        type Mistake = fn(&mut Draft);
        let cases: [(Mistake, Field, &str, Option<&str>); 6] = [
            (
                |draft| draft.label.clear(),
                Field::Name,
                "Give this routine a name.",
                None,
            ),
            (
                |draft| draft.id = "Copy".to_owned(),
                Field::Id,
                "Use 1–64 lowercase letters, numbers, hyphens or underscores for the action ID.",
                None,
            ),
            (
                |draft| draft.id = "paste".to_owned(),
                Field::Id,
                "This action ID already belongs to another routine. Choose a unique ID.",
                None,
            ),
            (
                |draft| {
                    draft.steps =
                        Steps::Form(vec![StepForm::new(StepKind::Shortcut, "nope".to_owned())]);
                },
                Field::Steps,
                unknown,
                None,
            ),
            (
                |draft| draft.steps = Steps::Form(vec![]),
                Field::Steps,
                "action copy needs 1–64 steps.",
                None,
            ),
            (
                |draft| draft.steps = Steps::Json("[{".to_owned()),
                Field::Steps,
                "EOF while parsing an object at line 1 column 2",
                Some("Cannot read steps for Copy: EOF while parsing an object at line 1 column 2"),
            ),
        ];
        for (mistake, field, message, save) in cases {
            let mut drafts = Drafts::of(&config).unwrap();
            mistake(edit(&mut drafts, "copy"));
            assert_eq!(
                drafts.check(&config, "copy"),
                Err((field, message.to_owned()))
            );
            let error = drafts.candidate(&config).unwrap_err();
            assert_eq!(error.message, save.unwrap_or(message));
        }
    }

    #[test]
    fn saving_replaces_only_what_was_edited() {
        let opened = config(json!({"ring_groups": {"2": ["copy"]}, "adapt_to_app": true}));
        let mut candidate = opened.clone();
        candidate.ring[0] = "copy".to_owned();
        candidate.ring_groups = None;
        let mut latest = opened.clone();
        latest.adapt_to_app = Some(false);
        latest.actions["copy"].label = "Renamed elsewhere".to_owned();
        let mut expected = latest.clone();
        expected.ring[0] = "copy".to_owned();
        expected.ring_groups = None;
        merge(&mut latest, &candidate, &opened).unwrap();
        assert_eq!(latest, expected);
    }
}

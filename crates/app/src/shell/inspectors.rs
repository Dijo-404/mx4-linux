//! The bodies of the inspector: the settings of every control that the mouse reports.

use std::collections::HashMap;
use std::rc::Weak;

use adw::prelude::*;
use gtk::glib;
use mx4_core::config::{ButtonAssignment, Config, HapticSource};
use mx4_core::profiles::{Domain, KeyChoices, Setting};
use serde_json::Value;

use crate::backend::Device;
use crate::controller::EditorPage;
use crate::mouse_view::BUTTONS;
use crate::preference::Preference;
use crate::route::{Route, Target};
use crate::widgets::{self, button, label, link_row};
use crate::window::Window;

use super::pages::{self, PreferenceRow};
use super::{Shell, link_to, with_window};

/// The page of the Settings route, which belongs to no control.
pub(super) const DEVICE_SETTINGS: &str = "device-settings";

/// Outlined buttons below a list align with the fields in its rows.
const FIELD_MARGIN: i32 = 6;

/// A control, the heading and the description of its page, and the settings on it.
type Group = (Target, &'static str, &'static str, &'static [&'static str]);

const GROUPS: [Group; 5] = [
    (
        Target::Pointer,
        "Pointer resolution",
        "Choose a resolution reported by this mouse.",
        &["dpi"],
    ),
    (
        Target::Wheel,
        "Scroll wheel",
        "Changes apply after the mouse confirms its new value.",
        &[
            "scroll-ratchet",
            "scroll-ratchet-torque",
            "hires-smooth-invert",
            "hires-smooth-resolution",
            "smart-shift",
        ],
    ),
    (
        Target::Thumb,
        "Horizontal scrolling",
        "Reverse horizontal scrolling with the thumb wheel.",
        &["thumb-scroll-invert"],
    ),
    (
        Target::Pressure,
        "Supported pressure threshold",
        "Choose how firmly you press the haptic panel. Advanced values use the range reported by this mouse.",
        &["force-sensing"],
    ),
    (
        Target::Haptics,
        "Physical mouse feedback",
        "Strength is a continuous hardware value. Preview sends one supported waveform.",
        &["haptic-level", "haptic-play"],
    ),
];

pub(super) struct Inspectors {
    pub stack: gtk::Stack,
    /// The body of every control that this mouse has.
    pub targets: HashMap<Target, gtk::Box>,
    pub bindings: Vec<Binding>,
    pub presets: Option<Presets>,
    /// Local feedback, saved in `desktop.json`.
    pub preferences: Vec<PreferenceRow>,
}

/// The local assignment of one button.
pub(super) struct Binding {
    pub cid: u16,
    pub dropdown: gtk::DropDown,
    pub choices: Vec<ButtonAssignment>,
    /// Blocked while a saved value is shown.
    handler: glib::SignalHandlerId,
}

/// Named pressure thresholds, and which of them the mouse has.
pub(super) struct Presets {
    pub buttons: Vec<(i64, &'static str, gtk::Button)>,
    pub state: gtk::Label,
}

fn new_page(stack: &gtk::Stack, name: &str) -> gtk::Box {
    let body = widgets::page_box(16, 16);
    stack.add_named(&widgets::scroll(&body), Some(name));
    body
}

/// An outlined button below the lists.
fn field_button(text: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let button = button(text, None, clicked);
    button.add_css_class("mx4-secondary");
    button.set_halign(gtk::Align::Start);
    button.set_margin_start(FIELD_MARGIN);
    button
}

/// The entry of a button in the button mappings.
pub(super) fn key_choices(mapping: &Setting, cid: u16) -> Option<&KeyChoices> {
    match &mapping.domain {
        Domain::MapChoice { keys } => keys.iter().find(|key| key.value == cid),
        _ => None,
    }
}

fn assignment(config: &Config, cid: u16) -> ButtonAssignment {
    if config.ring_button == Some(cid) {
        return ButtonAssignment::ShowRing;
    }
    let action = config.button_bindings.get(&cid);
    action.map_or(ButtonAssignment::Default, |action| {
        ButtonAssignment::Action(action.clone())
    })
}

impl Binding {
    fn position(&self, config: &Config) -> Option<usize> {
        let assigned = assignment(config, self.cid);
        let position = self.choices.iter().position(|choice| *choice == assigned);
        Some(position.unwrap_or(0))
    }

    fn update(&self, config: &Config) {
        self.dropdown.block_signal(&self.handler);
        widgets::select(&self.dropdown, self.position(config));
        self.dropdown.unblock_signal(&self.handler);
    }
}

impl Presets {
    pub fn update(&self, value: Option<i64>) {
        // Of equal thresholds, the last one counts.
        let current = self.buttons.iter().rposition(|(t, ..)| Some(*t) == value);
        for (index, (_, _, button)) in self.buttons.iter().enumerate() {
            if Some(index) == current {
                button.add_css_class("suggested-action");
            } else {
                button.remove_css_class("suggested-action");
            }
        }
        let name = current.map_or("Custom", |index| self.buttons[index].1);
        self.state.set_text(&format!("Current: {name}"));
    }
}

impl Inspectors {
    fn page(&mut self, target: Target, description: &str) -> gtk::Box {
        let body = new_page(&self.stack, &target.key());
        body.append(&label(description, Some("mx4-subtle")));
        self.targets.insert(target, body.clone());
        body
    }

    /// Show confirmed values and saved assignments.
    pub fn update(&self, device: &Device, config: Option<&Config>) {
        if let Some(config) = config {
            for binding in &self.bindings {
                binding.update(config);
            }
        }
        if let Some(presets) = &self.presets {
            presets.update(threshold(device));
        }
    }
}

fn threshold(device: &Device) -> Option<i64> {
    device.setting("force-sensing")?.value.as_i64()
}

impl Shell {
    pub(super) fn build_inspectors(&self, window: &Window, device: &Device) -> Inspectors {
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(200)
            .build();
        let settings = new_page(&stack, DEVICE_SETTINGS);
        let hosts = new_page(&stack, &Target::Hosts.key());
        let mut inspectors = Inspectors {
            stack,
            targets: HashMap::from([(Target::Hosts, hosts.clone())]),
            bindings: Vec::new(),
            presets: None,
            preferences: Vec::new(),
        };
        self.build_groups(&mut inspectors, window, device);
        self.build_buttons(&mut inspectors, window, device);
        settings.append(&self.metadata(device));
        window.add_device_policies(&settings, &hosts);
        hosts.append(&field_button(
            "Configure Actions Ring",
            link_to(&self.window, Route::Ring),
        ));
        hosts.append(&label(
            "Switch requests are sent once. The mouse may disconnect; the app does not assume a successful channel change.",
            Some("mx4-subtle"),
        ));
        inspectors
    }

    fn build_groups(&self, inspectors: &mut Inspectors, window: &Window, device: &Device) {
        for (target, title, description, names) in GROUPS {
            let settings: Vec<_> = names.iter().filter_map(|n| device.setting(n)).collect();
            if settings.is_empty() {
                continue;
            }
            let body = inspectors.page(target, description);
            let group = adw::PreferencesGroup::builder().title(title).build();
            if target == Target::Pressure {
                inspectors.presets = presets(&self.window, &body, settings[0]);
                if let Some(presets) = &inspectors.presets {
                    presets.update(threshold(device));
                }
                let advanced = gtk::Expander::builder()
                    .label("Advanced · raw threshold")
                    .child(&group)
                    .build();
                body.append(&advanced);
            } else {
                body.append(&group);
            }
            for setting in settings {
                window.add_setting(&group, setting);
            }
            if target == Target::Haptics {
                inspectors.preferences = self.build_feedback(&body, device);
            }
        }
    }

    fn build_buttons(&self, inspectors: &mut Inspectors, window: &Window, device: &Device) {
        let Some(mapping) = device.setting("reprogrammable-keys") else {
            return;
        };
        let config = self.effective_config();
        for button in &BUTTONS {
            let cid = button.cid;
            let Some(key) = key_choices(mapping, cid) else {
                continue;
            };
            let body = inspectors.page(
                Target::Button(cid),
                "Choose what this control does. Local shortcuts run while mouse integration is enabled.",
            );
            let local = adw::PreferencesGroup::builder()
                .title("Local assignment")
                .build();
            body.append(&local);
            if let Some(config) = &config {
                let binding = self.binding(cid, button.title, config);
                let help = "Default keeps the built-in mouse function.";
                local.add(&widgets::choice_row("Local action", help, &binding.dropdown).row);
                inspectors.bindings.push(binding);
            } else {
                let row = adw::ActionRow::builder()
                    .title("Configuration unavailable")
                    .subtitle("Fix or import a valid local action configuration before assigning shortcuts.")
                    .build();
                local.add(&row);
            }
            let native = adw::PreferencesGroup::builder()
                .title("Built-in mouse function")
                .build();
            let own = Setting {
                domain: Domain::MapChoice {
                    keys: vec![key.clone()],
                },
                ..mapping.clone()
            };
            window.add_setting(&native, &own);
            body.append(&native);
            let edit = move |window: &Window| {
                window.controller.configure(Some(cid), EditorPage::Actions);
            };
            body.append(&field_button(
                "Edit Smart Actions",
                with_window(&self.window, edit),
            ));
        }
    }

    fn binding(&self, cid: u16, title: &str, config: &Config) -> Binding {
        let actions = config.actions.iter();
        let (choices, names): (Vec<_>, Vec<_>) = [
            (ButtonAssignment::Default, "Default"),
            (ButtonAssignment::ShowRing, "Show Actions Ring"),
        ]
        .into_iter()
        .chain(actions.map(|(id, action)| {
            let id = ButtonAssignment::Action(id.clone());
            (id, action.label.as_str())
        }))
        .unzip();
        let name = format!("Local assignment for {title}");
        let dropdown = widgets::bounded_dropdown(&names, &name, 16);
        let offered = choices.clone();
        let handler = dropdown.connect_selected_notify(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |dropdown| {
                let chosen = widgets::selected(dropdown).and_then(|index| offered.get(index));
                if let (Some(window), Some(chosen)) = (shell.window(), chosen) {
                    let app_id = shell.context_app();
                    window.save_button_assignment(cid, chosen.clone(), app_id.as_deref());
                }
            }
        ));
        let binding = Binding {
            cid,
            dropdown,
            choices,
            handler,
        };
        binding.update(config);
        binding
    }

    /// The local feedback events. They need a mouse that offers waveforms.
    fn build_feedback(&self, body: &gtk::Box, device: &Device) -> Vec<PreferenceRow> {
        let config = self.controller.config();
        let config = config.as_deref();
        let waveforms = matches!(
            device.setting("haptic-play").map(|setting| &setting.domain),
            Some(Domain::Choice { choices }) if !choices.is_empty()
        );
        let supported = waveforms && config.is_some();
        let group = adw::PreferencesGroup::builder()
            .title("Local Actions Ring feedback")
            .description(
                "These events belong to MX4 Linux. Physical feedback requires mouse integration.",
            )
            .build();
        body.append(&group);
        let row = |title: &str, active: bool| {
            let row = adw::SwitchRow::builder()
                .title(title)
                .active(active)
                .sensitive(supported)
                .build();
            group.add(&row);
            row
        };
        let feedback = |config: &Config| config.haptic_feedback;
        let master = row("Actions Ring feedback", config.is_some_and(feedback));
        let mut preferences = vec![PreferenceRow::switch(
            &self.window,
            &master,
            feedback,
            Preference::HapticFeedback,
        )];
        // The events mean nothing without the feedback itself.
        let follow = |row: &adw::SwitchRow| {
            if supported {
                master
                    .bind_property("active", row, "sensitive")
                    .sync_create()
                    .build();
            }
        };
        for (source, title) in [
            (HapticSource::Open, "Ring opens"),
            (HapticSource::Hover, "Action hover"),
            (HapticSource::Select, "Action selected"),
            (HapticSource::Complete, "Routine completes"),
        ] {
            let read = move |config: &Config| config.haptic_event(source);
            let row = row(title, config.is_some_and(read));
            follow(&row);
            let change = move |active| Preference::HapticEvent(source, active);
            preferences.push(PreferenceRow::switch(&self.window, &row, read, change));
        }
        let save = |config: &Config| config.haptic_power_save.unwrap_or(false);
        let power = row("Battery saving mode", config.is_some_and(save));
        power.set_subtitle(
            "Suppress local pulses at 10% or lower when a recent numeric battery reading is available.",
        );
        follow(&power);
        preferences.push(PreferenceRow::switch(
            &self.window,
            &power,
            save,
            Preference::HapticPowerSave,
        ));
        body.append(&field_button(
            "Open Actions Ring",
            link_to(&self.window, Route::Ring),
        ));
        preferences
    }

    fn metadata(&self, device: &Device) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("About this mouse")
            .build();
        let row = |title: &str, value: &str| {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(title)
                .subtitle(value)
                .build();
            group.add(&row);
            row
        };
        for (title, value, copied) in [
            ("Device model", Some(device.name.as_str()), true),
            ("Device identifier", device.unit.stable_id.as_deref(), true),
            ("Identity source", device.identity_source.as_deref(), false),
        ] {
            let Some(value) = value else { continue };
            let row = row(title, value);
            row.set_subtitle_selectable(true);
            if copied {
                let (clipboard, value) = (self.widget.clipboard(), value.to_owned());
                let copy = button("Copy", None, move || clipboard.set_text(&value));
                row.add_suffix(&copy);
            }
        }
        row("Connection", &self.connection_summary());
        group.add(&link_row(
            "Local hardware profiles",
            "Save and apply confirmed settings for this mouse.",
            link_to(&self.window, Route::Profiles),
        ));
        group.add(&pages::configuration_link(&self.window));
        group.add(&link_row(
            "Feature guide",
            "",
            link_to(&self.window, Route::Guide),
        ));
        group.add(&link_row(
            "Support",
            "",
            with_window(&self.window, Window::open_support),
        ));
        group
    }
}

/// Buttons for the thresholds that the mouse reports, if it reports sensible ones.
fn presets(window: &Weak<Window>, body: &gtk::Box, setting: &Setting) -> Option<Presets> {
    let Domain::Range {
        minimum,
        maximum,
        default: Some(default),
    } = setting.domain
    else {
        return None;
    };
    if !(minimum..=maximum).contains(&default) {
        return None;
    }
    let row = gtk::Box::builder().spacing(6).homogeneous(true).build();
    let buttons = [
        ("Light", "minimum", minimum),
        ("Medium", "default", default),
        ("Firm", "maximum", maximum),
    ]
    .map(|(name, reported, threshold)| {
        let apply = move |window: &Window| {
            let device = window.current();
            let setting = device.as_ref().and_then(|d| d.setting("force-sensing"));
            if let Some(setting) = setting {
                window.change(setting, Value::from(threshold), None);
            }
        };
        let button = button(name, None, with_window(window, apply));
        button.set_tooltip_text(Some(&format!("Reported {reported}: {threshold}")));
        row.append(&button);
        (threshold, name, button)
    })
    .into();
    body.append(&row);
    let state = label("", Some("mx4-subtle"));
    body.append(&state);
    Some(Presets { buttons, state })
}

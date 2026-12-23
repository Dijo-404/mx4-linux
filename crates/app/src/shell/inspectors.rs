use std::collections::HashMap;
use std::rc::Weak;

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::config::{ButtonAssignment, Config, HapticSource};
use mx4_core::profiles::{Domain, KeyChoices, Setting};
use serde_json::Value;

use crate::backend::Device;
use crate::controller::{Controller, EditorPage};
use crate::mouse_view::BUTTONS;
use crate::preference::Preference;
use crate::route::{Route, Target};
use crate::widgets::{self, button, label};
use crate::window::Window;

use super::pages::PreferenceRow;
use super::{Shell, link_to, with_window};

pub(super) const DEVICE_SETTINGS: &str = "device-settings";

type Group = (Target, &'static str, &'static [&'static str]);

const GROUPS: [Group; 5] = [
    (Target::Pointer, "", &["dpi"]),
    (
        Target::Wheel,
        "",
        &[
            "scroll-ratchet",
            "smart-shift",
            "scroll-ratchet-torque",
            "hires-smooth-invert",
            "hires-smooth-resolution",
        ],
    ),
    (Target::Thumb, "", &["thumb-scroll-invert"]),
    (
        Target::Pressure,
        "Choose how firmly you have to press the haptic panel.",
        &["force-sensing"],
    ),
    (Target::Haptics, "", &["haptic-level", "haptic-play"]),
];

pub(super) struct Inspectors {
    pub stack: gtk::Stack,
    pub targets: HashMap<Target, gtk::Box>,
    pub bindings: Vec<Binding>,
    pub presets: Option<Presets>,
    pub preferences: Vec<PreferenceRow>,
    pub notices: Vec<gtk::Box>,
}

pub(super) struct Binding {
    pub cid: u16,
    pub dropdown: gtk::DropDown,
    choices: Vec<ButtonAssignment>,
    handler: glib::SignalHandlerId,
}

pub(super) struct Presets {
    pub buttons: Vec<(i64, &'static str, gtk::Button)>,
    pub state: gtk::Label,
}

fn new_page(stack: &gtk::Stack, name: &str) -> gtk::Box {
    let body = widgets::page_box(16, 16);
    stack.add_named(&widgets::scroll(&body), Some(name));
    body
}

fn field_button(text: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let button = button(text, None, clicked);
    button.add_css_class("mx4-secondary");
    button.set_halign(gtk::Align::Start);
    button
}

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
    fn update(&self, config: &Config) {
        let assigned = assignment(config, self.cid);
        let position = self.choices.iter().position(|choice| *choice == assigned);
        self.dropdown.block_signal(&self.handler);
        widgets::select(&self.dropdown, position.or(Some(0)));
        self.dropdown.unblock_signal(&self.handler);
    }
}

impl Presets {
    pub fn update(&self, value: Option<i64>) {
        let current = self.buttons.iter().rposition(|(t, ..)| Some(*t) == value);
        for (index, (_, _, button)) in self.buttons.iter().enumerate() {
            widgets::set_css_class(button, "suggested-action", Some(index) == current);
        }
        let name = match (current, value) {
            (Some(index), _) => self.buttons[index].1,
            (None, Some(_)) => "Custom",
            (None, None) => "unknown",
        };
        self.state.set_text(&format!("Current: {name}"));
    }
}

impl Inspectors {
    fn page(&mut self, target: Target, description: &str) -> gtk::Box {
        let body = new_page(&self.stack, &target.key());
        if !description.is_empty() {
            body.append(&label(description, Some("mx4-subtle")));
        }
        self.targets.insert(target, body.clone());
        body
    }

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

    fn show_integration(&self, controller: &Controller) {
        for notice in &self.notices {
            notice.set_visible(!controller.integration_active());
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
        let mut inspectors = Inspectors {
            stack,
            targets: HashMap::new(),
            bindings: Vec::new(),
            presets: None,
            preferences: Vec::new(),
            notices: Vec::new(),
        };
        let hosts = inspectors.page(
            Target::Hosts,
            "Move the mouse to another paired computer. To come back, press the Easy-Switch button under the mouse.",
        );
        self.build_groups(&mut inspectors, window, device);
        self.build_buttons(&mut inspectors, window, device);
        window.add_device_policies(&settings, &hosts);
        settings.append(&self.metadata(device));
        inspectors.show_integration(&self.controller);
        inspectors
    }

    pub fn update_integration(&self) {
        if let Some(workspace) = self.workspace() {
            workspace.inspectors.show_integration(&self.controller);
        }
    }

    fn integration_notice(&self, inspectors: &mut Inspectors, body: &gtk::Box, text: &str) {
        let notice = gtk::Box::builder()
            .spacing(12)
            .css_classes(["mx4-prompt"])
            .build();
        let text = label(text, Some("mx4-prompt-text"));
        text.set_hexpand(true);
        notice.append(&text);
        let controller = &self.controller;
        let enable = button(
            "Enable",
            None,
            glib::clone!(
                #[weak]
                controller,
                move || controller.start(false)
            ),
        );
        enable.update_property(&[Property::Label("Enable mouse integration")]);
        enable.set_sensitive(!self.demo);
        notice.append(&enable);
        body.append(&notice);
        inspectors.notices.push(notice);
    }

    fn build_groups(&self, inspectors: &mut Inspectors, window: &Window, device: &Device) {
        for (target, description, names) in GROUPS {
            let settings: Vec<_> = names.iter().filter_map(|n| device.setting(n)).collect();
            if settings.is_empty() {
                continue;
            }
            let body = inspectors.page(target, description);
            let group = adw::PreferencesGroup::new();
            if target == Target::Pressure {
                inspectors.presets = presets(&self.window, &body, settings[0]);
            }
            if let Some(presets) = inspectors
                .presets
                .as_ref()
                .filter(|_| target == Target::Pressure)
            {
                presets.update(threshold(device));
                let exact = gtk::Expander::builder()
                    .label("Exact value")
                    .child(&group)
                    .build();
                body.append(&exact);
            } else {
                body.append(&group);
            }
            for setting in settings {
                window.add_setting(&group, setting);
            }
            if target == Target::Haptics {
                self.build_feedback(inspectors, &body, device);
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
            let body = inspectors.page(Target::Button(cid), "");
            self.integration_notice(
                inspectors,
                &body,
                "Mouse integration is off, so an action does nothing.",
            );
            let group = adw::PreferencesGroup::new();
            body.append(&group);
            if let Some(config) = &config {
                let binding = self.binding(cid, button.title, config);
                let help = "What MX4 Linux does when you press this button. Default keeps the mouse's own function.";
                group.add(&widgets::choice_row("Action", help, &binding.dropdown).row);
                inspectors.bindings.push(binding);
            } else {
                let row = adw::ActionRow::builder()
                    .title("Actions unavailable")
                    .subtitle("MX4 Linux could not read its configuration file. Repair or replace the file to choose an action.")
                    .build();
                group.add(&row);
            }
            let own = Setting {
                domain: Domain::MapChoice {
                    keys: vec![key.clone()],
                },
                ..mapping.clone()
            };
            window.add_setting(&group, &own);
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
        let name = format!("Action for {title}");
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

    fn build_feedback(&self, inspectors: &mut Inspectors, body: &gtk::Box, device: &Device) {
        let config = self.controller.config();
        let config = config.as_deref();
        let waveforms = matches!(
            device.setting("haptic-play").map(|setting| &setting.domain),
            Some(Domain::Choice { choices }) if !choices.is_empty()
        );
        let supported = waveforms && config.is_some();
        self.integration_notice(
            inspectors,
            body,
            "Mouse integration is off, so the Actions Ring does not vibrate.",
        );
        let group = adw::PreferencesGroup::builder()
            .title("When the mouse vibrates")
            .build();
        if !waveforms {
            group.set_description(Some("This mouse did not report any haptic effects."));
        } else if config.is_none() {
            group.set_description(Some("MX4 Linux could not read its configuration file."));
        }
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
        let preferences = &mut inspectors.preferences;
        preferences.push(PreferenceRow::switch(
            &self.window,
            &master,
            feedback,
            Preference::HapticFeedback,
        ));
        let follow = |row: &adw::SwitchRow| {
            if supported {
                master
                    .bind_property("active", row, "sensitive")
                    .sync_create()
                    .build();
            }
        };
        for (source, title) in [
            (HapticSource::Open, "The ring opens"),
            (HapticSource::Hover, "The pointer moves to an action"),
            (HapticSource::Select, "You choose an action"),
            (HapticSource::Complete, "A Smart Action finishes"),
        ] {
            let read = move |config: &Config| config.haptic_event(source);
            let row = row(title, config.is_some_and(read));
            if source == HapticSource::Open {
                row.set_subtitle("Not when the haptic panel opens it: the panel clicks by itself.");
            }
            follow(&row);
            let change = move |active| Preference::HapticEvent(source, active);
            preferences.push(PreferenceRow::switch(&self.window, &row, read, change));
        }
        let save = |config: &Config| config.haptic_power_save.unwrap_or(false);
        let power = row("Save battery", config.is_some_and(save));
        power.set_subtitle("Stops these vibrations while the battery is at 10% or less.");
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
        for (title, value) in [
            ("Model", Some(device.name.as_str())),
            ("Mouse ID", device.unit.stable_id.as_deref()),
        ] {
            let Some(value) = value else { continue };
            let row = row(title, value);
            row.set_subtitle_selectable(true);
            let (clipboard, value) = (self.widget.clipboard(), value.to_owned());
            let copy = button("Copy", None, move || clipboard.set_text(&value));
            row.add_suffix(&copy);
        }
        row("Connection", &self.connection_summary());
        group
    }
}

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
    let buttons = [("Light", minimum), ("Medium", default), ("Firm", maximum)]
        .map(|(name, threshold)| {
            let apply = move |window: &Window| {
                let device = window.current();
                let setting = device.as_ref().and_then(|d| d.setting("force-sensing"));
                if let Some(setting) = setting {
                    window.change(setting, Value::from(threshold), None);
                }
            };
            let button = button(name, None, with_window(window, apply));
            button.set_tooltip_text(Some(&format!("{name}: {threshold}")));
            row.append(&button);
            (threshold, name, button)
        })
        .into();
    body.append(&row);
    let state = label("", Some("mx4-subtle"));
    body.append(&state);
    Some(Presets { buttons, state })
}

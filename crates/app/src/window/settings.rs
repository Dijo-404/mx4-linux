//! The controls of the mouse's own settings and the change of one setting.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use anyhow::{Result, anyhow, ensure};
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::config::{
    AssignmentTarget, ButtonAssignment, Config, assignment_scope, set_button_assignment,
};
use mx4_core::profiles::{Choice, Domain, Setting};
use serde_json::Value;

use crate::backend::Written;
use crate::controller::Message;
use crate::mouse_view::BUTTONS;
use crate::widgets::{bounded_dropdown, choice_row, label, select, selected};

use super::device::text_row;
use super::{Job, Window};

const MAPPINGS: &str = "reprogrammable-keys";
const PLAYBACK: &str = "haptic-play";

/// The setting, and the button for a button mapping.
pub(super) type Key = (String, Option<u16>);

/// A control that shows a confirmed value.
pub(super) struct SettingWidget {
    pub widget: gtk::Widget,
    /// Its change handler, blocked while a confirmed value is shown.
    pub handler: Option<glib::SignalHandlerId>,
    pub show: Box<dyn Fn(&Value)>,
    /// The editor of a range, which can hold a draft.
    pub draft: Option<gtk::SpinButton>,
}

impl Window {
    /// Add the control for a setting to a group. For button mappings it adds the listed keys.
    pub fn add_setting(&self, group: &adw::PreferencesGroup, setting: &Setting) {
        match &setting.domain {
            Domain::Toggle => group.add(&self.toggle_row(setting)),
            Domain::Range {
                minimum, maximum, ..
            } => group.add(&self.range_row(setting, *minimum, *maximum)),
            Domain::Choice { choices } if setting.name == PLAYBACK => {
                let control = self.playback(setting, choices);
                group.add(&choice_row(&setting.label, &setting.description, &control).row);
            }
            Domain::Choice { choices } => {
                let control = self.choice(setting, choices, None, &setting.label);
                group.add(&choice_row(&setting.label, &setting.description, &control).row);
            }
            Domain::MapChoice { keys } => {
                for key in keys {
                    let control = self.choice(setting, &key.choices, Some(key.value), &key.label);
                    let row = choice_row(&key.label, "Built-in mouse function", &control);
                    group.add(&row.row);
                }
            }
        }
    }

    fn register(&self, name: &str, key: Option<u16>, control: SettingWidget) {
        self.setting_widgets
            .borrow_mut()
            .insert((name.to_owned(), key), Rc::new(control));
    }

    fn toggle_row(&self, setting: &Setting) -> adw::ActionRow {
        let row = text_row(&setting.label, &setting.description);
        row.set_subtitle_lines(3);
        let switch = gtk::Switch::builder()
            .active(setting.value == true)
            .sensitive(!setting.value.is_null())
            .valign(gtk::Align::Center)
            .build();
        switch.update_property(&[Property::Label(&setting.label)]);
        let handler = switch.connect_active_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            setting,
            move |switch| window.change(&setting, switch.is_active().into(), None)
        ));
        row.set_activatable_widget(Some(&switch));
        row.add_suffix(&switch);
        let show = {
            let switch = switch.clone();
            Box::new(move |value: &Value| switch.set_active(*value == true))
        };
        self.register(
            &setting.name,
            None,
            SettingWidget {
                widget: switch.upcast(),
                handler: Some(handler),
                show,
                draft: None,
            },
        );
        row
    }

    /// A range is a draft until Apply. The inspector takes about a third of the window, so the
    /// texts are above the editor instead of squeezed beside it.
    fn range_row(&self, setting: &Setting, minimum: i64, maximum: i64) -> adw::PreferencesRow {
        let confirmed = Rc::new(Cell::new(setting.value.as_i64()));
        let known = confirmed.get().is_some();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(4)
            .margin_end(4)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        content.append(&label(&setting.label, Some("heading")));
        if !setting.description.is_empty() {
            content.append(&label(&setting.description, Some("dim-label")));
        }
        let adjustment = gtk::Adjustment::new(
            confirmed.get().unwrap_or(minimum) as f64,
            minimum as f64,
            maximum as f64,
            1.0,
            10.0,
            0.0,
        );
        let scale = gtk::Scale::builder()
            .adjustment(&adjustment)
            .round_digits(0)
            .sensitive(known)
            .build();
        scale.update_property(&[Property::Label(&format!("{} draft value", setting.label))]);
        content.append(&scale);
        let spin = gtk::SpinButton::builder()
            .adjustment(&adjustment)
            .sensitive(known)
            .hexpand(true)
            .build();
        spin.update_property(&[Property::Label(&setting.label)]);
        let current = label("", Some("dim-label"));
        current.set_hexpand(true);
        current.set_text(&match confirmed.get() {
            Some(value) => format!("Current: {value}"),
            None => "Current value unavailable".to_owned(),
        });
        content.append(&current);
        let apply = gtk::Button::builder()
            .label("Apply")
            .tooltip_text(format!("Apply {}", setting.label.to_lowercase()))
            .sensitive(known)
            .valign(gtk::Align::Center)
            .build();
        let editor = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        editor.append(&spin);
        editor.append(&apply);
        content.append(&editor);

        let mark_draft = glib::clone!(
            #[weak]
            apply,
            #[strong]
            confirmed,
            move |spin: &gtk::SpinButton| {
                if Some(i64::from(spin.value_as_int())) == confirmed.get() {
                    apply.remove_css_class("suggested-action");
                } else {
                    apply.add_css_class("suggested-action");
                }
            }
        );
        spin.connect_value_changed(mark_draft.clone());
        let write = glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            spin,
            #[strong]
            setting,
            move || {
                spin.update(); // Commit typed text before reading it.
                window.change(&setting, spin.value_as_int().into(), None);
            }
        );
        apply.connect_clicked({
            let write = write.clone();
            move |_| write()
        });
        // SpinButton::activate needs GTK 4.14.
        if let Some(text) = spin.delegate().and_downcast::<gtk::Text>() {
            text.connect_activate(move |_| write());
        }
        let show = {
            let spin = spin.clone();
            Box::new(move |value: &Value| {
                if let Some(value) = value.as_i64() {
                    confirmed.set(Some(value));
                    spin.set_value(value as f64);
                    current.set_text(&format!("Current: {value}"));
                    mark_draft(&spin);
                }
            })
        };
        self.register(
            &setting.name,
            None,
            SettingWidget {
                widget: spin.clone().upcast(),
                handler: None,
                show,
                draft: Some(spin),
            },
        );
        adw::PreferencesRow::builder()
            .activatable(false)
            .child(&content)
            .build()
    }

    fn choice(
        &self,
        setting: &Setting,
        choices: &[Choice],
        key: Option<u16>,
        name: &str,
    ) -> gtk::DropDown {
        let dropdown = choice_dropdown(setting, choices, name);
        let value = match key {
            Some(key) => &setting.value[key.to_string()],
            None => &setting.value,
        };
        let index = {
            let choices = choices.to_vec();
            move |value: &Value| choices.iter().position(|choice| *value == choice.value)
        };
        select(&dropdown, index(value));
        dropdown.set_sensitive(!value.is_null());
        let handler = dropdown.connect_selected_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            setting,
            #[to_owned]
            choices,
            move |dropdown| {
                if let Some(choice) = selected(dropdown).and_then(|index| choices.get(index)) {
                    window.change(&setting, choice.value.into(), key);
                }
            }
        ));
        let show = {
            let dropdown = dropdown.clone();
            Box::new(move |value: &Value| select(&dropdown, index(value)))
        };
        self.register(
            &setting.name,
            key,
            SettingWidget {
                widget: dropdown.clone().upcast(),
                handler: Some(handler),
                show,
                draft: None,
            },
        );
        dropdown
    }

    /// A command: choosing only prepares it.
    fn playback(&self, setting: &Setting, choices: &[Choice]) -> gtk::Box {
        let dropdown = choice_dropdown(setting, choices, &setting.label);
        let play = gtk::Button::builder()
            .label("Play")
            .sensitive(!choices.is_empty())
            .valign(gtk::Align::Center)
            .build();
        play.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            dropdown,
            #[strong]
            setting,
            #[to_owned]
            choices,
            move |_| {
                if let Some(choice) = selected(&dropdown).and_then(|index| choices.get(index)) {
                    window.change(&setting, choice.value.into(), None);
                }
            }
        ));
        let control = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        control.append(&dropdown);
        control.append(&play);
        control
    }

    /// Write a value to the mouse and show what it confirms. A button mapping first clears the
    /// local assignment of that button and pauses the listener.
    pub fn change(&self, setting: &Setting, value: Value, key: Option<u16>) {
        let name = setting.name.clone();
        let range = matches!(setting.domain, Domain::Range { .. });
        // Nothing was written: show the confirmed value again, but keep the draft of a range.
        let revert = {
            let name = name.clone();
            move |window: &Self| {
                if !range {
                    window.sync_setting(&name, key);
                }
            }
        };
        if self.occupied() {
            revert(self);
            return;
        }
        let device = self.current();
        let Some(device) = device.filter(|item| self.demo || item.identity().is_some()) else {
            revert(self);
            self.set_status(
                "Wake and refresh this mouse to verify its identity before changing settings.",
            );
            return;
        };
        let app_id = self.shell.context_app();
        let mapped = key.filter(|_| name == MAPPINGS);
        let masked = mapped.is_some_and(|cid| {
            let local = self.shell.effective_config();
            local.is_some_and(|local| {
                local.ring_button == Some(cid) || local.button_bindings.contains_key(&cid)
            })
        });
        // A range changes only on an explicit Apply, which must also correct a displayed value
        // that is out of date.
        let explicit = range || name == PLAYBACK || masked;
        if !explicit && self.confirmed_value(&name, key).as_ref() == Some(&value) {
            return;
        }

        let text = if self.demo {
            "Simulated change.".to_owned()
        } else {
            format!("Applied {}.", setting.label)
        };
        let done = {
            let (device, name) = (device.clone(), name.clone());
            move |window: &Self, result: Result<Written>| match result {
                Ok(written) if window.shows_unit(&device) => {
                    window.show_written(&name, key, &written, &text);
                }
                Ok(_) => {}
                Err(error) => window.refresh_after_write(error.to_string()),
            }
        };
        let (backend, operation) = (self.backend(), self.operation.flag());
        let (store, mailbox) = (self.controller.store.clone(), self.controller.mailbox());
        let work = move || {
            ensure!(!operation.is_set(), "Device change cancelled");
            let mut cleared = false;
            if let Some(cid) = mapped {
                let saved = store.update(|document| {
                    cleared = clear_assignment(document, app_id.as_deref(), cid)?;
                    Ok(())
                });
                mailbox.push(Message::AssignmentCleared);
                saved.map_err(|error| {
                    anyhow!("Local assignment save was not confirmed; mouse mapping was not changed: {error}")
                })?;
                ensure!(
                    !operation.is_set(),
                    if cleared {
                        "Local assignment cleared; mouse mapping cancelled."
                    } else {
                        "Mouse mapping cancelled."
                    }
                );
            }
            let written = backend.write(&device.unit, &name, &value, key);
            written.map_err(|error| {
                if cleared {
                    anyhow!("Local assignment cleared; mouse mapping was not confirmed: {error}")
                } else {
                    error
                }
            })
        };
        let job = Job::device(&format!("Applying {}…", setting.label));
        if mapped.is_some() {
            self.hardware_job(job, work, done, revert);
        } else {
            self.job(job, work, done);
        }
    }

    fn show_written(&self, name: &str, key: Option<u16>, written: &Written, text: &str) {
        let mut notice = text.to_owned();
        if let Some(error) = &written.remember_error {
            notice += &format!(" Remembered settings were not updated: {error}");
        }
        if written.reply.refresh_required {
            self.refresh_after_write(notice);
            return;
        }
        for (changed, value) in written.reply.confirmed(name) {
            if changed != PLAYBACK {
                self.confirm_value(&changed, key.filter(|_| changed == name), value);
            }
        }
        self.shell.update_readback();
        self.set_status(&notice);
        self.toast(text);
    }

    /// The value of the shown mouse, or its mapping of one button.
    fn confirmed_value(&self, name: &str, key: Option<u16>) -> Option<Value> {
        let device = self.current()?;
        let value = &device.setting(name)?.value;
        Some(match key {
            Some(key) => value[key.to_string()].clone(),
            None => value.clone(),
        })
    }

    /// Take over a value that the mouse has confirmed, and show it.
    pub(super) fn confirm_value(&self, name: &str, key: Option<u16>, value: Value) {
        self.update_current(|device| {
            let mut settings = device.unit.settings.iter_mut();
            let Some(setting) = settings.find(|setting| setting.name == name) else {
                return;
            };
            match key {
                None => setting.value = value,
                Some(key) => {
                    if let Value::Object(mappings) = &mut setting.value {
                        mappings.insert(key.to_string(), value);
                    }
                }
            }
        });
        self.sync_setting(name, key);
    }

    /// Show the present value in its control without triggering a change.
    pub(super) fn sync_setting(&self, name: &str, key: Option<u16>) {
        let widgets = self.setting_widgets.borrow();
        let control = widgets.get(&(name.to_owned(), key)).cloned();
        drop(widgets);
        let value = self.confirmed_value(name, key);
        let (Some(control), Some(value)) = (control, value.filter(|value| !value.is_null())) else {
            return;
        };
        if let Some(handler) = &control.handler {
            control.widget.block_signal(handler);
        }
        (control.show)(&value);
        if let Some(handler) = &control.handler {
            control.widget.unblock_signal(handler);
        }
    }

    /// Whether a range control holds an unsaved or half-typed value.
    pub(super) fn range_draft(&self) -> bool {
        let widgets = self.setting_widgets.borrow();
        widgets.iter().any(|((name, key), control)| {
            let value = self.confirmed_value(name, *key);
            let value = value.and_then(|value| value.as_i64());
            let draft = control.draft.as_ref();
            draft
                .zip(value)
                .is_some_and(|(spin, value)| spin.text() != value.to_string())
        })
    }
}

fn choice_dropdown(setting: &Setting, choices: &[Choice], name: &str) -> gtk::DropDown {
    // A mapping without a name of the mouse is only a number.
    let named = |choice: &Choice| {
        let button = BUTTONS
            .iter()
            .find(|item| choice.value == i64::from(item.cid));
        let unnamed = setting.name == MAPPINGS && choice.label == choice.value.to_string();
        button
            .filter(|_| unnamed)
            .map_or_else(|| choice.label.clone(), |button| button.title.to_owned())
    };
    let labels: Vec<_> = choices.iter().map(named).collect();
    let labels: Vec<_> = labels.iter().map(String::as_str).collect();
    let dropdown = bounded_dropdown(&labels, name, 16);
    dropdown.set_hexpand(true);
    dropdown
}

/// Remove what a button does for this application (`None` for General), and return whether there
/// was anything to remove.
pub(super) fn clear_assignment(
    document: &mut Config,
    app_id: Option<&str>,
    cid: u16,
) -> Result<bool> {
    let (trigger, bindings) = match assignment_scope(document, app_id) {
        Some((_, profile)) => (
            profile.ring_button.unwrap_or(document.ring_button),
            &profile.button_bindings,
        ),
        None => (document.ring_button, &document.button_bindings),
    };
    let assigned = trigger == Some(cid) || bindings.contains_key(&cid);
    if assigned {
        let target = AssignmentTarget::App(app_id);
        set_button_assignment(document, cid, ButtonAssignment::Default, target)?;
    }
    Ok(assigned)
}

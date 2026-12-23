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
use crate::widgets::{bounded_dropdown, choice_row, label, select, selected, set_css_class};

use super::device::text_row;
use super::{Job, Window};

const MAPPINGS: &str = "reprogrammable-keys";
const PLAYBACK: &str = "haptic-play";
const UNREAD: &str = "The mouse did not report this value. Wake it, then refresh.";

pub(super) type Key = (String, Option<u16>);

pub(super) struct SettingWidget {
    pub widget: gtk::Widget,
    pub handler: Option<glib::SignalHandlerId>,
    pub show: Box<dyn Fn(&Value)>,
    pub draft: Option<gtk::SpinButton>,
}

impl Window {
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
                let row = choice_row(&setting.label, &setting.description, &control);
                row.copy.append(&unread_note(&control));
                group.add(&row.row);
            }
            Domain::MapChoice { keys } => {
                for key in keys {
                    let name = format!("{} for {}", setting.label, key.label);
                    let control = self.choice(setting, &key.choices, Some(key.value), &name);
                    let help = "What the mouse itself sends. Choosing one sets Action to Default.";
                    let row = choice_row(&setting.label, help, &control);
                    row.copy.append(&unread_note(&control));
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
        let row = text_row(&setting.label, "");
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
        let description = setting.description.clone();
        switch
            .bind_property("sensitive", &row, "subtitle")
            .transform_to(move |_, known: bool| {
                Some(if known { &*description } else { UNREAD }.to_owned())
            })
            .sync_create()
            .build();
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

    fn range_row(&self, setting: &Setting, minimum: i64, maximum: i64) -> adw::PreferencesRow {
        let confirmed = Rc::new(Cell::new(setting.value.as_i64()));
        let known = confirmed.get().is_some();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        let title = label(&setting.label, Some("heading"));
        title.set_hexpand(true);
        let current = label("", Some("dim-label"));
        current.set_wrap(false);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&title);
        head.append(&current);
        content.append(&head);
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
            .build();
        scale.update_property(&[Property::Label(&format!("{} draft value", setting.label))]);
        content.append(&scale);
        let spin = gtk::SpinButton::builder()
            .adjustment(&adjustment)
            .sensitive(known)
            .hexpand(true)
            .build();
        spin.update_property(&[Property::Label(&setting.label)]);
        content.append(&unread_note(&spin));
        let apply = gtk::Button::builder()
            .label("Apply")
            .tooltip_text(format!("Apply {}", setting.label.to_lowercase()))
            .valign(gtk::Align::Center)
            .build();
        for part in [scale.upcast_ref::<gtk::Widget>(), apply.upcast_ref()] {
            spin.bind_property("sensitive", part, "sensitive")
                .sync_create()
                .build();
        }
        let editor = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        editor.append(&spin);
        editor.append(&apply);
        content.append(&editor);

        let mark_draft = glib::clone!(
            #[weak]
            apply,
            #[weak]
            current,
            #[strong]
            confirmed,
            move |spin: &gtk::SpinButton| {
                let value = confirmed.get().unwrap_or(minimum);
                let draft = value != i64::from(spin.value_as_int());
                set_css_class(&apply, "suggested-action", draft);
                current.set_text(&format!("Current: {value}"));
                current.set_visible(draft);
            }
        );
        mark_draft(&spin);
        spin.connect_value_changed(mark_draft.clone());
        let emptied = Rc::new(Cell::new(false));
        spin.connect_input({
            let emptied = emptied.clone();
            move |spin| {
                emptied.set(spin.text().is_empty());
                emptied.get().then(|| Ok(spin.value()))
            }
        });
        spin.connect_value_changed({
            let emptied = emptied.clone();
            move |_| emptied.set(false)
        });
        let write = glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            spin,
            #[strong]
            setting,
            move || {
                let left_empty = emptied.take();
                spin.update();
                if !(emptied.take() || left_empty) {
                    window.change(&setting, spin.value_as_int().into(), None);
                }
            }
        );
        apply.connect_clicked({
            let write = write.clone();
            move |_| write()
        });
        if let Some(text) = spin.delegate().and_downcast::<gtk::Text>() {
            // SpinButton:numeric lets letters through in GTK 4.14.
            text.connect_insert_text(|text, new, _| {
                if !new.bytes().all(|byte| byte.is_ascii_digit()) {
                    text.stop_signal_emission_by_name("insert-text");
                }
            });
            text.connect_activate(move |_| write());
        }
        let show = {
            let spin = spin.clone();
            Box::new(move |value: &Value| {
                if let Some(value) = value.as_i64() {
                    confirmed.set(Some(value));
                    spin.set_value(value as f64);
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

    pub fn change(&self, setting: &Setting, value: Value, key: Option<u16>) {
        let name = setting.name.clone();
        let range = matches!(setting.domain, Domain::Range { .. });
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
                "This mouse has not reported its ID, so nothing was changed. Wake it, then refresh.",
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
                    anyhow!("The action could not be saved, so the mouse function was not changed: {error}")
                })?;
                ensure!(
                    !operation.is_set(),
                    if cleared {
                        "Action set to Default. The mouse function was not changed."
                    } else {
                        "The mouse function was not changed."
                    }
                );
            }
            let written = backend.write(&device.unit, &name, &value, key);
            written.map_err(|error| {
                if cleared {
                    anyhow!(
                        "Action set to Default, but the mouse did not confirm its function: {error}"
                    )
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

    fn confirmed_value(&self, name: &str, key: Option<u16>) -> Option<Value> {
        let device = self.current()?;
        let value = &device.setting(name)?.value;
        Some(match key {
            Some(key) => value[key.to_string()].clone(),
            None => value.clone(),
        })
    }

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

    fn sync_setting(&self, name: &str, key: Option<u16>) {
        let widgets = self.setting_widgets.borrow();
        let control = widgets.get(&(name.to_owned(), key)).cloned();
        drop(widgets);
        let value = self.confirmed_value(name, key);
        let (Some(control), Some(value)) = (control, value.filter(|value| !value.is_null())) else {
            return;
        };
        control.widget.set_sensitive(true);
        if let Some(handler) = &control.handler {
            control.widget.block_signal(handler);
        }
        (control.show)(&value);
        if let Some(handler) = &control.handler {
            control.widget.unblock_signal(handler);
        }
    }

    pub(super) fn range_draft(&self) -> bool {
        let widgets = self.setting_widgets.borrow();
        widgets.keys().any(|(name, key)| self.drafted(name, *key))
    }

    pub(super) fn drafted(&self, name: &str, key: Option<u16>) -> bool {
        let widgets = self.setting_widgets.borrow();
        let control = widgets.get(&(name.to_owned(), key));
        let value = self.confirmed_value(name, key);
        let value = value.and_then(|value| value.as_i64());
        let draft = control.and_then(|control| control.draft.as_ref());
        draft
            .zip(value)
            .is_some_and(|(spin, value)| spin.text() != value.to_string())
    }
}

fn unread_note(control: &impl IsA<gtk::Widget>) -> gtk::Label {
    let note = label(UNREAD, Some("mx4-subtle"));
    control
        .bind_property("sensitive", &note, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    note
}

fn choice_dropdown(setting: &Setting, choices: &[Choice], name: &str) -> gtk::DropDown {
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

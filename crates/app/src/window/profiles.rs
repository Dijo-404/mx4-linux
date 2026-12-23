use adw::prelude::*;
use anyhow::Result;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::profiles::Profile;

use crate::widgets::{Question, button, choice_row, clear, confirm, label};

use super::device::text_row;
use super::{Job, Window};

impl Window {
    pub(super) fn add_profiles(&self) {
        clear(&self.shell.profile_controls);
        if self.awake().is_none() {
            self.shell.profile_controls.append(&self.wake_notice());
            return;
        }
        let current = adw::PreferencesGroup::new();
        current.add(&choice_row("Save the current settings", "", &self.save_controls()).row);
        self.shell.profile_controls.append(&current);
        let saved = adw::PreferencesGroup::builder()
            .title("Saved profiles")
            .build();
        self.shell.profile_controls.append(&saved);
        let mut profiles = match self.profiles.read() {
            Ok(profiles) => profiles,
            Err(error) => {
                saved.add(&text_row("Profiles cannot be read", &error.to_string()));
                return;
            }
        };
        profiles.retain(|_, profile| profile.demo == self.demo);
        profiles.sort_unstable_keys();
        if profiles.is_empty() {
            saved.add(&text_row("No profiles yet", ""));
        }
        for (name, profile) in profiles {
            saved.add(&self.profile_row(name, profile));
        }
    }

    fn profile_row(&self, name: String, profile: Profile) -> adw::ActionRow {
        let row = text_row(&name, "");
        let apply = gtk::Button::builder()
            .label("Apply")
            .valign(gtk::Align::Center)
            .build();
        apply.update_property(&[Property::Label(&format!("Apply {name}"))]);
        apply.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.apply_profile(profile.clone())
        ));
        row.add_suffix(&apply);
        let delete = button(
            &format!("Delete {name}"),
            Some("user-trash-symbolic"),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move || {
                    window.ask_to_delete_profile(&name);
                }
            ),
        );
        delete.add_css_class("mx4-delete");
        row.add_suffix(&delete);
        row
    }

    pub(super) fn ask_to_delete_profile(&self, name: &str) -> adw::AlertDialog {
        let question = Question {
            heading: &format!("Delete {name}?"),
            body: "You cannot undo this. The mouse keeps its current settings.",
            cancel: "Cancel",
            confirm: "Delete profile",
        };
        let name = name.to_owned();
        let answered = glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |confirmed| {
                if confirmed {
                    window.delete_profile(name.clone());
                }
            }
        );
        confirm(&self.widget, &question, answered)
    }

    fn delete_profile(&self, name: String) {
        let store = self.profiles.clone();
        self.save(
            "Deleting profile…",
            move || store.delete(&name),
            |window, result| window.profiles_changed(result, "Profile deleted."),
        );
    }

    fn profiles_changed(&self, result: Result<()>, message: &str) {
        match result {
            Ok(()) => {
                self.set_status(message);
                self.add_profiles();
                self.toast(message);
            }
            Err(error) => self.set_status(&error.to_string()),
        }
    }

    fn wake_notice(&self) -> gtk::Box {
        let notice = gtk::Box::builder()
            .spacing(12)
            .css_classes(["mx4-prompt"])
            .build();
        let text = label(
            "Connect your mouse and move it to wake it. Then you can save and apply profiles.",
            Some("mx4-prompt-text"),
        );
        text.set_hexpand(true);
        notice.append(&text);
        let retry = gtk::Button::builder()
            .label("Check again")
            .valign(gtk::Align::Center)
            .build();
        retry.add_css_class("mx4-secondary");
        retry.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.reload()
        ));
        notice.append(&retry);
        notice
    }

    fn save_controls(&self) -> gtk::Box {
        let entry = gtk::Entry::builder()
            .placeholder_text("Profile name")
            .max_length(64)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        entry.update_property(&[Property::Label("Profile name")]);
        let save = gtk::Button::builder()
            .label("Save")
            .sensitive(false)
            .valign(gtk::Align::Center)
            .build();
        entry.connect_changed(glib::clone!(
            #[weak]
            save,
            move |entry| save.set_sensitive(!entry.text().trim().is_empty())
        ));
        entry.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |entry| window.save_profile(&entry.text())
        ));
        save.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            entry,
            move |_| window.save_profile(&entry.text())
        ));
        let typed = self.profile_name.take().map(|entry| entry.text());
        entry.set_text(&typed.unwrap_or_default());
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.append(&entry);
        controls.append(&save);
        self.profile_name.replace(Some(entry));
        controls
    }

    fn save_profile(&self, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        let Some(device) = self.current() else { return };
        let (store, name) = (self.profiles.clone(), name.to_owned());
        self.job(
            Job::device("Saving profile…"),
            move || store.save(&name, &device.unit),
            |window, result| {
                if result.is_ok() {
                    window.profile_name.take();
                }
                window.profiles_changed(result, "Profile saved.");
            },
        );
    }

    pub(super) fn apply_profile(&self, profile: Profile) {
        let Some(device) = self.current() else { return };
        let (backend, operation) = (self.backend(), self.operation.flag());
        self.hardware_job(
            Job::device("Applying profile…").counting(|count| Some(*count)),
            move || backend.apply_profile(&device.unit, &profile, &|| operation.is_set()),
            |window, result| {
                window.refresh_after_write(match result {
                    Ok(count) => format!("Profile applied · {count} changes."),
                    Err(error) => error.to_string(),
                });
            },
            |_| {},
        );
    }
}

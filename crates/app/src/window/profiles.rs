//! The page of saved mouse profiles.

use std::collections::BTreeMap;

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::profiles::Profile;

use crate::widgets::{bounded_dropdown, choice_row, clear, label, selected};

use super::device::text_row;
use super::{Job, Window};

impl Window {
    /// Rebuild the page for the shown mouse.
    pub(super) fn add_profiles(&self) {
        clear(&self.shell.profile_controls);
        self.profile_name.take();
        if self.awake().is_none() {
            self.shell.profile_controls.append(&self.wake_notice());
            return;
        }
        let group = adw::PreferencesGroup::builder()
            .title("Profiles")
            .description(
                "Save current settings and apply them manually. Haptic playback is excluded.",
            )
            .build();
        self.shell.profile_controls.append(&group);
        group.add(&choice_row("Save current settings", "", &self.save_controls()).row);
        let profiles: BTreeMap<_, _> = match self.profiles.read() {
            Ok(profiles) => profiles
                .into_iter()
                .filter(|(_, profile)| profile.demo == self.demo)
                .collect(),
            Err(error) => {
                group.add(&text_row("Profiles unavailable", &error.to_string()));
                return;
            }
        };
        if !profiles.is_empty() {
            let controls = self.apply_controls(profiles);
            group.add(&choice_row("Apply a saved profile", "", &controls).row);
        }
    }

    fn wake_notice(&self) -> gtk::Box {
        let notice = gtk::Box::builder()
            .spacing(12)
            .css_classes(["mx4-prompt"])
            .build();
        let text = label(
            "Connect and wake your mouse to save or apply profiles.",
            Some("mx4-prompt-text"),
        );
        text.set_hexpand(true);
        notice.append(&text);
        let retry = gtk::Button::builder()
            .label("Check again")
            .valign(gtk::Align::Center)
            .build();
        // Not `css_classes`, which would replace `text-button` of GTK.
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
            |window, result| match result {
                Ok(()) => {
                    window.set_status("Profile saved.");
                    window.add_profiles();
                    window.toast("Profile saved.");
                }
                Err(error) => window.set_status(&error.to_string()),
            },
        );
    }

    fn apply_controls(&self, profiles: BTreeMap<String, Profile>) -> gtk::Box {
        let names: Vec<_> = profiles.keys().map(String::as_str).collect();
        let chooser = bounded_dropdown(&names, "Saved mouse profile", 22);
        chooser.set_hexpand(true);
        let apply = gtk::Button::builder()
            .label("Apply")
            .valign(gtk::Align::Center)
            .build();
        // In the order of the names.
        let profiles: Vec<_> = profiles.into_values().collect();
        apply.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            chooser,
            move |_| {
                if let Some(profile) = selected(&chooser).and_then(|index| profiles.get(index)) {
                    window.apply_profile(profile.clone());
                }
            }
        ));
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        controls.append(&chooser);
        controls.append(&apply);
        controls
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

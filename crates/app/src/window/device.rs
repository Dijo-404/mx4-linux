//! Reading and showing the mouse, and the jobs that belong to it.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use anyhow::ensure;
use gtk::{gio, glib};
use mx4_core::config::{AssignmentTarget, ButtonAssignment, set_button_assignment};

use crate::backend::{Computer, Device, Diagnostic, Scan};
use crate::route::Route;
use crate::shell::Disconnected;
use crate::timer;

use super::{Job, Window};

const READING: &str = "Reading connected devices… Wake the mouse if it is asleep.";

/// The outcome of a recovery that worked.
struct Recovery {
    /// Remembered settings that were applied.
    changes: usize,
    /// Why they were not. It must not hide the recovery.
    replay_error: Option<String>,
}

impl Window {
    /// Read all mice and show them.
    pub fn reload(&self) {
        self.reload_with(None, READING, true);
    }

    /// `notice` stays in the status line afterwards. `recover` allows the recovery and the replay
    /// of remembered settings for a mouse that was not awake in the last scan.
    pub(super) fn reload_with(&self, notice: Option<String>, message: &str, recover: bool) {
        let backend = self.backend();
        self.job(
            Job::scan(message),
            move || backend.scan(),
            move |window, result| match result {
                Ok(scan) => {
                    // Only the readback of the target matters: messages about other receivers or
                    // mice must not keep the listener off.
                    let target = window.controller.target_identity();
                    let target = target.and_then(|identity| scan.online(&identity));
                    let confirmed = target.is_some_and(|device| {
                        let mut diagnostics = scan.diagnostics.iter();
                        !diagnostics.any(|item| item.path.is_none() || item.path == device.path)
                    });
                    if window.controller.config().is_none() {
                        window.controller.reconcile_config();
                    }
                    // Opening the ring or Recover may have loaded a repaired file first.
                    window.show_config();
                    window.show(scan);
                    window.recover_new_connection(recover);
                    if let Some(notice) = notice {
                        window.set_status(&notice);
                    }
                    window.resume_hardware(confirmed);
                }
                Err(error) => {
                    window.resume_hardware(false);
                    window.set_status(&match notice {
                        Some(notice) => format!("{notice} {error}"),
                        None => error.to_string(),
                    });
                }
            },
        );
    }

    /// Remember who is awake, and recover the shown mouse if it was not awake in the last scan.
    fn recover_new_connection(&self, recover: bool) {
        let online: HashSet<_> = self
            .devices()
            .iter()
            .filter(|device| device.unit.online)
            .filter_map(|device| connection(device))
            .collect();
        let shown = self.current().and_then(|device| connection(&device));
        let before = self.observed_online.replace(online.clone());
        let new = shown.is_some_and(|shown| online.contains(&shown) && !before.contains(&shown));
        if !(recover && new)
            || self.demo
            || self.controller.session.running()
            || self.controller.reconnect_busy()
        {
            return;
        }
        let operation = self.operation.flag();
        // After the resumption of a hardware job, which may start the listener.
        timer::after(
            Duration::ZERO,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move || {
                    if window.closed.get() || operation.is_set() {
                        return;
                    }
                    let identity = window
                        .current()
                        .and_then(|item| item.unit.stable_id.clone());
                    let replay = identity.is_some_and(|identity| !window.suppresses(&identity));
                    window.recover_current(replay, true);
                }
            ),
        );
    }

    /// Whether a computer switch paused the replays for this mouse.
    pub(super) fn suppresses(&self, identity: &str) -> bool {
        self.replay_suppressed.borrow().as_deref() == Some(identity)
    }

    /// Show a new scan.
    pub(super) fn show(&self, scan: Scan) {
        // The index belongs to the old list.
        self.current.set(None);
        self.devices
            .replace(scan.devices.into_iter().map(Arc::new).collect());
        self.diagnostics.replace(scan.diagnostics);
        self.render();
    }

    /// Select a device of the last scan and show it: the workspace of an awake mouse, or a page
    /// about what to do.
    pub(super) fn render(&self) {
        self.current.set(None);
        self.clear_controls();
        let (devices, diagnostics) = (self.devices(), self.diagnostics.borrow().clone());
        let selected = self.selected_id().and_then(|id| {
            let mut devices = devices.iter();
            devices.position(|device| device.unit.id == id)
        });
        if selected.is_none() {
            self.selected_explicitly.set(false);
        }
        let shown = selected
            .filter(|index| devices[*index].unit.online || self.selected_explicitly.get())
            .or_else(|| devices.iter().position(|device| device.unit.online))
            .or(selected)
            .or((!devices.is_empty()).then_some(0));
        self.current.set(shown);
        if let Some(device) = self.current() {
            self.selected_id.replace(Some(device.unit.id.clone()));
            if device.unit.online {
                self.render_workspace();
                self.set_status(&self.readback_summary(&device, &diagnostics));
            } else {
                self.selected_target.set(None);
                self.shell.build_connect_page(Disconnected::Offline, "");
                self.set_status("Mouse is asleep or offline. Wake it, then check again.");
            }
        } else {
            self.selected_target.set(None);
            let denied = diagnostics.iter().any(|item| item.permission_denied);
            let details = diagnostics.iter().map(described).collect::<Vec<_>>();
            let details = details.join("\n");
            let reason = if denied {
                Disconnected::Denied
            } else {
                Disconnected::Missing
            };
            self.shell.build_connect_page(reason, &details);
            self.set_status(if details.is_empty() {
                "No accessible MX Master 4 found."
            } else {
                &details
            });
        }
        self.shell.update_devices(&Scan {
            devices: devices.iter().map(|device| (**device).clone()).collect(),
            diagnostics,
        });
        self.shell.update_home();
        self.shell.update_context();
        self.shell.update_route();
        self.add_profiles();
        self.update_desktop_status();
    }

    fn readback_summary(&self, device: &Device, diagnostics: &[Diagnostic]) -> String {
        if self.demo {
            return "Preview · all changes are simulated".to_owned();
        }
        let mut text = format!(
            "{} settings reported. Changes apply after confirmed readback.",
            device.unit.settings.len()
        );
        if !diagnostics.is_empty() {
            let messages: Vec<_> = diagnostics.iter().map(|item| &*item.message).collect();
            text.push(' ');
            text.push_str(&messages.join(" · "));
        }
        text
    }

    /// Rebuild the device page with the present values and assignments.
    pub fn render_workspace(&self) {
        self.clear_controls();
        self.shell.build_workspace();
        let target = self.selected_target.get();
        self.selected_target
            .set(target.filter(|target| self.shell.has_target(*target)));
        self.shell.update_route();
    }

    /// Remove the device page and forget its widgets.
    pub(super) fn clear_controls(&self) {
        self.setting_widgets.take();
        self.shell.clear_workspace();
        crate::widgets::clear(&self.shell.controls);
    }

    /// The values are unknown until the next scan.
    pub(super) fn forget_values(&self) {
        self.current.set(None);
        self.clear_controls();
        self.add_profiles();
    }

    /// A timed-out reply or a partial profile can follow physical changes, so read everything.
    pub(super) fn refresh_after_write(&self, notice: String) {
        self.forget_values();
        self.reload_with(Some(notice), READING, true);
    }

    /// Change the shown device in place; snapshots that others hold stay as they are.
    pub(super) fn update_current(&self, change: impl FnOnce(&mut Device)) {
        let mut devices = self.devices.borrow_mut();
        if let Some(device) = self.current.get().and_then(|index| devices.get_mut(index)) {
            change(Arc::make_mut(device));
        }
    }

    /// A device node appeared, went away or got other permissions, so look again soon.
    pub(super) fn node_changed(&self, name: &str, event: gio::FileMonitorEvent) {
        use gio::FileMonitorEvent as Event;
        // Every other event is ordinary traffic of the mouse, above all our own requests.
        let relevant = matches!(
            event,
            Event::Created
                | Event::Deleted
                | Event::AttributeChanged
                | Event::MovedIn
                | Event::MovedOut
                | Event::Renamed
        );
        if relevant && name.starts_with("hidraw") && !self.closed.get() {
            self.schedule_refresh();
        }
    }

    /// Scan in a moment, or right after the job that runs then.
    fn schedule_refresh(&self) {
        if self.refresh_timer.is_set() {
            return;
        }
        self.refresh_timer.repeat(
            Duration::from_millis(750),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                ControlFlow::Break(()),
                move || {
                    if !window.closed.get() {
                        if window.occupied() {
                            return ControlFlow::Continue(());
                        }
                        // The reconnect scans and shows the devices itself.
                        if window.demo || !window.controller.reconnect_now() {
                            window.reload();
                        }
                    }
                    ControlFlow::Break(())
                }
            ),
        );
    }

    /// Show how to pair, and look again now or after the running job.
    pub fn add_device(&self) {
        const GUIDANCE: &str = "Pair in your desktop's Bluetooth settings or connect a Logi Bolt receiver, then wake the mouse. Checking connected devices…";
        self.navigate(Route::Home);
        if self.occupied() {
            self.set_status(GUIDANCE);
            self.schedule_refresh();
        } else {
            self.reload_with(None, GUIDANCE, true);
        }
    }

    /// The user chose a mouse of the last scan.
    pub fn select_device(&self, index: usize) {
        if self.closed.get() || self.occupied() {
            return;
        }
        let id = self
            .devices
            .borrow()
            .get(index)
            .map(|device| device.unit.id.clone());
        if id.is_none() || id == self.selected_id() {
            return;
        }
        self.selected_explicitly.set(true);
        self.operation.renew();
        self.controller.stop(false);
        self.selected_id.replace(id);
        self.selected_target.set(None);
        self.render();
    }

    /// Assign a button in the scope of this application (`None` for General). A running listener
    /// follows through [`Controller::reconcile_config`](crate::controller::Controller).
    pub fn save_button_assignment(
        &self,
        cid: u16,
        assignment: ButtonAssignment,
        app_id: Option<&str>,
    ) {
        if self.controller.config().is_none() {
            self.report_missing_config();
            return;
        }
        if self.closed.get() {
            return;
        }
        let (store, app_id) = (self.controller.store.clone(), app_id.map(str::to_owned));
        self.job(
            Job::files("Saving local assignment…"),
            move || {
                store.update(|document| {
                    let target = AssignmentTarget::App(app_id.as_deref());
                    set_button_assignment(document, cid, assignment, target)
                })
            },
            |window, result| match result {
                Ok(_) => {
                    let active = window.controller.integration_active();
                    window.local_config_finished(if active {
                        "Local assignment saved."
                    } else {
                        "Local assignment saved. Enable mouse integration to use it."
                    });
                }
                Err(error) => {
                    window.local_config_finished(&error.to_string());
                    if window.awake().is_some() {
                        window.render_workspace(); // The menu still shows the refused choice.
                    }
                }
            },
        );
    }

    /// Add the rows about remembering, recovery and the computers.
    pub fn add_device_policies(&self, settings: &gtk::Box, computers: &gtk::Box) {
        let Some(device) = self.current() else { return };
        let verified = device.identity().is_some();
        let group = adw::PreferencesGroup::builder()
            .title("Remember and reconnect")
            .build();
        settings.append(&group);
        let store = &self.backend.remembered;
        let remembered = match store.get(device.unit.stable_id.as_deref()) {
            Ok(remembered) => remembered.is_some(),
            Err(error) => {
                group.add(&text_row(
                    "Remembered settings unavailable",
                    &error.to_string(),
                ));
                false
            }
        };
        let remember = adw::SwitchRow::builder()
            .title("Remember settings for this mouse")
            .subtitle("Reapply confirmed hardware settings when the same mouse reconnects.")
            .active(remembered)
            .sensitive(verified)
            .build();
        remember.connect_active_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |row| window.remember_current(row.is_active())
        ));
        group.add(&remember);
        group.add(&text_row(
            "Automatic reconnect",
            "Enabled mouse integration recovers when this mouse reconnects. Disable integration to stop.",
        ));
        let row = text_row(
            "Restore previous button reporting",
            "Recover this app's temporary reporting after a disconnect or unexpected exit.",
        );
        let recover = gtk::Button::builder()
            .label("Recover")
            .valign(gtk::Align::Center)
            .sensitive(verified)
            .build();
        recover.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.recover_current(false, false)
        ));
        row.add_suffix(&recover);
        group.add(&row);

        let group = adw::PreferencesGroup::builder()
            .title("Easy-Switch")
            .description("Switch to a computer already paired with this mouse.")
            .build();
        computers.append(&group);
        if !device.easy_switch.supported {
            group.add(&text_row(
                "Computer channels unavailable",
                "Wake and refresh the mouse to read supported channels.",
            ));
        }
        for host in &device.easy_switch.hosts {
            let current = Some(host.index) == device.easy_switch.current;
            group.add(&self.computer_row(host, current, verified));
        }
    }

    fn computer_row(&self, host: &Computer, current: bool, verified: bool) -> adw::ActionRow {
        let state = match host.paired {
            _ if current => "Current computer",
            Some(true) => "Paired computer",
            Some(false) => "Not paired",
            None => "Pairing unavailable",
        };
        let index = host.index;
        let row = text_row(&format!("{} · {}", u16::from(index) + 1, host.name), state);
        let switch = gtk::Button::builder()
            .label(if current { "Current" } else { "Switch" })
            .valign(gtk::Align::Center)
            .sensitive(verified && !current && host.paired == Some(true))
            .build();
        switch.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.request_host_switch(index)
        ));
        row.add_suffix(&switch);
        row
    }

    /// Restore the original buttons of the shown mouse and, with `replay`, its remembered
    /// settings. `automatic` recoveries do nothing where only the user may decide.
    pub(super) fn recover_current(&self, replay: bool, automatic: bool) {
        let controller = &self.controller;
        let listening = controller.starting() || controller.session.running();
        if listening && !automatic {
            self.set_status(
                "Mouse integration is running. Disable it before recovering button reporting.",
            );
            return;
        }
        if automatic && controller.reacquire_blocked() {
            self.set_status(
                "Another application changed button reporting. Use Recover or enable integration explicitly to continue.",
            );
            return;
        }
        if automatic
            && controller.session.used()
            && controller.restoration_confirmed() != Some(true)
        {
            self.set_status(
                "Previous reporting restoration was not confirmed. Use Recover for this mouse before resuming integration.",
            );
            return;
        }
        if listening || self.closed.get() || self.busy.get() {
            return;
        }
        let Some(device) = self.current() else { return };
        if !device.unit.online || device.identity().is_none() {
            self.set_status("Wake and refresh this mouse before recovery.");
            return;
        }
        let (backend, operation) = (self.backend(), self.operation.flag());
        self.job(
            Job::device("Recovering this mouse's previous button reporting…")
                .counting(|recovery: &Recovery| (recovery.changes > 0).then_some(recovery.changes)),
            move || {
                ensure!(!operation.is_set(), "Recovery cancelled");
                backend.recover(&device.unit)?;
                let replayed = if replay && !operation.is_set() {
                    backend.replay_remembered(&device.unit, &|| operation.is_set())
                } else {
                    Ok(0)
                };
                let (changes, replay_error) = match replayed {
                    Ok(changes) => (changes, None),
                    Err(error) => (0, Some(error.to_string())),
                };
                Ok(Recovery {
                    changes,
                    replay_error,
                })
            },
            |window, result| match result {
                Ok(recovery) => window.recovered(&recovery),
                Err(error) => window.set_status(&error.to_string()),
            },
        );
    }

    fn recovered(&self, recovery: &Recovery) {
        self.controller.recovered();
        if self.integration_warning.is_revealed() {
            // This drops the old error of the listener, but keeps one of the configuration.
            self.controller.reconcile_config();
            let error = self.controller.error();
            self.controller
                .notify(error.unwrap_or_else(|| "Previous button behavior restored.".to_owned()));
        }
        let mut text = "Previous button reporting restored.".to_owned();
        if recovery.changes > 0 {
            text += &format!(
                " Remembered settings applied · {} changes.",
                recovery.changes
            );
        }
        if let Some(error) = &recovery.replay_error {
            text += &format!(" Remembered settings were not fully applied: {error}");
        }
        if recovery.changes > 0 || recovery.replay_error.is_some() {
            self.reload_with(Some(text), READING, true);
        } else {
            self.set_status(&text);
        }
    }

    pub(super) fn remember_current(&self, enabled: bool) {
        if self.busy.get() {
            return;
        }
        let Some(device) = self.current() else { return };
        if enabled {
            self.replay_suppressed.take();
        }
        let store = self.backend.remembered.clone();
        self.job(
            Job::device("Updating remembered settings…"),
            move || store.set_enabled(&device.unit, enabled),
            move |window, result| match result {
                Ok(()) => window.set_status(if enabled {
                    "Settings will be remembered for this mouse."
                } else {
                    "Remembered settings disabled."
                }),
                // The new page shows whether they are remembered.
                Err(error) => window.reload_with(Some(error.to_string()), READING, true),
            },
        );
    }

    pub(super) fn request_host_switch(&self, index: u8) {
        let Some(device) = self.current() else { return };
        let (backend, operation) = (self.backend(), self.operation.flag());
        let identity = device.unit.stable_id.clone();
        self.hardware_job(
            Job::device("Requesting computer switch…"),
            move || {
                ensure!(!operation.is_set(), "Computer switch cancelled");
                backend.switch_host(&device.unit, index)
            },
            move |window, result| match result {
                Ok(switch) => {
                    if switch.requested {
                        // Only a sent switch ends the integration and automatic replays.
                        window.replay_suppressed.replace(identity);
                        window.controller.stop(false);
                    }
                    window.set_status(&switch.message);
                }
                Err(error) => window.set_status(&error.to_string()),
            },
            |_| {},
        );
    }
}

/// The verified mouse and how it is connected.
pub(super) fn connection(device: &Device) -> Option<(String, String)> {
    Some((device.identity()?.to_owned(), device.unit.id.clone()))
}

fn described(diagnostic: &Diagnostic) -> String {
    match &diagnostic.path {
        Some(path) => format!("{path}: {}", diagnostic.message),
        None => diagnostic.message.clone(),
    }
}

/// A row whose texts may contain anything.
pub(super) fn text_row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .build()
}

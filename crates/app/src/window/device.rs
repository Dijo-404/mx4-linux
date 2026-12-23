use std::collections::HashSet;
use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read};
use std::ops::ControlFlow;
use std::os::fd::FromRawFd;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use anyhow::ensure;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::config::{AssignmentTarget, ButtonAssignment, set_button_assignment};

use crate::backend::{Computer, Device, Diagnostic, Scan};
use crate::route::Route;
use crate::shell::Disconnected;
use crate::timer;
use crate::widgets::counted;

use super::{Job, Window};

const UNVERIFIED: &str = "This mouse has not reported its ID. Wake it, then refresh.";
pub(super) const READING: &str = "Reading connected devices… Wake the mouse if it is asleep.";

struct Recovery {
    changes: usize,
    replay_error: Option<String>,
}

impl Window {
    pub fn reload(&self) {
        self.reload_with(None, READING, true);
    }

    pub(super) fn reload_with(&self, notice: Option<String>, message: &str, recover: bool) {
        let backend = self.backend();
        self.job(
            Job::scan(message),
            move || backend.scan(),
            move |window, result| match result {
                Ok(scan) => {
                    let target = window.controller.target_identity();
                    let target = target.and_then(|identity| scan.online(&identity));
                    let confirmed = target.is_some_and(|device| {
                        let mut diagnostics = scan.diagnostics.iter();
                        !diagnostics.any(|item| item.path.is_none() || item.path == device.path)
                    });
                    if window.controller.config().is_none() {
                        window.controller.reconcile_config();
                    }
                    window.show_config();
                    window.show(scan);
                    window.recover_new_connection(recover);
                    if let Some(notice) = notice {
                        window.set_status(&notice);
                    }
                    window.resume_hardware(confirmed);
                }
                Err(error) => {
                    window.show_unread(&error.to_string());
                    window.resume_hardware(false);
                    window.set_status(&match notice {
                        Some(notice) => format!("{notice} {error}"),
                        None => error.to_string(),
                    });
                }
            },
        );
    }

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

    pub(super) fn suppresses(&self, identity: &str) -> bool {
        self.replay_suppressed.borrow().as_deref() == Some(identity)
    }

    pub(super) fn show(&self, scan: Scan) {
        self.current.set(None);
        self.devices
            .replace(scan.devices.into_iter().map(Arc::new).collect());
        self.diagnostics.replace(scan.diagnostics);
        self.render();
    }

    pub(super) fn show_unread(&self, reason: &str) {
        if self.current().is_none() {
            self.show(Scan {
                diagnostics: vec![Diagnostic {
                    path: None,
                    message: reason.to_owned(),
                    permission_denied: false,
                }],
                ..Scan::default()
            });
        }
    }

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
                self.set_status(&self.readback_summary(&diagnostics));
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
                "No MX Master 4 found."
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

    fn readback_summary(&self, diagnostics: &[Diagnostic]) -> String {
        if self.demo {
            return "Preview · all changes are simulated".to_owned();
        }
        let mut text = "Mouse connected.".to_owned();
        if !diagnostics.is_empty() {
            let messages: Vec<_> = diagnostics.iter().map(|item| &*item.message).collect();
            text.push(' ');
            text.push_str(&messages.join(" · "));
        }
        text
    }

    pub fn render_workspace(&self) {
        self.clear_controls();
        self.shell.build_workspace();
        let target = self.selected_target.get();
        self.selected_target
            .set(target.filter(|target| self.shell.has_target(*target)));
        self.shell.update_route();
    }

    fn clear_controls(&self) {
        self.setting_widgets.take();
        self.shell.clear_workspace();
        crate::widgets::clear(&self.shell.controls);
    }

    pub(super) fn forget_values(&self) {
        self.current.set(None);
        self.clear_controls();
        self.add_profiles();
    }

    pub(super) fn refresh_after_write(&self, notice: String) {
        self.forget_values();
        self.reload_with(Some(notice), READING, true);
    }

    pub(super) fn update_current(&self, change: impl FnOnce(&mut Device)) {
        let mut devices = self.devices.borrow_mut();
        if let Some(device) = self.current.get().and_then(|index| devices.get_mut(index)) {
            change(Arc::make_mut(device));
        }
    }

    pub(super) fn nodes_changed(&self, events: &mut impl Read) {
        let mut buffer = [0; 4096];
        let mut relevant = false;
        while let Ok(length @ 1..) = events.read(&mut buffer) {
            relevant |= buffer[..length].windows(6).any(|name| name == b"hidraw");
        }
        if relevant {
            self.schedule_refresh(true);
        }
    }

    pub(super) fn schedule_refresh(&self, automatic: bool) {
        if automatic && self.refresh_timer.is_set() {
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
                        let blocked =
                            automatic && window.awake().is_some() && window.unsaved_draft();
                        if window.demo || !window.controller.reconnect_now() {
                            window.refresh_due.set(blocked);
                            if !blocked {
                                window.reload();
                            }
                        }
                    }
                    ControlFlow::Break(())
                }
            ),
        );
    }

    pub(super) fn refresh_if_due(&self) {
        if self.refresh_due.get() && !self.unsaved_draft() {
            self.schedule_refresh(true);
        }
    }

    pub fn add_device(&self) {
        const GUIDANCE: &str = "Pair in your desktop's Bluetooth settings or connect a Logi Bolt receiver, then wake the mouse. Checking connected devices…";
        self.navigate(Route::Home);
        if self.occupied() {
            self.set_status(GUIDANCE);
            self.schedule_refresh(false);
        } else {
            self.reload_with(None, GUIDANCE, true);
        }
    }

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
            Job::files("Saving action…"),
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
                        "Action saved."
                    } else {
                        "Action saved. Enable mouse integration to use it."
                    });
                }
                Err(error) => {
                    window.local_config_finished(&error.to_string());
                    if window.awake().is_some() {
                        window.render_workspace();
                    }
                }
            },
        );
    }

    pub fn add_device_policies(&self, settings: &gtk::Box, computers: &gtk::Box) {
        let Some(device) = self.current() else { return };
        let verified = device.identity().is_some();
        let group = adw::PreferencesGroup::builder()
            .title("Remember and reconnect")
            .build();
        if !verified {
            group.set_description(Some(UNVERIFIED));
        }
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
            .subtitle("Applies them again when this mouse reconnects.")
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
            "While mouse integration is on, it starts again when this mouse reconnects.",
        ));
        let row = text_row(
            "Recover mouse buttons",
            "Gives the buttons their own functions back if they stop working after a crash or a lost connection.",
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

        let group = adw::PreferencesGroup::new();
        if !verified {
            group.set_description(Some(UNVERIFIED));
        }
        computers.append(&group);
        if !device.easy_switch.supported {
            group.add(&text_row(
                "Computers unavailable",
                "The mouse did not report its computers. Wake it, then refresh.",
            ));
        }
        for host in &device.easy_switch.hosts {
            let current = Some(host.index) == device.easy_switch.current;
            group.add(&self.computer_row(host, current, verified));
        }
    }

    fn computer_row(&self, host: &Computer, current: bool, verified: bool) -> adw::ActionRow {
        let state = match host.paired {
            _ if current => "In use now",
            Some(true) => "Paired",
            Some(false) => "Not paired",
            None => "The mouse did not report if it is paired",
        };
        let index = host.index;
        let row = text_row(&format!("{} · {}", u16::from(index) + 1, host.name), state);
        if current || host.paired != Some(true) {
            return row;
        }
        let switch = gtk::Button::builder()
            .label("Switch")
            .valign(gtk::Align::Center)
            .sensitive(verified)
            .build();
        switch.update_property(&[Property::Label(&format!("Switch to {}", host.name))]);
        switch.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.request_host_switch(index)
        ));
        row.add_suffix(&switch);
        row
    }

    pub(super) fn recover_current(&self, replay: bool, automatic: bool) {
        let controller = &self.controller;
        if controller.starting() || controller.session.running() {
            if !automatic {
                self.set_status(
                    "Mouse integration is on. Disable it before you recover the mouse buttons.",
                );
            }
            return;
        }
        if automatic && controller.reacquire_blocked() {
            self.set_status(
                "Another program took over the mouse buttons. Use Recover or enable mouse integration to continue.",
            );
            return;
        }
        if automatic
            && controller.session.used()
            && controller.restoration_confirmed() != Some(true)
        {
            self.set_status(
                "It was not confirmed that the mouse buttons work normally again. Use Recover in the mouse settings, then enable mouse integration.",
            );
            return;
        }
        if self.closed.get() || self.busy.get() {
            return;
        }
        let Some(device) = self.current() else { return };
        if !device.unit.online || device.identity().is_none() {
            self.set_status("Wake the mouse and refresh before you recover its buttons.");
            return;
        }
        let (backend, operation) = (self.backend(), self.operation.flag());
        self.job(
            Job::device("Recovering the mouse buttons…")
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
            self.controller.reconcile_config();
            let error = self.controller.error();
            self.controller
                .notify(error.unwrap_or_else(|| "Previous button behavior restored.".to_owned()));
        }
        let mut text = "Previous button behavior restored.".to_owned();
        if recovery.changes > 0 {
            let changes = counted(recovery.changes, "change");
            text += &format!(" Remembered settings applied · {changes}.");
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
                    "Settings are no longer remembered for this mouse."
                }),
                Err(error) => window.reload_with(Some(error.to_string()), READING, true),
            },
        );
    }

    pub(super) fn request_host_switch(&self, index: u8) {
        let Some(device) = self.current() else { return };
        let (backend, operation) = (self.backend(), self.operation.flag());
        let identity = device.unit.stable_id.clone();
        self.hardware_job(
            Job::device("Switching computer…"),
            move || {
                ensure!(!operation.is_set(), "Computer switch cancelled");
                backend.switch_host(&device.unit, index)
            },
            move |window, result| match result {
                Ok(switch) => {
                    if switch.requested && window.controller.requested() {
                        window.resume_hardware(false);
                    } else if switch.requested {
                        window.replay_suppressed.replace(identity);
                    }
                    window.set_status(&switch.message);
                }
                Err(error) => window.set_status(&error.to_string()),
            },
            |_| {},
        );
    }
}

// Not a `GFileMonitor`: it also wakes for every write to a node, and `/dev/null` alone gets many.
pub(super) fn watch_nodes(directory: &CStr) -> io::Result<File> {
    // SAFETY: it takes no pointers, and its result is checked.
    let descriptor = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new, so nothing else owns it.
    let events = unsafe { File::from_raw_fd(descriptor) };
    let changes = libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB | libc::IN_MOVE;
    // SAFETY: `directory` is NUL-terminated and outlives the call.
    if unsafe { libc::inotify_add_watch(descriptor, directory.as_ptr(), changes) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(events)
}

pub(super) fn connection(device: &Device) -> Option<(String, String)> {
    Some((device.identity()?.to_owned(), device.unit.id.clone()))
}

fn described(diagnostic: &Diagnostic) -> String {
    match &diagnostic.path {
        Some(path) => format!("{path}: {}", diagnostic.message),
        None => diagnostic.message.clone(),
    }
}

pub(super) fn text_row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .build()
}

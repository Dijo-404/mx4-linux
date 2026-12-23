use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use mx4_core::profiles::lost_settings;
use serde_json::Value;

use crate::backend::{Battery, Device, Scan};
use crate::timer;
use crate::widgets::counted;

use super::device::connection;
use super::{Job, Window};

impl Window {
    pub(super) fn check_after_wake(&self) {
        if self.demo || self.closed.get() || self.wake_timer.is_set() {
            return;
        }
        self.wake_timer.repeat(
            Duration::from_secs(1),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                ControlFlow::Break(()),
                move || window.check_remembered()
            ),
        );
    }

    fn check_remembered(&self) -> ControlFlow<()> {
        let controller = &self.controller;
        let Some(identity) = controller.target_identity() else {
            return ControlFlow::Break(());
        };
        if self.quitting.get()
            || !controller.requested()
            || self.suppresses(&identity)
            || controller.reconnect_scheduled()
            || controller.reconnect_busy()
        {
            return ControlFlow::Break(());
        }
        if self.replay_blocked() {
            return ControlFlow::Continue(());
        }
        let remembered = self.backend.remembered.get(Some(&identity));
        let remembered = remembered.ok().flatten();
        if remembered.is_none() && self.awake().is_some() {
            return ControlFlow::Break(());
        }
        let backend = self.backend();
        self.polling.set(true);
        self.background(
            move || backend.scan(),
            move |window, result| {
                window.polling.set(false);
                let Ok(scan) = result else { return };
                let Some(device) = scan.online(&identity).cloned() else {
                    return;
                };
                window
                    .observed_online
                    .borrow_mut()
                    .extend(connection(&device));
                let lost = remembered.is_some_and(|remembered| {
                    !lost_settings(&device.unit.settings, &remembered).is_empty()
                });
                let stale = window.awake().is_none();
                if !lost && !stale {
                    return;
                }
                if window.replay_blocked() {
                    window.check_after_wake();
                    return;
                }
                if stale {
                    window.show(scan);
                }
                if lost {
                    window.replay(device);
                }
            },
        );
        ControlFlow::Break(())
    }

    fn replay(&self, device: Device) {
        let (backend, operation) = (self.backend(), self.operation.flag());
        self.wake_replaying.set(true);
        self.hardware_job(
            Job::device("Reapplying remembered settings…").counting(|count| Some(*count)),
            move || backend.replay_remembered(&device.unit, &|| operation.is_set()),
            |window, result| {
                window.wake_replaying.set(false);
                window.refresh_after_write(match result {
                    Ok(count) => format!(
                        "Remembered settings applied · {}.",
                        counted(count, "change")
                    ),
                    Err(error) => format!("Remembered settings were not fully applied: {error}"),
                });
            },
            |window| window.wake_replaying.set(false),
        );
    }

    fn replay_blocked(&self) -> bool {
        let editor = self.editor.borrow().clone();
        self.occupied()
            || self.polling.get()
            || !self.controller.idle()
            || editor.is_some_and(|editor| editor.dirty() || editor.saving())
            || self.unsaved_draft()
    }

    pub(super) fn unsaved_draft(&self) -> bool {
        let profile_name = self.profile_name.borrow().clone();
        self.widget.is_visible()
            && (self.range_draft()
                || profile_name
                    .is_some_and(|entry| entry.root().is_some() && !entry.text().is_empty()))
    }

    pub(super) fn keep_page(&self, scan: &Scan, selected: Option<&str>) -> bool {
        let Some(id) = selected else { return true };
        let live = scan.devices.iter().find(|device| device.unit.id == id);
        let shown = self
            .awake()
            .and_then(|device| device.unit.stable_id.clone());
        let Some(live) = live.filter(|live| live.unit.stable_id == shown) else {
            return false;
        };
        self.update_current(|device| {
            device.unit.id.clone_from(&live.unit.id);
            device.path.clone_from(&live.path);
        });
        self.show_values(live);
        true
    }

    pub(super) fn watch_battery(&self) {
        if !self.battery_needed() {
            self.battery_timer.cancel();
        } else if !self.battery_timer.is_set() {
            self.battery_timer.repeat(
                Duration::from_secs(30),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    #[upgrade_or]
                    ControlFlow::Break(()),
                    move || {
                        if !window.battery_needed() {
                            return ControlFlow::Break(());
                        }
                        window.refresh_if_due();
                        window.refresh_battery();
                        ControlFlow::Continue(())
                    }
                ),
            );
        }
    }

    fn battery_needed(&self) -> bool {
        let device = self.awake().filter(|_| !self.closed.get());
        let Some((identity, id)) = device.and_then(|device| connection(&device)) else {
            return false;
        };
        if self.widget.is_visible() {
            return true;
        }
        let controller = &self.controller;
        if controller.session.ready() {
            let config = controller.config();
            return config.is_some_and(|config| config.haptic_power_save == Some(true));
        }
        let remembered = self.backend.remembered.get(Some(&identity));
        controller.requested()
            || matches!(remembered, Ok(Some(_)))
            || !self.observed_online.borrow().contains(&(identity, id))
    }

    pub(super) fn refresh_battery(&self) {
        if self.occupied() || self.polling.get() || self.quitting.get() || self.closed.get() {
            return;
        }
        let Some(device) = self.awake() else { return };
        let Some(connection) = connection(&device) else {
            return;
        };
        let backend = self.backend();
        self.polling.set(true);
        self.background(
            {
                let device = device.clone();
                move || backend.battery(&device.unit)
            },
            move |window, result| {
                window.polling.set(false);
                let answered = result.is_ok();
                if !answered {
                    window.observed_online.borrow_mut().remove(&connection);
                }
                if !window.shows_unit(&device) {
                    return;
                }
                let battery: Battery = result.unwrap_or_default();
                window.update_current(|device| device.battery = battery);
                window.shell.update_battery();
                // A Bolt receiver keeps its node while the mouse is away: only this answer shows a wake.
                let observed = window.observed_online.borrow().contains(&connection);
                if answered && !observed && !window.demo && !window.unsaved_draft() {
                    window.reload();
                }
            },
        );
    }

    pub(super) fn shows_unit(&self, device: &Arc<Device>) -> bool {
        self.current().is_some_and(|current| {
            current.unit.id == device.unit.id && current.unit.stable_id == device.unit.stable_id
        })
    }

    pub(super) fn resync_settings(&self) {
        let now = timer::now();
        let recent = |last| now.duration_since(last) < Duration::from_secs(10);
        if self.demo || self.closed.get() || self.resynced_at.get().is_some_and(recent) {
            return;
        }
        let Some(device) = self.awake().filter(|_| self.may_resync()) else {
            return;
        };
        let Some(identity) = device.identity().map(str::to_owned) else {
            return;
        };
        self.resynced_at.set(Some(now));
        let backend = self.backend();
        self.polling.set(true);
        self.background(
            move || backend.scan(),
            move |window, result| {
                window.polling.set(false);
                let Ok(scan) = result else { return };
                if !window.may_resync() || !window.shows_unit(&device) {
                    return;
                }
                let live = scan.online(&identity);
                if let Some(live) = live.filter(|live| live.unit.id == device.unit.id) {
                    window.show_values(live);
                }
            },
        );
    }

    fn may_resync(&self) -> bool {
        !self.occupied()
            && !self.polling.get()
            && !self.quitting.get()
            && !self.controller.starting()
            && !self.controller.session.stopping()
            && !self.range_draft()
    }

    fn show_values(&self, live: &Device) {
        let keys: Vec<_> = self.setting_widgets.borrow().keys().cloned().collect();
        for (name, key) in keys {
            if self.drafted(&name, key) {
                continue;
            }
            let value = live.setting(&name).map(|setting| match key {
                Some(key) => setting.value[key.to_string()].clone(),
                None => setting.value.clone(),
            });
            if let Some(value) = value.filter(|value| *value != Value::Null) {
                self.confirm_value(&name, key, value);
            }
        }
        self.update_current(|device| device.battery = live.battery.clone());
        self.shell.update_battery();
        self.shell.update_readback();
    }
}

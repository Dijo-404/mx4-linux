//! Reading and showing the mouse, and the jobs that belong to it.

use mx4_core::config::ButtonAssignment;

use crate::backend::Scan;

use super::{Job, Window};

const READING: &str = "Reading connected devices… Wake the mouse if it is asleep.";

impl Window {
    /// Read all mice and show them.
    pub fn reload(&self) {
        self.reload_with(None, READING, true);
    }

    /// `notice` stays in the status line afterwards. `recover` allows the recovery and the replay
    /// of remembered settings for a mouse that was not awake in the last scan.
    pub(super) fn reload_with(&self, notice: Option<String>, message: &str, recover: bool) {
        // SKELETON: the agent ports `loaded` and `failed`; this shows the scan only.
        let backend = self.backend();
        self.job(
            Job::scan(message),
            move || backend.scan(),
            move |window, result| match result {
                Ok(scan) => {
                    window.render(&scan);
                    if let Some(notice) = notice {
                        window.set_status(&notice);
                    }
                }
                Err(error) => window.set_status(&error.to_string()),
            },
        );
    }

    /// Show a scan: the workspace of an awake mouse or a page about what to do.
    pub(super) fn render(&self, scan: &Scan) {
        // SKELETON: selects the first device and builds nothing.
        self.devices
            .replace(scan.devices.iter().cloned().map(Into::into).collect());
        self.current.set((!scan.devices.is_empty()).then_some(0));
        let id = scan.devices.first().map(|device| device.unit.id.clone());
        self.selected_id.replace(id);
        if self.awake().is_some() {
            self.render_workspace();
        }
        self.shell.update_devices(scan);
        self.shell.update_home();
        self.shell.update_context();
        self.shell.update_route();
        self.add_profiles();
        self.set_status(if self.demo {
            "Preview · all changes are simulated"
        } else {
            ""
        });
    }

    /// Rebuild the device page with the present values and assignments.
    pub fn render_workspace(&self) {
        self.clear_controls();
        self.shell.build_workspace();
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

    /// Show how to pair, and look again now or after the running job.
    pub fn add_device(&self) {
        crate::not_ported("Window::add_device");
    }

    /// The user chose a mouse of the last scan.
    pub fn select_device(&self, index: usize) {
        crate::not_ported("Window::select_device");
    }

    /// Assign a button in the scope of this application (`None` for General).
    pub fn save_button_assignment(
        &self,
        cid: u16,
        assignment: ButtonAssignment,
        app_id: Option<&str>,
    ) {
        crate::not_ported("Window::save_button_assignment");
    }

    /// Add the rows about remembering, recovery and the computers.
    pub fn add_device_policies(&self, settings: &gtk::Box, computers: &gtk::Box) {
        crate::not_ported("Window::add_device_policies");
    }

    /// Restore the original buttons of the shown mouse and, with `replay`, its remembered
    /// settings. `automatic` recoveries do nothing where only the user may decide.
    pub(super) fn recover_current(&self, replay: bool, automatic: bool) {
        todo!("agent window: recover_current")
    }

    pub(super) fn remember_current(&self, enabled: bool) {
        todo!("agent window: remember_current")
    }

    pub(super) fn request_host_switch(&self, index: u8) {
        todo!("agent window: request_host_switch")
    }
}

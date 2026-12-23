use anyhow::Result;
use gtk::prelude::*;

use crate::backend::Device;
use crate::background::Flag;
use crate::widgets::counted;

use super::Window;
use super::device::READING;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Device,
    Scan,
    Files,
}

pub struct Job<T> {
    message: String,
    kind: Kind,
    changes: fn(&T) -> Option<usize>,
}

impl<T> Job<T> {
    fn new(kind: Kind, message: &str) -> Self {
        Self {
            message: message.to_owned(),
            kind,
            changes: |_| None,
        }
    }

    pub fn device(message: &str) -> Self {
        Self::new(Kind::Device, message)
    }

    pub fn scan(message: &str) -> Self {
        Self::new(Kind::Scan, message)
    }

    pub fn files(message: &str) -> Self {
        Self::new(Kind::Files, message)
    }

    pub fn counting(mut self, changes: fn(&T) -> Option<usize>) -> Self {
        self.changes = changes;
        self
    }
}

impl Window {
    pub fn job<T: Send + 'static>(
        &self,
        job: Job<T>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&Self, Result<T>) + 'static,
    ) -> bool {
        if self.occupied() || self.quitting.get() {
            return false;
        }
        self.busy.set(true);
        self.show_busy(true);
        self.cancel_device.set_visible(job.kind != Kind::Files);
        self.set_status(&job.message);
        self.update_desktop_status();
        let (this, operation) = (self.this.clone(), self.operation.flag());
        self.worker.run(work, move |result| {
            let Some(window) = this.upgrade().filter(|window| !window.closed.get()) else {
                return;
            };
            window.busy.set(false);
            window.show_busy(false);
            window.cancel_device.set_visible(false);
            let stale = operation.is_set() && job.kind != Kind::Files;
            if stale && job.kind == Kind::Device {
                window.forget_values();
                window.selected_target.set(None);
            }
            window.update_desktop_status();
            if stale {
                window.report_stale(&job, result);
            } else {
                done(&window, result);
            }
        });
        true
    }

    fn report_stale<T>(&self, job: &Job<T>, result: Result<T>) {
        const REFRESH: &str = "Refresh to see the current settings.";
        if job.kind == Kind::Scan {
            const CANCELLED: &str = "Reading was cancelled.";
            self.show_unread(CANCELLED);
            self.set_status(&format!("{CANCELLED} {REFRESH}"));
            return;
        }
        let message = match result {
            Err(error) => {
                let detail: String = error.to_string().trim().chars().take(1200).collect();
                format!("The cancelled operation reported: {detail}")
            }
            Ok(result) => {
                let progress = (job.changes)(&result).map_or_else(String::new, |count| {
                    format!(" with {}", counted(count, "change"))
                });
                format!("The operation finished{progress} before it was cancelled.")
            }
        };
        self.set_status(&format!("{message} {REFRESH}"));
        self.reload_with(Some(message), READING, false);
    }

    pub(super) fn save<T: Send + 'static>(
        &self,
        message: &str,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&Self, Result<T>) + 'static,
    ) {
        if self.occupied() {
            self.background(work, done);
        } else {
            self.job(Job::files(message), work, done);
        }
    }

    pub fn background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&Self, Result<T>) + 'static,
    ) {
        let this = self.this.clone();
        self.worker.run(work, move |result| {
            if let Some(window) = this.upgrade().filter(|window| !window.closed.get()) {
                done(&window, result);
            }
        });
    }

    fn show_busy(&self, busy: bool) {
        self.enable_controls(!busy);
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
    }

    fn enable_controls(&self, enabled: bool) {
        self.shell.controls.set_sensitive(enabled);
        self.shell.profile_controls.set_sensitive(enabled);
        self.refresh.set_sensitive(enabled);
    }

    pub(super) fn occupied(&self) -> bool {
        self.busy.get() || self.pending_hardware.get().is_some()
    }

    pub fn hardware_job<T: Send + 'static>(
        &self,
        job: Job<T>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&Self, Result<T>) + 'static,
        aborted: impl FnOnce(&Self) + 'static,
    ) {
        if self.occupied() || self.closed.get() || self.quitting.get() {
            return;
        }
        let token = self.hardware_token.renew();
        self.set_hardware_wait(Some(token));
        let resumption = Resumption {
            operation: self.operation.flag(),
            intent: self.controller.intent(),
            wanted: self.controller.requested(),
            identity: self
                .current()
                .and_then(|device| device.unit.stable_id.clone()),
        };
        self.controller.set_paused(true);
        let this = self.this.clone();
        let stopped = move |restored| {
            let Some(window) = this.upgrade() else { return };
            if window.pending_hardware.get() == Some(token) {
                window.set_hardware_wait(None);
            }
            if window.closed.get() {
                return;
            }
            if resumption.stale() {
                aborted(&window);
                return;
            }
            if restored != Some(true) {
                aborted(&window);
                window.controller.set_paused(false);
                if resumption.wanted {
                    window.controller.schedule_reconnect(true);
                }
                window.set_status(
                    "It was not confirmed that the mouse buttons work normally again, so nothing was changed. Use Recover in the mouse settings, then try again.",
                );
                return;
            }
            window.job(job, work, move |window, result| {
                let this = window.this.clone();
                window
                    .hardware_resume
                    .replace(Some(Box::new(move |confirmed| {
                        if let Some(window) = this.upgrade() {
                            window.resume(&resumption, confirmed);
                        }
                    })));
                done(window, result);
                if !window.busy.get() {
                    window.resume_hardware(true);
                }
            });
        };
        self.controller.wait_stopped(true, Box::new(stopped));
    }

    pub(super) fn resume_hardware(&self, confirmed: bool) {
        let resume = self.hardware_resume.take();
        if let Some(resume) = resume {
            resume(confirmed);
        }
    }

    fn resume(&self, resumption: &Resumption, confirmed: bool) {
        if resumption.stale() {
            return;
        }
        self.controller.set_paused(false);
        if !resumption.wanted || self.closed.get() || !self.controller.requested() {
            return;
        }
        let same = |device: &Device| device.unit.stable_id == resumption.identity;
        if confirmed && !self.busy.get() && self.awake().is_some_and(|device| same(&device)) {
            self.controller.start(true);
        } else {
            self.controller.schedule_reconnect(true);
        }
    }

    fn set_hardware_wait(&self, token: Option<u64>) {
        self.pending_hardware.set(token);
        let active = self.occupied();
        self.cancel_device.set_visible(active);
        self.enable_controls(!active);
        self.update_desktop_status();
    }

    pub(super) fn cancel_hardware(&self) {
        self.hardware_resume.take();
        self.set_hardware_wait(None);
        self.operation.renew();
        if self.controller.reconnect_busy() {
            self.controller.disable();
        } else {
            self.controller.set_paused(false);
            self.controller
                .schedule_reconnect(!self.wake_replaying.get());
        }
        self.wake_replaying.set(false);
        self.controller.reconnect_cancelled();
        self.set_status("Cancelling… The mouse finishes its current step first.");
    }
}

struct Resumption {
    operation: Flag,
    intent: Flag,
    wanted: bool,
    identity: Option<String>,
}

impl Resumption {
    fn stale(&self) -> bool {
        self.operation.is_set() || self.intent.is_set()
    }
}

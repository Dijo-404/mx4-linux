//! Jobs: work about the mouse or local files, off the main thread and one at a time.
//!
//! | 0.2 | Here |
//! | :--- | :--- |
//! | `job`, `background` | the same; `done(&Window, Result<T>)` replaces `done` and `failed` |
//! | `busy`, `polling` | cells, changed on the main thread only |
//! | `operation_epoch`, `hardware_cancelled` | [`Epoch`](crate::background::Epoch) `operation`: a job captures its flag |
//! | `pending_hardware` | the token of the hardware job that waits for a stopped listener |
//! | `_intent_generation` | [`Controller::intent`](crate::controller::Controller::intent) |

use anyhow::Result;
use gtk::prelude::*;

use crate::backend::Device;
use crate::background::Flag;

use super::Window;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Device,
    Scan,
    Files,
}

/// How a job appears and what its cancellation means.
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

    /// Changes the mouse. After a cancel its result is reported, but never applied.
    pub fn device(message: &str) -> Self {
        Self::new(Kind::Device, message)
    }

    /// Only reads the mouse. After a cancel it must not start itself again.
    pub fn scan(message: &str) -> Self {
        Self::new(Kind::Scan, message)
    }

    /// Only changes local files, so a cancelled device operation does not make it stale.
    pub fn files(message: &str) -> Self {
        Self::new(Kind::Files, message)
    }

    /// How many confirmed changes a result contains, for the report after a cancel.
    pub fn counting(mut self, changes: fn(&T) -> Option<usize>) -> Self {
        self.changes = changes;
        self
    }
}

impl Window {
    /// Run a job with the controls disabled. Without a result `false` is returned, and nothing
    /// is called: another job runs or waits, or the window is quitting.
    ///
    /// `done` runs later on the main thread, with the window no longer busy, so it may start the
    /// next job. It is not called if the window closed, or if a device job became stale.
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
            let stale = operation.is_set();
            if stale {
                window.forget_values();
                window.selected_target.set(None);
            }
            window.update_desktop_status();
            if stale && job.kind != Kind::Files {
                window.report_stale(&job, result);
            } else {
                done(&window, result);
            }
        });
        true
    }

    /// Always consume a late completion, including confirmed partial counts, while refusing to
    /// apply an old readback.
    fn report_stale<T>(&self, job: &Job<T>, result: Result<T>) {
        let message = match result {
            Err(error) => {
                let detail: String = error.to_string().trim().chars().take(1200).collect();
                format!("Previous device operation: {detail}")
            }
            Ok(result) => {
                let progress = (job.changes)(&result).map_or_else(String::new, |count| {
                    format!(" with {count} confirmed changes")
                });
                format!("Previous device operation finished{progress} before cancellation.")
            }
        };
        self.set_status(&format!("{message} Refresh to read current settings."));
        // A cancelled read must not start itself again, nor may its reread repeat cancelled work.
        if job.kind != Kind::Scan {
            self.reload_with(
                Some(message),
                "Reading connected devices… Wake the mouse if it is asleep.",
                false,
            );
        }
    }

    /// Queue work behind any job, without blocking the controls. `done` is not called if the
    /// window closed.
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

    /// A job runs, or waits for the listener to stop.
    pub(super) fn occupied(&self) -> bool {
        self.busy.get() || self.pending_hardware.get().is_some()
    }

    /// Stop the listener with a confirmed restoration, run a device job, and resume the listener.
    ///
    /// It resumes after the scan that `done` starts, or right after `done` if it starts none; an
    /// unconfirmed scan resumes through a reconnect. `aborted` runs instead of the job if the
    /// restoration was not confirmed or the user changed their mind.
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
                    // The reconnect recovers this unit before it listens again.
                    window.controller.schedule_reconnect(true);
                }
                window.set_status(
                    "Button restoration was not confirmed. Recover this mouse before changing its mappings or computer.",
                );
                return;
            }
            window.job(job, work, move |window, result| {
                // `done` may ask for a fresh scan, as after a whole profile. Keep the pause until
                // that readback resolves it. A failure resumes like a success: a reconnect job
                // here would replace its error text.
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

    /// End the pause of the last hardware job, if it is still there.
    pub(super) fn resume_hardware(&self, confirmed: bool) {
        let resume = self.hardware_resume.take();
        if let Some(resume) = resume {
            resume(confirmed);
        }
    }

    fn resume(&self, resumption: &Resumption, confirmed: bool) {
        if resumption.stale() {
            return; // Whoever changed that has ended the pause.
        }
        self.controller.set_paused(false);
        if !resumption.wanted || self.closed.get() || !self.controller.requested() {
            return;
        }
        let same = |device: &Device| device.unit.stable_id == resumption.identity;
        if confirmed && !self.busy.get() && self.awake().is_some_and(|device| same(&device)) {
            self.controller.start(true);
        } else {
            // The reconnect scans, recovers and verifies this unit before it listens again.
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

    /// The user's Cancel. The running request to the mouse ends by itself; its result is stale.
    pub(super) fn cancel_hardware(&self) {
        self.hardware_resume.take();
        self.set_hardware_wait(None);
        self.operation.renew();
        if self.controller.reconnect_busy() {
            // This ends the retries too, also for the next login.
            self.controller.disable();
        } else {
            // Cancelling a device operation must not revoke the requested integration, but its
            // reconnect must not repeat a replay that was just cancelled.
            self.controller.set_paused(false);
            self.controller
                .schedule_reconnect(!self.wake_replaying.get());
        }
        self.wake_replaying.set(false);
        self.controller.reconnect_cancelled();
        self.set_status("Cancelling device operation after the current request…");
    }
}

/// What has to be unchanged for the listener to resume after a hardware job.
struct Resumption {
    operation: Flag,
    intent: Flag,
    wanted: bool,
    identity: Option<String>,
}

impl Resumption {
    /// The operation was cancelled, or the user enabled or disabled the integration.
    fn stale(&self) -> bool {
        self.operation.is_set() || self.intent.is_set()
    }
}

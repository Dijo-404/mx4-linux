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
        if self.busy.get() || self.pending_hardware.get().is_some() || self.quitting.get() {
            return false;
        }
        self.busy.set(true);
        self.show_busy(true);
        self.cancel_device.set_visible(job.kind != Kind::Files);
        self.set_status(&job.message);
        crate::controller::Host::update_desktop_status(self);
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
            crate::controller::Host::update_desktop_status(&*window);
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
        self.shell.controls.set_sensitive(!busy);
        self.shell.profile_controls.set_sensitive(!busy);
        self.refresh.set_sensitive(!busy);
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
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
        todo!("agent window: hardware_job")
    }

    /// The user's Cancel. The running request to the mouse ends by itself; its result is stale.
    pub(super) fn cancel_hardware(&self) {
        todo!("agent window: cancel_hardware")
    }
}

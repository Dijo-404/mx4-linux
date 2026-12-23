mod adjust;
mod events;
mod execute;
#[cfg(test)]
mod fake;
mod integration;
mod ring;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result};
use gtk::glib;
use mx4_core::config::{Config, DesktopConfigStore, LocalStep, resolve_config};
use mx4_core::execute::{Executor, ToggleState};
use mx4_core::niri::{ContextEvent, FocusedWindow};

use crate::backend::{Backend, Device, Scan};
use crate::background::{Flag, Mailbox, Worker};
use crate::device_process::{DeviceMessage, DeviceProcess};
use crate::ring::RingCallbacks;
use crate::session::Session;

use execute::Request;
pub use integration::Reconnected;

pub enum Message {
    Device(DeviceMessage),
    Focus {
        token: u64,
        event: ContextEvent,
    },
    RingFocus {
        token: u64,
    },
    ConfigSaved,
    AssignmentCleared,
    ShowUtility {
        operation: LocalStep,
        abandoned: Flag,
        shown: mpsc::Sender<Result<()>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorPage {
    Ring,
    Actions,
}

pub trait Host {
    fn busy(&self) -> bool;
    fn current(&self) -> Option<Arc<Device>>;
    fn backend(&self) -> Backend;
    fn reconnect_job(
        &self,
        work: Box<dyn FnOnce() -> Result<Reconnected> + Send>,
        done: Box<dyn FnOnce(Result<Reconnected>)>,
    );
    fn show_scan(&self, scan: Scan, selected: Option<&str>);
    fn shows(&self, scan: &Scan) -> bool;
    fn settings_replayed(&self, device: &Device);
    fn allow_replay(&self);
    fn replay_after_wake(&self);
    fn update_desktop_status(&self);
    fn request_refused(&self);
    fn desktop_config_changed(&self);
    fn local_assignment_cleared(&self);
    fn create_ring(&self, callbacks: RingCallbacks) -> Rc<dyn RingView>;
    fn show_utility(&self, operation: &LocalStep) -> Result<()>;
    fn open_editor(&self, cid: Option<u16>, page: EditorPage) -> Result<()>;
}

pub trait RingView {
    fn show(&self, config: &Config, preview: bool) -> Result<()>;
    fn visible(&self) -> bool;
    fn preview(&self) -> bool;
    fn dismiss(&self);
    fn hide(&self);
    fn yield_keyboard(&self);
    fn resume_keyboard(&self);
    fn overlay_supported(&self) -> bool;
}

pub struct Parts {
    pub demo: bool,
    pub store: DesktopConfigStore,
    pub intent: PathBuf,
    pub process: Arc<DeviceProcess>,
    pub mailbox: Arc<Mailbox<Message>>,
    pub executor: Arc<Executor>,
    pub worker: Worker,
}

pub struct Controller {
    this: Weak<Self>,
    host: Weak<dyn Host>,
    demo: bool,
    pub store: DesktopConfigStore,
    pub session: Session,
    intent_path: PathBuf,
    mailbox: Arc<Mailbox<Message>>,
    executor: Arc<Executor>,
    worker: Worker,
    toggles: Arc<ToggleState>,

    config: RefCell<Option<Arc<Config>>>,
    effective: RefCell<Option<Arc<Config>>>,
    error: RefCell<Option<String>>,
    message: RefCell<String>,
    closed: Cell<bool>,

    integration: integration::Integration,
    focus: events::Focus,
    ring: ring::Ring,
    adjusting: adjust::Adjusting,
    running: execute::Running,
}

impl glib::clone::Downgrade for Controller {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Controller {
    pub fn new(host: Weak<dyn Host>, parts: Parts) -> Rc<Self> {
        let controller = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            host,
            demo: parts.demo,
            store: parts.store,
            session: Session::new(parts.process),
            intent_path: parts.intent,
            mailbox: parts.mailbox,
            executor: parts.executor,
            worker: parts.worker,
            toggles: Arc::default(),
            config: RefCell::default(),
            effective: RefCell::default(),
            error: RefCell::default(),
            message: RefCell::new(
                "Enable mouse integration to use the Actions Ring and your button shortcuts."
                    .to_owned(),
            ),
            closed: Cell::default(),
            integration: integration::Integration::default(),
            focus: events::Focus::default(),
            ring: ring::Ring::default(),
            adjusting: adjust::Adjusting::default(),
            running: execute::Running::default(),
        });
        controller.reload_config();
        controller.listen();
        controller
    }

    fn listen(&self) {
        let (this, mailbox) = (self.this.clone(), self.mailbox.clone());
        glib::spawn_future_local(async move {
            while let Some(messages) = mailbox.next().await {
                let Some(controller) = this.upgrade() else {
                    break;
                };
                for message in messages {
                    controller.receive(message);
                }
            }
        });
    }

    pub fn mailbox(&self) -> Arc<Mailbox<Message>> {
        self.mailbox.clone()
    }

    fn host(&self) -> Option<Rc<dyn Host>> {
        self.host.upgrade()
    }

    pub fn config(&self) -> Option<Arc<Config>> {
        self.config.borrow().clone()
    }

    pub fn active_config(&self) -> Option<Arc<Config>> {
        let effective = self.effective.borrow().clone();
        effective.or_else(|| self.config())
    }

    pub fn error(&self) -> Option<String> {
        self.error.borrow().clone()
    }

    pub fn message(&self) -> String {
        self.message.borrow().clone()
    }

    pub fn notify(&self, message: impl Into<String>) {
        self.message.replace(message.into());
        if !self.closed.get()
            && let Some(host) = self.host()
        {
            host.update_desktop_status();
        }
    }

    fn refuse(&self, message: impl Into<String>) {
        self.notify(message);
        if !self.closed.get()
            && let Some(host) = self.host()
        {
            host.request_refused();
        }
    }

    fn resolved(&self) -> Result<Arc<Config>> {
        let config = self
            .config()
            .context("Desktop configuration is unavailable.")?;
        assignments(&config, self.focus.context.borrow().as_ref())
    }

    pub fn reload_config(&self) {
        self.dismissed();
        self.dismiss_ring();
        let read = || {
            let config = self.store.read()?;
            self.toggles.observe(&config.actions);
            self.config.replace(Some(Arc::new(config)));
            if !self.session.running() {
                self.effective.replace(Some(self.resolved()?));
            }
            anyhow::Ok(())
        };
        self.config_read(read());
    }

    pub fn reconcile_config(&self) {
        let read = || {
            let config = Arc::new(self.store.read()?);
            self.toggles.observe(&config.actions);
            let previous = self.config.replace(Some(config.clone()));
            if self.error().is_some_and(|error| error == self.message()) {
                self.message.replace(
                    if self.reacquire_blocked() {
                        "Another program took over the mouse buttons. Use Recover or enable mouse integration to continue."
                    } else {
                        "Your actions are loaded."
                    }
                    .to_owned(),
                );
            }
            self.error.take();
            if previous.as_ref() != Some(&config) {
                self.focus.revision.renew();
                if self.session.running() {
                    self.configure_context();
                } else {
                    self.effective.replace(Some(self.resolved()?));
                }
            }
            if previous.is_none() {
                self.config_became_readable();
            }
            if !(self.session.running() || self.starting()) {
                self.schedule_reconnect(true);
            }
            anyhow::Ok(())
        };
        self.config_read(read());
    }

    fn config_read(&self, result: Result<()>) {
        let error = result.err().map(|error| error.to_string());
        if let Some(error) = &error {
            self.message.replace(error.clone());
        }
        self.error.replace(error);
    }

    fn config_became_readable(&self) {
        if let Some(host) = self.host() {
            host.desktop_config_changed();
        }
    }

    pub fn configure(&self, cid: Option<u16>, page: EditorPage) {
        if self.action_busy() {
            self.refuse("Wait for the running routine or stop it before editing.");
            return;
        }
        self.abandon_input();
        if let Some(host) = self.host()
            && let Err(error) = host.open_editor(cid, page)
        {
            self.refuse(error.to_string());
        }
    }

    pub fn saved(&self) {
        self.reconcile_config();
        if let Some(host) = self.host() {
            host.desktop_config_changed();
        }
        self.notify(self.error().unwrap_or_else(|| {
            if self.session.running() {
                "Configuration saved."
            } else {
                "Configuration saved. Enable mouse integration to use the new assignments."
            }
            .to_owned()
        }));
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.mailbox.close();
        self.want(false);
        self.forget_waiters();
        self.abandon_input();
        self.stop_context();
        if let Some(ring) = self.ring.view.take() {
            ring.hide();
        }
        self.session.stop();
    }
}

fn assignments(config: &Config, window: Option<&FocusedWindow>) -> Result<Arc<Config>> {
    let app_id = window.map(|window| window.app_id.as_str());
    resolve_config(config, app_id, false).map(Arc::new)
}

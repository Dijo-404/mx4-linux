//! The controller: configuration, mouse integration, the ring and running actions.
//!
//! It knows the window only as a [`Host`] and the ring only as a [`RingView`], so that its tests
//! need no display. It lives on the main thread; see `background.rs` for what crosses threads.
//!
//! Rules: never hold a `RefCell` borrow across a call to the host, the ring, a callback or
//! another function of the controller. Documents are immutable `Arc<Config>` snapshots, replaced
//! as a whole, so a running action or an open ring keeps the one it started with.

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

pub use execute::Request;
pub use integration::{Reconnected, Waiter};

/// Everything that reaches the controller from other threads, in one order.
pub enum Message {
    Device(DeviceMessage),
    /// From the observer that runs with the integration.
    Focus {
        token: u64,
        event: ContextEvent,
    },
    /// The focus moved while a ring without integration is open.
    RingFocus {
        token: u64,
    },
    /// A local step of the running action switched a profile in `desktop.json`.
    ConfigSaved,
    /// A job of the window removed a local assignment, before it changes the mouse's own mapping.
    AssignmentCleared,
    /// A local step of the running action waits for a window or the bell. `abandoned` is set once
    /// the action has stopped waiting; then nothing may appear any more.
    ShowUtility {
        operation: LocalStep,
        abandoned: Flag,
        shown: mpsc::Sender<Result<()>>,
    },
}

/// The page that the editor shows first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorPage {
    Ring,
    Actions,
}

/// What the controller needs from the window.
pub trait Host {
    /// A device job is running.
    fn busy(&self) -> bool;
    /// The selected mouse, awake or not.
    fn current(&self) -> Option<Arc<Device>>;
    fn backend(&self) -> Backend;
    /// Run the reconnect as a device job of the window, which must not be busy.
    fn reconnect_job(
        &self,
        work: Box<dyn FnOnce() -> Result<Reconnected> + Send>,
        done: Box<dyn FnOnce(Result<Reconnected>)>,
    );
    /// Show this scan, and select a device by its connection ID.
    fn show_scan(&self, scan: Scan, selected: Option<&str>);
    /// Whether the window shows exactly these devices and diagnostics already.
    fn shows(&self, scan: &Scan) -> bool;
    /// The remembered settings of this connection are applied; the next poll must not repeat it.
    fn settings_replayed(&self, device: &Device);
    /// An explicit Enable ends the pause of replays that a computer switch started.
    fn allow_replay(&self);
    /// The mouse came back while listening: check for settings that it lost.
    fn replay_after_wake(&self);
    /// The message, the state or the running action changed.
    fn update_desktop_status(&self);
    /// `desktop.json` can be read again.
    fn config_loaded(&self);
    fn desktop_config_changed(&self);
    /// See [`Message::AssignmentCleared`]. The mouse's own mapping is changed next.
    fn local_assignment_cleared(&self);
    fn create_ring(&self, callbacks: RingCallbacks) -> Rc<dyn RingView>;
    fn show_utility(&self, operation: &LocalStep) -> Result<()>;
    fn open_editor(&self, cid: Option<u16>, page: EditorPage) -> Result<()>;
}

/// What the controller needs from the Actions Ring.
///
/// `dismiss` calls the `dismissed` callback before it returns, if the ring was visible.
pub trait RingView {
    fn show(&self, config: &Config, preview: bool) -> Result<()>;
    fn visible(&self) -> bool;
    fn preview(&self) -> bool;
    fn dismiss(&self);
    /// Close without a callback or an animation.
    fn hide(&self);
    fn yield_keyboard(&self);
    fn resume_keyboard(&self);
    /// Whether it is a layer surface, as always on niri. An ordinary window has taken the focus
    /// from the application and cannot give it back, so it closes after an adjustment.
    fn overlay_supported(&self) -> bool;
}

/// What a new controller works with.
pub struct Parts {
    pub demo: bool,
    pub store: DesktopConfigStore,
    /// `integration.json`.
    pub intent: PathBuf,
    pub process: Arc<DeviceProcess>,
    /// The sink of `process` pushes into it.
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
    /// Runs actions and Niri queries, one at a time.
    worker: Worker,
    toggles: Arc<ToggleState>,

    /// The document of `desktop.json`; `None` until it could be read once.
    config: RefCell<Option<Arc<Config>>>,
    /// The assignments for the focused application that the mouse has confirmed.
    effective: RefCell<Option<Arc<Config>>>,
    /// A configuration or listener error. It blocks actions until it is resolved.
    error: RefCell<Option<String>>,
    message: RefCell<String>,
    closed: Cell<bool>,

    integration: integration::Integration,
    focus: events::Focus,
    ring: ring::Ring,
    adjusting: adjust::Adjusting,
    running: execute::Running,
}

/// Lets `glib::clone!` capture `self` weakly in methods that take `&self`.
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
                "Enable mouse integration to use configured button assignments.".to_owned(),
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

    /// Handle messages until [`Self::close`]. The task holds no strong reference while it waits.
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

    /// For worker jobs that have to tell the main thread something before they end.
    pub fn mailbox(&self) -> Arc<Mailbox<Message>> {
        self.mailbox.clone()
    }

    fn host(&self) -> Option<Rc<dyn Host>> {
        self.host.upgrade()
    }

    pub fn config(&self) -> Option<Arc<Config>> {
        self.config.borrow().clone()
    }

    /// The assignments that apply now.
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

    /// Show a message in the status line of Home and the editor.
    pub fn notify(&self, message: impl Into<String>) {
        self.message.replace(message.into());
        if !self.closed.get()
            && let Some(host) = self.host()
        {
            host.update_desktop_status();
        }
    }

    /// The assignments of the present document for the focused application.
    fn resolved(&self) -> Result<Arc<Config>> {
        let config = self
            .config()
            .context("Desktop configuration is unavailable.")?;
        assignments(&config, self.focus.context.borrow().as_ref())
    }

    /// Read the document and drop everything that depends on the old one.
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

    /// Follow a changed file without disturbing an open ring or a running action.
    pub fn reconcile_config(&self) {
        let read = || {
            let config = Arc::new(self.store.read()?);
            self.toggles.observe(&config.actions);
            let previous = self.config.replace(Some(config.clone()));
            if self.error().is_some_and(|error| error == self.message()) {
                self.message.replace(
                    if self.reacquire_blocked() {
                        "Another application changed button reporting. Use Recover or enable integration explicitly to continue."
                    } else {
                        "Local action configuration loaded."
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
                // An automatic start may have stopped on the error that is fixed now.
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

    /// Unlock what the window built without a configuration.
    fn config_became_readable(&self) {
        if let Some(host) = self.host() {
            host.config_loaded();
            host.desktop_config_changed();
        }
    }

    /// Cancel an open ring and show the editor. The integration stays enabled: saved changes
    /// reach the mouse at the next moment without a held button.
    pub fn configure(&self, cid: Option<u16>, page: EditorPage) {
        if self.action_busy() {
            self.notify("Wait for or cancel the running routine before editing.");
            return;
        }
        self.abandon_input();
        if let Some(host) = self.host()
            && let Err(error) = host.open_editor(cid, page)
        {
            self.notify(error.to_string());
        }
    }

    /// The editor saved the document.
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

    /// Stop everything for good. Call it once, after [`Self::wait_stopped`] if possible.
    pub fn close(&self) {
        self.closed.set(true);
        self.mailbox.close();
        self.want(false);
        self.forget_waiters();
        self.abandon_input();
        self.stop_context();
        if let Some(ring) = self.ring.view.take() {
            ring.hide(); // Without the animation of a dismissal.
        }
        self.session.stop();
    }
}

/// The assignments of a document for the application of a window.
fn assignments(config: &Config, window: Option<&FocusedWindow>) -> Result<Arc<Config>> {
    let app_id = window.map(|window| window.app_id.as_str());
    resolve_config(config, app_id, false).map(Arc::new)
}

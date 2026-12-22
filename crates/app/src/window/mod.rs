//! The control window: the selected mouse, navigation and the life of the application.
//!
//! `Window` is a plain struct behind an `Rc`, owned by `application.rs`. It owns the widgets, the
//! shell, the controller and the editor; all of them, and every signal handler, refer to it weakly.

#![allow(dead_code, unused_variables, reason = "skeleton")]

mod device;
mod jobs;
mod profiles;
mod settings;
mod wake;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use adw::prelude::*;
use anyhow::Result;
use gtk::{gio, glib};
use mx4_core::config::LocalStep;
use mx4_core::profiles::ProfileStore;
use tempfile::TempDir;

use crate::backend::{Backend, Device, Scan};
use crate::background::{Epoch, Token, Worker};
use crate::controller::{Controller, EditorPage, Host, Parts, Reconnected, RingView};
use crate::device_process::DeviceProcess;
use crate::editor::{self, Editor};
use crate::preference::Preference;
use crate::ring::RingCallbacks;
use crate::route::{Route, Target};
use crate::setup::Setup;
use crate::shell::{Shell, ShellParts};
use crate::timer::Timer;
use crate::utility_windows::UtilityWindows;

pub use jobs::Job;

/// Gets whether the scan confirmed the mouse of the hardware job.
type Resume = Box<dyn FnOnce(bool)>;

pub struct Window {
    this: Weak<Self>,
    pub widget: adw::ApplicationWindow,
    pub demo: bool,
    pub controller: Rc<Controller>,
    pub shell: Rc<Shell>,
    pub profiles: ProfileStore,
    backend: Backend,
    process: Arc<DeviceProcess>,
    /// Runs everything about the mouse and local files, one job at a time.
    worker: Worker,
    directory: RefCell<Option<TempDir>>,

    // The mouse. A device is replaced as a whole or changed through `Arc::make_mut`.
    devices: RefCell<Vec<Arc<Device>>>,
    /// Index of the shown device. `None` while its values are unknown, as after a failed write.
    current: Cell<Option<usize>>,
    selected_id: RefCell<Option<String>>,
    /// The user chose it, so it stays selected when it goes offline.
    selected_explicitly: Cell<bool>,
    /// Awake connections of the last scan, as stable ID and device ID.
    observed_online: RefCell<HashSet<(String, String)>>,

    // Jobs, see `jobs.rs`.
    busy: Cell<bool>,
    /// A quiet background read is running.
    polling: Cell<bool>,
    /// The hardware job that waits for the listener to stop.
    pending_hardware: Cell<Option<u64>>,
    hardware_token: Token,
    /// Renewed by a cancel, another selection and the end: older device jobs are stale.
    operation: Epoch,
    /// Resumes the listener after the next scan, with whether that scan confirmed the mouse.
    hardware_resume: RefCell<Option<Resume>>,

    // Replays of remembered settings, see `wake.rs`.
    replay_suppressed: RefCell<Option<String>>,
    wake_replaying: Cell<bool>,
    resynced_at: Cell<Option<Instant>>,

    battery_timer: Timer,
    wake_timer: Timer,
    refresh_timer: Timer,
    monitor: RefCell<Option<gio::FileMonitor>>,

    // Navigation.
    route: Cell<Route>,
    history: RefCell<Vec<(Route, Option<Target>)>>,
    selected_target: Cell<Option<Target>>,
    configuration_return: Cell<Route>,

    // Widgets that this module fills.
    setting_widgets: RefCell<HashMap<settings::Key, Rc<settings::SettingWidget>>>,
    profile_name: RefCell<Option<gtk::Entry>>,
    refresh: gtk::Button,
    cancel_action: gtk::Button,
    integration_warning: adw::Banner,
    spinner: gtk::Spinner,
    status: gtk::Label,
    cancel_device: gtk::Button,
    toasts: adw::ToastOverlay,

    editor: RefCell<Option<Rc<Editor>>>,
    utilities: RefCell<Option<Rc<UtilityWindows>>>,

    closed: Cell<bool>,
    quitting: Cell<bool>,
    /// The editor's question about unsaved changes decides about a requested Quit.
    quit_asked: Cell<bool>,
}

/// Lets `glib::clone!` capture `self` weakly in methods that take `&self`.
impl glib::clone::Downgrade for Window {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Window {
    /// Build the window and read the mouse. It is not shown yet.
    pub fn new(application: &impl IsA<gtk::Application>, setup: Setup) -> Result<Rc<Self>> {
        let widget = adw::ApplicationWindow::builder()
            .application(application)
            .title("MX4 Linux")
            .default_width(1100)
            .default_height(800)
            .build();
        let (worker, action_worker) = (Worker::new()?, Worker::new()?);
        let window = Rc::new_cyclic(|this: &Weak<Self>| {
            // The window does not exist yet: neither constructor may call it.
            let controller = Controller::new(
                this.clone(),
                Parts {
                    demo: setup.demo,
                    store: setup.desktop,
                    intent: setup.intent,
                    process: setup.process.clone(),
                    mailbox: setup.mailbox,
                    executor: setup.executor,
                    worker: action_worker,
                },
            );
            let shell = Shell::new(ShellParts {
                window: this.clone(),
                widget: widget.clone(),
                controller: controller.clone(),
                demo: setup.demo,
                profiles: setup.profiles.path.clone(),
                remembered: setup.backend.remembered.path.clone(),
            });
            Self {
                this: this.clone(),
                widget,
                demo: setup.demo,
                controller,
                shell,
                profiles: setup.profiles,
                backend: setup.backend,
                process: setup.process,
                worker,
                directory: RefCell::new(setup.directory),
                devices: RefCell::default(),
                current: Cell::default(),
                selected_id: RefCell::default(),
                selected_explicitly: Cell::default(),
                observed_online: RefCell::default(),
                busy: Cell::default(),
                polling: Cell::default(),
                pending_hardware: Cell::default(),
                hardware_token: Token::default(),
                operation: Epoch::default(),
                hardware_resume: RefCell::default(),
                replay_suppressed: RefCell::default(),
                wake_replaying: Cell::default(),
                resynced_at: Cell::default(),
                battery_timer: Timer::default(),
                wake_timer: Timer::default(),
                refresh_timer: Timer::default(),
                monitor: RefCell::default(),
                route: Cell::new(Route::Home),
                history: RefCell::default(),
                selected_target: Cell::default(),
                configuration_return: Cell::new(Route::Application),
                setting_widgets: RefCell::default(),
                profile_name: RefCell::default(),
                refresh: gtk::Button::builder()
                    .icon_name("view-refresh-symbolic")
                    .tooltip_text("Read device settings")
                    .build(),
                cancel_action: gtk::Button::builder()
                    .label("Stop routine")
                    .valign(gtk::Align::Center)
                    .build(),
                integration_warning: adw::Banner::builder()
                    .button_label("Review integration")
                    .build(),
                spinner: gtk::Spinner::builder()
                    .visible(false)
                    .valign(gtk::Align::Center)
                    .build(),
                status: gtk::Label::builder()
                    .label("Reading connected devices…")
                    .xalign(0.0)
                    .wrap(true)
                    .selectable(true)
                    .hexpand(true)
                    // Selectable for copying errors, but never a focus stop.
                    .focusable(false)
                    .css_classes(["dim-label"])
                    .build(),
                cancel_device: gtk::Button::builder()
                    .label("Cancel operation")
                    .visible(false)
                    .valign(gtk::Align::Center)
                    .build(),
                toasts: adw::ToastOverlay::new(),
                editor: RefCell::default(),
                utilities: RefCell::default(),
                closed: Cell::default(),
                quitting: Cell::default(),
                quit_asked: Cell::default(),
            }
        });
        window.build();
        window.start();
        Ok(window)
    }

    /// Put the parts together and connect the signals. Handlers capture the window weakly.
    fn build(&self) {
        self.refresh.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.reload()
        ));
        self.shell.header.pack_end(&self.refresh);
        self.add_desktop_controls();
        self.integration_warning
            .connect_button_clicked(glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.navigate(Route::Home)
            ));
        self.shell.toolbar.add_top_bar(&self.integration_warning);
        let status_bar = gtk::Box::builder()
            .spacing(12)
            .margin_start(18)
            .margin_end(18)
            .margin_top(8)
            .margin_bottom(8)
            .css_classes(["mx4-status"])
            .build();
        status_bar.append(&self.spinner);
        status_bar.append(&self.status);
        self.cancel_device.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.cancel_hardware()
        ));
        status_bar.append(&self.cancel_device);
        self.shell.toolbar.add_bottom_bar(&status_bar);
        self.toasts.set_child(Some(&self.shell.toolbar));
        self.widget.set_content(Some(&self.toasts));
        self.widget.connect_close_request(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| window.close_requested()
        ));
        // SKELETON: the agent adds the Escape key controller and `notify::is-active`.
    }

    /// The first read, the timers and the device monitor.
    fn start(&self) {
        // SKELETON: the agent adds the /dev monitor and the 30 second battery timer.
        self.reload();
        if !self.demo {
            self.controller.restore_intent();
        }
    }

    pub fn backend(&self) -> Backend {
        self.backend.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.get()
    }

    /// The shown device. It is a snapshot: a later change replaces the one in the window.
    pub fn current(&self) -> Option<Arc<Device>> {
        self.devices.borrow().get(self.current.get()?).cloned()
    }

    /// The shown device, if it is awake.
    pub fn awake(&self) -> Option<Arc<Device>> {
        self.current().filter(|device| device.unit.online)
    }

    pub fn devices(&self) -> Vec<Arc<Device>> {
        self.devices.borrow().clone()
    }

    pub fn selected_id(&self) -> Option<String> {
        self.selected_id.borrow().clone()
    }

    pub fn route(&self) -> Route {
        self.route.get()
    }

    pub fn selected_target(&self) -> Option<Target> {
        self.selected_target.get()
    }

    /// Show a page, remembering the present one for Back.
    pub fn navigate(&self, route: Route) {
        crate::not_ported("Window::navigate");
        self.route.set(route);
        self.selected_target.set(None);
        self.shell.update_route();
    }

    /// Open the inspector of a control, if the mouse is awake and has it.
    pub fn select_target(&self, target: Target) {
        crate::not_ported("Window::select_target");
        self.selected_target.set(Some(target));
        self.shell.update_route();
    }

    pub fn close_inspector(&self) {
        crate::not_ported("Window::close_inspector");
    }

    pub fn go_back(&self) {
        crate::not_ported("Window::go_back");
    }

    /// The readme of the project, in the browser.
    pub fn open_support(&self) {
        crate::not_ported("Window::open_support");
    }

    pub fn set_status(&self, text: &str) {
        self.status.set_text(text);
    }

    /// The rows about the ring, the editor and the running routine on the actions page.
    fn add_desktop_controls(&self) {
        crate::not_ported("Window::add_desktop_controls");
    }

    /// Save one preference. During a device job it is saved right after it, because the
    /// application settings stay usable then.
    pub fn save_local_preference(&self, preference: Preference) {
        crate::not_ported("Window::save_local_preference");
    }

    /// Show the document as it is on disk after a local save, whether it succeeded or not.
    fn local_config_finished(&self, message: &str) {
        todo!("agent window: local_config_finished")
    }

    /// Closing keeps an enabled integration running in the hidden window; otherwise it quits.
    fn close_requested(&self) -> glib::Propagation {
        // SKELETON: always quits.
        if self.closed.get() {
            return glib::Propagation::Proceed;
        }
        self.request_quit(false);
        glib::Propagation::Stop
    }

    /// Quit after the original buttons are confirmed. Without `force`, unsaved changes in the
    /// editor are asked about first.
    pub fn request_quit(&self, force: bool) {
        // SKELETON: the editor is not asked.
        if self.closed.get() || self.quitting.replace(true) {
            return;
        }
        self.widget.set_sensitive(false);
        self.hardware_resume.take();
        self.operation.renew();
        self.controller.wait_stopped(
            false,
            Box::new(glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.finish_quit()
            )),
        );
    }

    fn finish_quit(&self) {
        let application = self.widget.application();
        self.shutdown();
        self.widget.destroy();
        if let Some(application) = application {
            application.quit();
        }
    }

    /// Release everything once, also when the application ends without a Quit.
    pub fn shutdown(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.hardware_resume.take();
        self.operation.renew();
        self.battery_timer.cancel();
        self.wake_timer.cancel();
        self.refresh_timer.cancel();
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        self.editor.take();
        if let Some(utilities) = self.utilities.take() {
            utilities.close();
        }
        self.shell.close();
        self.controller.close();
        self.process.shutdown();
        self.directory.take();
    }
}

impl Host for Window {
    fn busy(&self) -> bool {
        self.busy.get()
    }

    fn current(&self) -> Option<Arc<Device>> {
        self.current()
    }

    fn backend(&self) -> Backend {
        self.backend()
    }

    fn reconnect_job(
        &self,
        work: Box<dyn FnOnce() -> Result<Reconnected> + Send>,
        done: Box<dyn FnOnce(Result<Reconnected>)>,
    ) {
        let job = Job::device("Looking for this mouse and recovering previous button reporting…");
        self.job(job, work, move |_, result| done(result));
    }

    fn show_scan(&self, scan: Scan, selected: Option<&str>) {
        todo!("agent window: selected_id, devices, render")
    }

    fn shows(&self, scan: &Scan) -> bool {
        todo!("agent window: compare with the last scan")
    }

    fn settings_replayed(&self, device: &Device) {
        todo!("agent window: _observed_online.add")
    }

    fn allow_replay(&self) {
        self.replay_suppressed.take();
    }

    fn replay_after_wake(&self) {
        self.check_after_wake();
    }

    /// Follow the controller's state in the banner, Home, the editor and the Stop button.
    fn update_desktop_status(&self) {
        // SKELETON: the agent ports update_desktop_status.
        self.shell.update_home();
        self.cancel_action
            .set_sensitive(self.controller.action_busy());
    }

    fn config_loaded(&self) {
        self.shell.config_loaded();
    }

    fn desktop_config_changed(&self) {
        self.shell.update_context();
        if self.awake().is_some() {
            self.render_workspace();
        }
    }

    fn local_assignment_cleared(&self) {
        self.local_config_finished("Local assignment cleared before applying the mouse function.");
    }

    fn create_ring(&self, callbacks: RingCallbacks) -> Rc<dyn RingView> {
        todo!("agent controller: ActionsRing::new(self.widget.application(), callbacks)")
    }

    fn show_utility(&self, operation: &LocalStep) -> Result<()> {
        todo!("agent runtime: UtilityWindows::new(&self.widget) once, then show")
    }

    fn open_editor(&self, cid: Option<u16>, page: EditorPage) -> Result<()> {
        let context_app = self.shell.context_app();
        // The ring can ask for the editor while it is open; its drafts must stay.
        let open = self.editor.borrow().clone();
        if let Some(editor) = open.filter(|editor| editor.visible()) {
            editor.show(page, cid, context_app.as_deref());
            return Ok(());
        }
        let editor = Editor::new(editor::Options {
            parent: self.widget.clone().upcast(),
            store: self.controller.store.clone(),
            controller: Rc::downgrade(&self.controller),
            can_enable: Box::new(glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                false,
                move || {
                    !window.demo
                        && !window.busy.get()
                        && window.pending_hardware.get().is_none()
                        && window.awake().is_some()
                }
            )),
            applications: crate::applications::installed,
        })?;
        editor.widget.connect_visible_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |widget| {
                if !widget.get_visible() {
                    window.editor.take();
                }
            }
        ));
        self.editor.replace(Some(editor.clone()));
        editor.show(page, cid, context_app.as_deref());
        Ok(())
    }
}

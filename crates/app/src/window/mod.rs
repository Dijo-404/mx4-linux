//! The control window: the selected mouse, navigation and the life of the application.
//!
//! `Window` is a plain struct behind an `Rc`, owned by `application.rs`. It owns the widgets, the
//! shell, the controller and the editor; all of them, and every signal handler, refer to it weakly.

mod device;
mod jobs;
mod profiles;
mod settings;
#[cfg(test)]
mod tests;
mod wake;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::Result;
use gtk::{gdk, gio, glib};
use mx4_core::config::{Config, LocalStep};
use mx4_core::profiles::ProfileStore;
use tempfile::TempDir;

use crate::backend::{Backend, Device, Diagnostic, Scan};
use crate::background::{Epoch, Token, Worker};
use crate::controller::{Controller, EditorPage, Host, Parts, Reconnected, RingView};
use crate::device_process::DeviceProcess;
use crate::editor::{self, Editor};
use crate::preference::Preference;
use crate::ring::{ActionsRing, RingCallbacks};
use crate::route::{Route, Target};
use crate::setup::Setup;
use crate::shell::{Shell, ShellParts};
use crate::timer::{self, Timer};
use crate::utility_windows::UtilityWindows;

use device::text_row;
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
    /// Those of the last scan.
    diagnostics: RefCell<Vec<Diagnostic>>,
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

    // Widgets that this module fills.
    setting_widgets: RefCell<HashMap<settings::Key, Rc<settings::SettingWidget>>>,
    profile_name: RefCell<Option<gtk::Entry>>,
    refresh: gtk::Button,
    cancel_action: gtk::Button,
    integration_warning: adw::Banner,
    spinner: gtk::Spinner,
    pub(crate) status: gtk::Label,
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
                diagnostics: RefCell::default(),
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
                    // Messages contain paths and parts of broken files.
                    .use_markup(false)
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
        // Native dropdowns and text editors get the first chance to use Escape.
        let keys = gtk::EventControllerKey::builder()
            .propagation_phase(gtk::PropagationPhase::Bubble)
            .build();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| window.key_pressed(key, state)
        ));
        self.widget.add_controller(keys);
    }

    /// The first read, the timers and the device monitor.
    fn start(&self) {
        self.reload();
        if !self.demo {
            self.controller.restore_intent();
            self.monitor_devices();
        }
        self.battery_timer.repeat(
            Duration::from_secs(30),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                ControlFlow::Break(()),
                move || {
                    window.refresh_battery();
                    ControlFlow::Continue(())
                }
            ),
        );
        self.widget.connect_is_active_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |widget| {
                if widget.is_active() {
                    window.resync_settings();
                }
            }
        ));
    }

    fn monitor_devices(&self) {
        let directory = gio::File::for_path("/dev");
        let flags = gio::FileMonitorFlags::NONE;
        // Without it, Refresh and the reconnect still find the mouse.
        if let Ok(monitor) = directory.monitor_directory(flags, gio::Cancellable::NONE) {
            monitor.connect_changed(glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_, file, _, event| {
                    let name = file.basename().unwrap_or_default();
                    window.node_changed(&name.to_string_lossy(), event);
                }
            ));
            self.monitor.replace(Some(monitor));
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
        let present = self.route.replace(route);
        let target = self.selected_target.take();
        if route == Route::Home {
            self.history.take();
        } else if route != present {
            self.history.borrow_mut().push((present, target));
        }
        self.shell.update_route();
        match route {
            Route::Ring => self.controller.configure(None, EditorPage::Ring),
            Route::SmartActions => self.controller.configure(None, EditorPage::Actions),
            _ => {}
        }
    }

    /// Open the inspector of a control, if the mouse is awake and has it.
    pub fn select_target(&self, target: Target) {
        if self.available(target) {
            self.selected_target.set(Some(target));
            self.shell.update_route();
            self.shell.focus_inspector();
        }
    }

    fn available(&self, target: Target) -> bool {
        self.awake().is_some() && self.shell.has_target(target)
    }

    pub fn close_inspector(&self) {
        self.selected_target.set(None);
        // The inspector of the settings page is the page.
        if self.route.get() == Route::Settings {
            self.go_back();
        } else {
            self.shell.update_route();
        }
    }

    pub fn go_back(&self) {
        if self.selected_target.get().is_some() {
            self.close_inspector();
            return;
        }
        // Only Home has no history.
        let previous = self.history.borrow_mut().pop();
        let Some((route, target)) = previous else {
            return;
        };
        self.route.set(route);
        self.selected_target
            .set(target.filter(|target| self.available(*target)));
        self.shell.update_route();
    }

    /// Escape goes back, unless something that it closes is open above the page.
    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let modified = state.intersects(gtk::accelerator_get_default_mod_mask());
        if key != gdk::Key::Escape || modified {
            return glib::Propagation::Proceed;
        }
        // A dialog owns its own dismissal and any question about unsaved changes.
        let own: &gtk::Window = self.widget.upcast_ref();
        let dialog = self.widget.visible_dialog().is_some()
            || gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
                .any(|window| {
                    window.is_visible()
                        && window.is_modal()
                        && window.transient_for().as_ref() == Some(own)
                });
        let focus = gtk::prelude::GtkWindowExt::focus(&self.widget);
        let popover = focus.is_some_and(|focus| {
            let popover = focus.ancestor(gtk::Popover::static_type());
            popover.is_some_and(|popover| popover.is_mapped())
        });
        let home = self.route.get() == Route::Home && self.selected_target.get().is_none();
        if dialog || popover || home {
            return glib::Propagation::Proceed;
        }
        self.go_back();
        glib::Propagation::Stop
    }

    /// The readme of the project, in the browser.
    pub fn open_support(&self) {
        gtk::UriLauncher::new("https://github.com/Dijo-404/mx4-linux#readme").launch(
            Some(&self.widget),
            gio::Cancellable::NONE,
            |_| {},
        );
    }

    pub fn set_status(&self, text: &str) {
        self.status.set_text(text);
    }

    /// A short confirmation above the page.
    pub(super) fn toast(&self, text: &str) {
        let toast = adw::Toast::builder()
            .use_markup(false)
            .title(text)
            .timeout(2)
            .build();
        self.toasts.add_toast(toast);
    }

    /// The rows about the ring, the editor and the running routine on the actions page.
    fn add_desktop_controls(&self) {
        let group = adw::PreferencesGroup::builder()
            .title("Actions Ring and Smart Actions")
            .description("Start with a preview. Enable mouse integration on Home when you're ready to use the haptic panel.")
            .build();
        self.shell.actions_box.append(&group);

        let row = text_row(
            "Actions Ring",
            "Press the haptic panel once, then click an action. Escape closes the ring.",
        );
        let preview = gtk::Button::builder()
            .label("Try the ring")
            .tooltip_text("Explore the ring without running actions")
            .valign(gtk::Align::Center)
            .build();
        preview.connect_clicked(glib::clone!(
            #[weak(rename_to = controller)]
            self.controller,
            move |_| controller.open_ring(true, false)
        ));
        row.add_suffix(&preview);
        group.add(&row);

        let row = text_row(
            "Customize actions",
            "Assign ring positions and mouse buttons; create routines with shortcuts, applications, text and delays.",
        );
        row.set_subtitle_lines(3);
        let edit = gtk::Button::builder()
            .label("Edit actions")
            .valign(gtk::Align::Center)
            .build();
        // Not `css_classes`, which would replace `text-button` of GTK.
        edit.add_css_class("suggested-action");
        edit.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| {
                let actions = window.route.get() == Route::SmartActions;
                let page = if actions {
                    EditorPage::Actions
                } else {
                    EditorPage::Ring
                };
                window.controller.configure(None, page);
            }
        ));
        row.add_suffix(&edit);
        group.add(&row);

        let row = text_row(
            "Running routine",
            "Cancel stops subsequent steps and releases any held shortcut keys.",
        );
        self.cancel_action.connect_clicked(glib::clone!(
            #[weak(rename_to = controller)]
            self.controller,
            move |_| controller.stop_action()
        ));
        row.add_suffix(&self.cancel_action);
        group.add(&row);

        if mx4_core::input::find_wtype().is_none() && !virtual_keyboard_allowed() {
            group.add(&text_row(
                "Set up keyboard input",
                "Install wtype for text and in-app shortcuts. Super, media, volume and brightness keys also need virtual keyboard access; see the installation guide.",
            ));
        }
        self.update_desktop_status();
    }

    /// Follow the controller's state in the banner, Home, the editor and the Stop button.
    fn update_desktop_status(&self) {
        self.shell.update_home();
        let (controller, session) = (&self.controller, &self.controller.session);
        let unconfirmed = session.used()
            && !session.running()
            && controller.restoration_confirmed() != Some(true);
        let blocked = controller.error().is_some() || controller.reacquire_blocked() || unconfirmed;
        self.integration_warning
            .set_title(&format!("[!]  {}", controller.message()));
        self.integration_warning.set_revealed(blocked);
        self.cancel_action.set_sensitive(controller.action_busy());
        if let Some(editor) = self.visible_editor() {
            editor.update_integration_status();
        }
    }

    fn visible_editor(&self) -> Option<Rc<Editor>> {
        let editor = self.editor.borrow().clone();
        editor.filter(|editor| editor.visible())
    }

    /// Save one preference. During a device job it is saved right after it, because the
    /// application settings stay usable then.
    pub fn save_local_preference(&self, preference: Preference) {
        if self.controller.config().is_none() {
            self.report_missing_config();
            return;
        }
        if self.closed.get() || self.quitting.get() {
            self.shell.sync_local_preferences();
            return;
        }
        let store = self.controller.store.clone();
        let work = move || {
            store.update(|document| {
                preference.apply(document);
                Ok(())
            })
        };
        let done = |window: &Self, result: Result<Config>| match result {
            Ok(_) => window.local_config_finished("Local preference saved."),
            Err(error) => window.local_config_finished(&error.to_string()),
        };
        if self.occupied() {
            self.background(work, done);
        } else {
            self.job(Job::files("Saving local preference…"), work, done);
        }
    }

    fn report_missing_config(&self) {
        let error = self.controller.error();
        self.set_status(
            error
                .as_deref()
                .unwrap_or("Local action configuration is unavailable."),
        );
    }

    /// Show the document as it is on disk after a local save, whether it succeeded or not: the
    /// file may be replaced already when the save reports an error.
    fn local_config_finished(&self, message: &str) {
        self.controller.reconcile_config();
        self.show_config();
        self.shell.update_context();
        self.shell.update_readback();
        self.update_desktop_status();
        let error = self.controller.error();
        self.set_status(error.as_deref().unwrap_or(message));
    }

    /// Unlock and fill the preferences, which may be from when the document was unreadable.
    fn show_config(&self) {
        if self.controller.config().is_some() {
            self.shell.config_loaded();
        }
    }

    /// Closing keeps an enabled integration running in the hidden window; otherwise it quits.
    fn close_requested(&self) -> glib::Propagation {
        if self.closed.get() {
            return glib::Propagation::Proceed;
        }
        if self.quitting.get() {
            return glib::Propagation::Stop;
        }
        let config = self.controller.config();
        let background = config.and_then(|config| config.background).unwrap_or(true);
        if background && self.controller.integration_active() {
            // The hidden window stays registered, and with it the process, the listener and every
            // draft in its controls.
            self.widget.set_visible(false);
        } else {
            self.request_quit(false);
        }
        glib::Propagation::Stop
    }

    /// Quit after the original buttons are confirmed. Without `force`, unsaved changes in the
    /// editor are asked about first.
    pub fn request_quit(&self, force: bool) {
        if self.closed.get() || self.quitting.get() {
            return;
        }
        if !force
            && let Some(editor) = self.visible_editor()
            && !self.close_editor(&editor)
        {
            return;
        }
        self.quitting.set(true);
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

    /// Returns whether the editor has closed. Otherwise it asks, and the answer may repeat the
    /// Quit; a cancelled Quit does not stay armed for a later close.
    fn close_editor(&self, editor: &Editor) -> bool {
        if editor.saving() {
            // It refuses to close until the save has finished.
            timer::after(
                Duration::from_millis(100),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move || window.request_quit(false)
                ),
            );
            return false;
        }
        if editor.close_question().is_none() {
            editor.close(); // With an open question this would answer it.
        }
        if !editor.visible() {
            return true;
        }
        if let Some(question) = editor.close_question()
            && !self.quit_asked.replace(true)
        {
            // The editor's own handler was connected first, so it has closed by then.
            question.connect_response(
                None,
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move |_, response| {
                        window.quit_asked.set(false);
                        if response == "confirm" {
                            window.request_quit(false);
                        }
                    }
                ),
            );
        }
        editor.widget.present();
        false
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
        self.worker.close();
        self.battery_timer.cancel();
        self.wake_timer.cancel();
        self.refresh_timer.cancel();
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        if let Some(editor) = self.editor.take() {
            editor.widget.destroy();
        }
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
        if let Some(id) = selected {
            self.selected_id.replace(Some(id.to_owned()));
        }
        self.show(scan);
    }

    fn shows(&self, scan: &Scan) -> bool {
        // Every scan has a new battery reading. It must not count, or the retries for a mouse that
        // is away would rebuild the page of another one, with its drafts.
        let same = |(shown, new): (&Arc<Device>, &Device)| {
            let shown = Device {
                battery: new.battery.clone(),
                ..(**shown).clone()
            };
            shown == *new
        };
        let devices = self.devices();
        devices.len() == scan.devices.len()
            && devices.iter().zip(&scan.devices).all(same)
            && *self.diagnostics.borrow() == scan.diagnostics
    }

    fn settings_replayed(&self, device: &Device) {
        let connection = device::connection(device);
        self.observed_online.borrow_mut().extend(connection);
    }

    fn allow_replay(&self) {
        self.replay_suppressed.take();
    }

    fn replay_after_wake(&self) {
        self.check_after_wake();
    }

    fn update_desktop_status(&self) {
        self.update_desktop_status();
    }

    fn config_loaded(&self) {
        self.show_config();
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
        ActionsRing::new(self.widget.application().as_ref(), callbacks)
    }

    fn show_utility(&self, operation: &LocalStep) -> Result<()> {
        let utilities = self
            .utilities
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(UtilityWindows::new(self.widget.upcast_ref())))
            .clone();
        utilities.show(operation)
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
        // `close` destroys the widget without notifying `visible`.
        editor.widget.connect_unmap(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| {
                window.editor.take();
            }
        ));
        self.editor.replace(Some(editor.clone()));
        editor.show(page, cid, context_app.as_deref());
        Ok(())
    }
}

/// Whether the device for shortcuts outside applications may be opened. It is not opened here.
fn virtual_keyboard_allowed() -> bool {
    const READ: &str = "access::can-read";
    const WRITE: &str = "access::can-write";
    gio::File::for_path("/dev/uinput")
        .query_info(
            &format!("{READ},{WRITE}"),
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .is_ok_and(|info| info.boolean(READ) && info.boolean(WRITE))
}

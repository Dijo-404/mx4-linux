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
use std::os::fd::AsRawFd;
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
use crate::setup_cli::setup_command;
use crate::shell::{Shell, ShellParts};
use crate::timer::{self, Timer};
use crate::utility_windows::UtilityWindows;
use crate::widgets::{button, copy_button};

use device::text_row;
pub use jobs::Job;

type Resume = Box<dyn FnOnce(bool)>;

const TRIM_DELAY: Duration = Duration::from_secs(3);

pub struct Window {
    this: Weak<Self>,
    pub widget: adw::ApplicationWindow,
    pub demo: bool,
    pub controller: Rc<Controller>,
    pub shell: Rc<Shell>,
    pub profiles: ProfileStore,
    backend: Backend,
    process: Arc<DeviceProcess>,
    worker: Worker,
    directory: RefCell<Option<TempDir>>,

    devices: RefCell<Vec<Arc<Device>>>,
    diagnostics: RefCell<Vec<Diagnostic>>,
    current: Cell<Option<usize>>,
    selected_id: RefCell<Option<String>>,
    selected_explicitly: Cell<bool>,
    observed_online: RefCell<HashSet<(String, String)>>,

    busy: Cell<bool>,
    polling: Cell<bool>,
    pending_hardware: Cell<Option<u64>>,
    hardware_token: Token,
    operation: Epoch,
    hardware_resume: RefCell<Option<Resume>>,

    replay_suppressed: RefCell<Option<String>>,
    wake_replaying: Cell<bool>,
    resynced_at: Cell<Option<Instant>>,

    battery_timer: Timer,
    wake_timer: Timer,
    refresh_timer: Timer,
    trim_timer: Timer,
    refresh_due: Cell<bool>,
    monitor: RefCell<Option<glib::SourceId>>,

    route: Cell<Route>,
    history: RefCell<Vec<(Route, Option<Target>)>>,
    selected_target: Cell<Option<Target>>,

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
    quit_asked: Cell<bool>,
}

impl glib::clone::Downgrade for Window {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Window {
    pub fn new(application: &impl IsA<gtk::Application>, setup: Setup) -> Result<Rc<Self>> {
        let widget = adw::ApplicationWindow::builder()
            .application(application)
            .title("MX4 Linux")
            .default_width(1100)
            .default_height(800)
            .width_request(400)
            .height_request(440)
            .build();
        let (worker, action_worker) = (Worker::new()?, Worker::new()?);
        let window = Rc::new_cyclic(|this: &Weak<Self>| {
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
                trim_timer: Timer::default(),
                refresh_due: Cell::default(),
                monitor: RefCell::default(),
                route: Cell::new(Route::Home),
                history: RefCell::default(),
                selected_target: Cell::default(),
                setting_widgets: RefCell::default(),
                profile_name: RefCell::default(),
                refresh: gtk::Button::builder()
                    .icon_name("view-refresh-symbolic")
                    .tooltip_text("Read the mouse settings again")
                    .build(),
                cancel_action: gtk::Button::builder()
                    .label("Stop routine")
                    .valign(gtk::Align::Center)
                    .build(),
                integration_warning: adw::Banner::builder()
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
            .css_classes(["mx4-status"])
            .build();
        self.status
            .bind_property("label", &status_bar, "visible")
            .transform_to(|_, text: &str| Some(!text.is_empty()))
            .sync_create()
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

    fn start(&self) {
        self.reload();
        if !self.demo {
            self.controller.restore_intent();
            self.monitor_devices();
        }
        self.widget.connect_visible_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |widget| {
                if widget.is_visible() {
                    window.trim_timer.cancel();
                    window.resync_settings();
                    window.refresh_battery();
                }
                window.refresh_if_due();
                window.watch_battery();
            }
        ));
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
        let Ok(mut events) = device::watch_nodes(c"/dev") else {
            return;
        };
        let source = glib_unix::unix_fd_add_local(
            events.as_raw_fd(),
            glib::IOCondition::IN,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move |_, _| {
                    window.nodes_changed(&mut events);
                    glib::ControlFlow::Continue
                }
            ),
        );
        self.monitor.replace(Some(source));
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

    pub fn current(&self) -> Option<Arc<Device>> {
        self.devices.borrow().get(self.current.get()?).cloned()
    }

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

    pub fn panel_open(&self) -> bool {
        self.selected_target.get().is_some() || self.route.get() == Route::Settings
    }

    pub fn navigate(&self, route: Route) {
        let present = self.route.replace(route);
        let target = self.selected_target.take();
        if route == Route::Home {
            self.history.take();
        } else if route != present {
            self.history.borrow_mut().push((present, target));
        }
        self.show_route();
    }

    fn show_route(&self) {
        self.drop_repeated_message();
        self.shell.update_route();
    }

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
        let previous = self.history.borrow_mut().pop();
        let Some((route, target)) = previous else {
            return;
        };
        self.route.set(route);
        self.selected_target
            .set(target.filter(|target| self.available(*target)));
        self.show_route();
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let modifiers = state & gtk::accelerator_get_default_mod_mask();
        let escape = key == gdk::Key::Escape && modifiers.is_empty();
        let page = device_page(key)
            .filter(|_| modifiers == gdk::ModifierType::ALT_MASK && self.awake().is_some());
        if !escape && page.is_none() {
            return glib::Propagation::Proceed;
        }
        let focus = GtkWindowExt::focus(&self.widget);
        let popover = focus.is_some_and(|focus| {
            let popover = focus.ancestor(gtk::Popover::static_type());
            popover.is_some_and(|popover| popover.is_mapped())
        });
        if self.question_open() || popover {
            return glib::Propagation::Proceed;
        }
        if let Some(page) = page {
            self.navigate(page);
        } else if self.route.get() == Route::Home && self.selected_target.get().is_none() {
            return glib::Propagation::Proceed;
        } else {
            self.go_back();
        }
        glib::Propagation::Stop
    }

    pub fn question_open(&self) -> bool {
        let own: &gtk::Window = self.widget.upcast_ref();
        self.widget.visible_dialog().is_some()
            || gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
                .any(|window| {
                    window.is_visible()
                        && window.is_modal()
                        && window.transient_for().as_ref() == Some(own)
                })
    }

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

    fn message_shown(&self) -> bool {
        self.route.get() == Route::Home || self.integration_warning.is_revealed()
    }

    fn drop_repeated_message(&self) {
        if self.message_shown() && self.status.text() == self.controller.message() {
            self.set_status("");
        }
    }

    fn add_desktop_controls(&self) {
        let group = adw::PreferencesGroup::new();
        self.shell.actions_box.append(&group);
        for (title, subtitle, text, page) in [
            (
                "Actions Ring",
                "Choose what each ring position and mouse button does.",
                "Edit ring",
                EditorPage::Ring,
            ),
            (
                "Smart Actions",
                "Build routines from shortcuts, applications, text and waits.",
                "Edit routines",
                EditorPage::Actions,
            ),
        ] {
            let edit = glib::clone!(
                #[weak(rename_to = controller)]
                self.controller,
                move || controller.configure(None, page)
            );
            let edit = button(text, None, edit);
            if page == EditorPage::Ring {
                edit.add_css_class("suggested-action");
            }
            let row = text_row(title, subtitle);
            row.add_suffix(&edit);
            group.add(&row);
        }

        let row = text_row(
            "Preview",
            "Opens the ring without running anything. Press Escape to close it.",
        );
        let preview = glib::clone!(
            #[weak(rename_to = controller)]
            self.controller,
            move || controller.open_ring(true, false)
        );
        row.add_suffix(&button("Try the ring", None, preview));
        group.add(&row);

        let [typing, system_keys] = [
            (
                "Allow typing",
                "Actions cannot type text or press keys yet. Install the wtype package, or build it in a terminal:",
                "wtype",
            ),
            (
                "Allow system keys",
                "Only needed for Super, Print, media, volume and brightness keys and Alt+Tab. Run this in a terminal:",
                "keyboard-access",
            ),
        ]
        .map(|(title, reason, task)| {
            let command = setup_command(task);
            let row = text_row(title, &format!("{reason}\n{command}"));
            row.set_subtitle_selectable(true);
            row.add_suffix(&copy_button("command", &command));
            group.add(&row);
            row
        });
        let show_missing = glib::clone!(
            #[weak]
            typing,
            #[weak]
            system_keys,
            move || {
                let allowed = virtual_keyboard_allowed();
                typing.set_visible(!allowed && mx4_core::input::find_wtype().is_none());
                system_keys.set_visible(!allowed);
            }
        );
        show_missing();
        self.widget
            .connect_is_active_notify(move |_| show_missing());

        let row = text_row(
            "Routine is running",
            "Stopping skips the steps that are left and releases all keys.",
        );
        self.cancel_action.connect_clicked(glib::clone!(
            #[weak(rename_to = controller)]
            self.controller,
            move |_| controller.stop_action()
        ));
        self.cancel_action
            .bind_property("sensitive", &row, "visible")
            .sync_create()
            .build();
        row.add_suffix(&self.cancel_action);
        group.add(&row);
        self.update_desktop_status();
    }

    fn update_desktop_status(&self) {
        self.shell.update_home();
        self.shell.update_integration();
        self.watch_battery();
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
            Ok(_) => window.local_config_finished("Setting saved."),
            Err(error) => window.local_config_finished(&error.to_string()),
        };
        self.save("Saving…", work, done);
    }

    fn report_missing_config(&self) {
        let error = self.controller.error();
        self.set_status(
            error
                .as_deref()
                .unwrap_or("MX4 Linux could not read its configuration file."),
        );
    }

    fn local_config_finished(&self, message: &str) {
        self.controller.reconcile_config();
        self.show_config();
        self.shell.update_context();
        self.shell.update_readback();
        self.update_desktop_status();
        let error = self.controller.error();
        self.set_status(error.as_deref().unwrap_or(message));
    }

    fn show_config(&self) {
        if self.controller.config().is_some() {
            self.shell.config_loaded();
        }
    }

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
            self.hide();
        } else {
            self.request_quit(false);
        }
        glib::Propagation::Stop
    }

    fn hide(&self) {
        self.widget.set_visible(false);
        WidgetExt::unrealize(&self.widget);
        let display = WidgetExt::display(&self.widget);
        let mut passes = 0..2;
        self.trim_timer.repeat(TRIM_DELAY, move || {
            return_memory(&display);
            passes.next();
            if passes.is_empty() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
    }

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

    fn close_editor(&self, editor: &Editor) -> bool {
        if editor.saving() {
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
            editor.close();
        }
        if !editor.visible() {
            return true;
        }
        if let Some(question) = editor.close_question()
            && !self.quit_asked.replace(true)
        {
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
        self.trim_timer.cancel();
        if let Some(monitor) = self.monitor.take() {
            monitor.remove();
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

fn return_memory(display: &gdk::Display) {
    // Mesa keeps what the window used until contexts go away later: one deletes it, the next empties the cache.
    if let Ok(context) = display.create_gl_context()
        && context.realize().is_ok()
    {
        context.make_current();
        gdk::GLContext::clear_current();
    }
    // SAFETY: malloc_trim only returns unused pages of the heap.
    unsafe { libc::malloc_trim(0) };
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
        const SEARCHING: &str = "Looking for this mouse and recovering its buttons…";
        self.job(Job::device(SEARCHING), work, move |window, result| {
            done(result);
            if window.status.text() == SEARCHING {
                window.set_status(&window.controller.message());
            }
        });
    }

    fn show_scan(&self, scan: Scan, selected: Option<&str>) {
        if let Some(id) = selected {
            self.selected_id.replace(Some(id.to_owned()));
        }
        if self.unsaved_draft() && self.keep_page(&scan, selected) {
            return;
        }
        self.show(scan);
    }

    fn shows(&self, scan: &Scan) -> bool {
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

    fn request_refused(&self) {
        if self.message_shown() {
            self.drop_repeated_message();
        } else if self.widget.is_visible() {
            self.set_status(&self.controller.message());
        }
    }

    fn desktop_config_changed(&self) {
        self.show_config();
        self.shell.update_context();
        if self.awake().is_some() {
            self.render_workspace();
        }
    }

    fn local_assignment_cleared(&self) {
        self.local_config_finished("Action set to Default.");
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
        let context_app = context_app.filter(|_| self.route.get() == Route::Buttons);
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

fn device_page(key: gdk::Key) -> Option<Route> {
    let number = key.to_unicode()?.to_digit(10)?.checked_sub(1)?;
    Route::DEVICE.get(number as usize).copied()
}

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

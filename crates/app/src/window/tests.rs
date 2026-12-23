use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};
use std::{fs, panic};

use anyhow::bail;
use gtk::prelude::{EditableExt, EntryExt};
use mx4_core::config::{Appearance, AssignmentTarget, ButtonAssignment, set_button_assignment};
use mx4_core::execute::Executor;
use mx4_core::profiles::{Profile, read_integration_intent};
use serde_json::{Value, json};

use super::*;
use crate::controller::Message;
use crate::device_process::{DeviceMessage, Event, Reason};
use crate::mouse_view::tests::set_animations;
use crate::testing::{FakeNiri, application, gui, pump, pump_dialog};
use crate::timer::virtual_time::VirtualTime;
use crate::widgets::{dropdown_strings, selected};

const PREVIEW: &str = "demo:mx-master-4";
const UNIT: &str = "unit:a1b2c3d4";
const MAPPINGS: &str = "reprogrammable-keys";
const SECOND: Duration = Duration::from_secs(1);

type Script = Box<dyn FnMut(&Value) -> Option<Result<Value>> + Send>;

struct Mouse {
    simulation: Backend,
    identity: &'static str,
    requests: Mutex<Vec<Value>>,
    script: Mutex<Script>,
}

impl Mouse {
    fn new(simulation: Backend, identity: &'static str) -> Arc<Self> {
        Arc::new(Self {
            simulation,
            identity,
            requests: Mutex::default(),
            script: Mutex::new(Box::new(|_| None)),
        })
    }

    fn answer(&self, request: &Value) -> Result<Value> {
        self.requests.lock().unwrap().push(request.clone());
        if let Some(reply) = (self.script.lock().unwrap())(request) {
            return reply;
        }
        self.simulate(request)
    }

    fn simulate(&self, request: &Value) -> Result<Value> {
        let renamed = |value: &Value, from: &str, to: &str| -> Value {
            serde_json::from_str(&value.to_string().replace(from, to)).unwrap()
        };
        let reply = self
            .simulation
            .request(renamed(request, self.identity, PREVIEW))?;
        Ok(renamed(&reply, PREVIEW, self.identity))
    }

    fn script(&self, script: impl FnMut(&Value) -> Option<Result<Value>> + Send + 'static) {
        *self.script.lock().unwrap() = Box::new(script);
    }

    fn fail(&self, op: &'static str, message: &'static str) {
        self.script(move |request| (request["op"] == op).then(|| Err(anyhow::anyhow!(message))));
    }

    fn block(&self, op: &'static str) -> mpsc::Sender<()> {
        let (gate, wait) = mpsc::channel();
        self.script(move |request| {
            if request["op"] == op {
                let _ = wait.recv();
            }
            None
        });
        gate
    }

    fn requests(&self, op: &str) -> Vec<Value> {
        let requests = self.requests.lock().unwrap();
        requests
            .iter()
            .filter(|item| item["op"] == op)
            .cloned()
            .collect()
    }

    fn count(&self, op: &str) -> usize {
        self.requests(op).len()
    }

    fn forget(&self) {
        self.requests.lock().unwrap().clear();
    }

    fn scan(&self) -> Scan {
        serde_json::from_value(self.simulate(&json!({"op": "scan"})).unwrap()).unwrap()
    }

    fn value(&self, name: &str) -> Value {
        self.scan().devices[0].setting(name).unwrap().value.clone()
    }

    fn set(&self, name: &str, value: Value, key: Option<u16>) {
        let request = json!({"op": "write", "device_id": "demo", "expected_stable_id": self.identity,
            "setting": name, "value": value, "key": key});
        self.simulate(&request).unwrap();
    }
}

struct Fixture {
    window: Rc<Window>,
    mouse: Arc<Mouse>,
    process: Arc<DeviceProcess>,
    time: VirtualTime,
    files: PathBuf,
}

fn preview(test: fn(&Fixture)) {
    run(true, |_| {}, test);
}

fn real(test: impl FnOnce(&Fixture) + Send + panic::UnwindSafe + 'static) {
    run(false, |_| {}, test);
}

fn run(
    demo: bool,
    prepare: fn(&Setup),
    test: impl FnOnce(&Fixture) + Send + panic::UnwindSafe + 'static,
) {
    gui(move || {
        let time = VirtualTime::new();
        let mut setup = Setup::demo().unwrap();
        prepare(&setup);
        let files = setup.directory.as_ref().unwrap().path().to_owned();
        let mouse = Mouse::new(setup.backend.clone(), if demo { PREVIEW } else { UNIT });
        setup.demo = demo;
        setup.backend = setup.backend.scripted({
            let mouse = mouse.clone();
            move |request| mouse.answer(request)
        });
        let mailbox = setup.mailbox.clone();
        setup.process = Arc::new(DeviceProcess::recorder(move |message| {
            mailbox.push(Message::Device(message));
        }));
        let mut executor = Executor::new(|_| Ok(()));
        executor.niri = FakeNiri::new(&files, &[(7, "editor")]).niri;
        setup.executor = Arc::new(executor);
        let process = setup.process.clone();
        let window = Window::new(&application(), setup).unwrap();
        let fixture = Fixture {
            window,
            mouse,
            process,
            time,
            files,
        };
        fixture.settle();
        fixture.time.advance(Duration::ZERO);
        fixture.settle();
        fixture.mouse.forget();
        test(&fixture);
        fixture.window.shutdown();
        fixture.window.widget.destroy();
        let window = Rc::downgrade(&fixture.window);
        drop(fixture);
        pump(|| window.upgrade().is_none());
    });
}

impl Fixture {
    #[track_caller]
    fn settle(&self) {
        pump(|| !self.window.busy.get() && !self.window.polling.get());
    }

    fn status(&self) -> String {
        self.window.status.text().into()
    }

    fn control(&self, name: &str, key: Option<u16>) -> gtk::Widget {
        let widgets = self.window.setting_widgets.borrow();
        widgets[&(name.to_owned(), key)].widget.clone()
    }

    fn dropdown(&self, name: &str, key: Option<u16>) -> gtk::DropDown {
        self.control(name, key).downcast().unwrap()
    }

    fn range(&self, name: &str) -> gtk::SpinButton {
        self.control(name, None).downcast().unwrap()
    }

    fn setting(&self, name: &str) -> mx4_core::profiles::Setting {
        self.window
            .current()
            .unwrap()
            .setting(name)
            .unwrap()
            .clone()
    }

    fn change(&self, name: &str, value: impl Into<Value>, key: Option<u16>) {
        self.window.change(&self.setting(name), value.into(), key);
    }

    fn document(&self) -> Config {
        self.window.controller.store.read().unwrap()
    }

    fn save(&self, change: impl FnOnce(&mut Config)) {
        let mut document = self.document();
        change(&mut document);
        self.window.controller.store.save(&document).unwrap();
        self.window.controller.reload_config();
        self.window.shell.update_context();
    }

    fn break_saving(&self) {
        let lock = self.files.join("desktop.json.lock");
        let _ = fs::remove_file(&lock);
        fs::create_dir(lock).unwrap();
    }

    fn remember(&self, name: &str, value: impl Into<Value>) {
        let mut device = self.window.current().unwrap().unit.clone();
        let mut settings = device.settings.iter_mut();
        settings.find(|item| item.name == name).unwrap().value = value.into();
        let store = &self.window.backend.remembered;
        store.set_enabled(&device, true).unwrap();
    }

    fn listen(&self) {
        self.window.controller.start(false);
        self.confirm_listening();
    }

    #[track_caller]
    fn confirm_listening(&self) {
        let session = &self.window.controller.session;
        pump(|| session.running());
        self.event(Event::Ready);
        pump(|| session.ready());
        self.process.sent();
    }

    fn event(&self, event: Event) {
        let session = self.window.controller.session.id();
        self.process.report(DeviceMessage::Event { session, event });
    }

    #[track_caller]
    fn stopped(&self, restored: Option<bool>) {
        let id = self.window.controller.session.id();
        self.event(Event::Stopped { restored });
        let session = &self.window.controller.session;
        pump(|| !session.running() || session.id() != id);
    }

    fn sent(&self) -> Vec<String> {
        let sent = self.process.sent();
        sent.iter()
            .map(|request| request["op"].as_str().unwrap().to_owned())
            .collect()
    }

    fn wake(&self) {
        self.event(Event::Warning {
            message: "The mouse reconnected".to_owned(),
            reconnected: true,
        });
        pump(|| self.window.wake_timer.is_set());
    }

    fn present_without_resync(&self) {
        self.window.resynced_at.set(Some(timer::now()));
        self.window.widget.present();
        self.settle();
    }

    fn offers_another_check(&self) -> bool {
        let mut buttons = Vec::<gtk::Button>::new();
        collect(self.window.shell.controls.upcast_ref(), &mut buttons);
        let label = |button: &gtk::Button| button.label();
        buttons
            .iter()
            .any(|button| label(button).as_deref() == Some("Check again"))
    }

    fn details(&self) -> String {
        let mut expanders = Vec::<gtk::Expander>::new();
        collect(self.window.shell.controls.upcast_ref(), &mut expanders);
        let report = expanders[0].child().and_downcast::<gtk::Label>();
        report.unwrap().text().into()
    }

    fn edited(&self) -> Rc<Editor> {
        self.window.widget.present();
        self.window.controller.configure(None, EditorPage::Ring);
        let editor = self.window.visible_editor().unwrap();
        let mut fields = Vec::<adw::EntryRow>::new();
        collect(editor.widget.upcast_ref(), &mut fields);
        let name = fields.iter().find(|field| field.title() == "Name");
        name.unwrap().set_text("Another name");
        assert!(editor.dirty());
        editor
    }

    #[track_caller]
    fn open_ring(&self) {
        self.window.controller.open_ring(true, false);
        pump(|| self.window.controller.ring_visible());
    }

    fn escape(&self) -> bool {
        let none = gdk::ModifierType::empty();
        self.window.key_pressed(gdk::Key::Escape, none) == glib::Propagation::Stop
    }

    fn menus(&self) -> HashMap<u16, gtk::DropDown> {
        let mut found = Vec::new();
        collect(self.window.shell.controls.upcast_ref(), &mut found);
        found.retain(|menu: &gtk::DropDown| {
            let strings = dropdown_strings(menu);
            strings.first().is_some_and(|name| name == "Default")
        });
        let buttons = crate::mouse_view::BUTTONS.iter().map(|button| button.cid);
        buttons.zip(found).collect()
    }
}

fn collect<T: IsA<gtk::Widget>>(widget: &gtk::Widget, found: &mut Vec<T>) {
    if let Some(widget) = widget.downcast_ref::<T>() {
        found.push(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        collect(&widget, found);
        child = widget.next_sibling();
    }
}

fn app_profile(document: &Config, app_id: &str) -> mx4_core::config::Profile {
    mx4_core::config::Profile {
        label: "Editor".to_owned(),
        app_id: app_id.to_owned(),
        ring: document.ring.clone(),
        button_bindings: Default::default(),
        ring_groups: None,
        ring_button: None,
        thumb_wheel: None,
    }
}

type Act = fn(&Fixture);

const DRAFTS: [Act; 2] = [
    |test| {
        let text = test.range("haptic-level").delegate().unwrap();
        text.set_text("7");
    },
    |test| {
        let entry = test.window.profile_name.borrow().clone().unwrap();
        entry.set_text("Wor");
    },
];

fn copy() -> ButtonAssignment {
    ButtonAssignment::Action("copy".to_owned())
}

mod navigation {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn escape_and_back_retrace_pages_and_inspectors() {
        preview(|test| {
            let window = &test.window;
            let at = |route, target| {
                assert_eq!((window.route(), window.selected_target()), (route, target));
            };
            window.navigate(Route::Buttons);
            window.navigate(Route::Point);
            window.select_target(Target::Pointer);
            at(Route::Point, Some(Target::Pointer));
            assert!(test.escape());
            at(Route::Point, None);
            assert!(test.escape());
            at(Route::Buttons, None);
            assert!(test.escape());
            at(Route::Home, None);
            assert!(!test.escape() && !window.is_closed());

            window.navigate(Route::Point);
            window.select_target(Target::Pointer);
            window.navigate(Route::Profiles);
            window.go_back();
            at(Route::Point, Some(Target::Pointer));

            window.navigate(Route::Settings);
            window.navigate(Route::Configuration);
            assert!(test.escape());
            at(Route::Settings, None);
            window.close_inspector();
            at(Route::Point, Some(Target::Pointer));
            window.navigate(Route::Home);
            window.go_back();
            at(Route::Home, None);
            assert_eq!(test.mouse.count("scan"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn other_keys_dialogs_and_popovers_keep_escape_to_themselves() {
        preview(|test| {
            let window = &test.window;
            window.widget.present();
            window.navigate(Route::Profiles);
            let proceed = |key, state| {
                assert_eq!(window.key_pressed(key, state), glib::Propagation::Proceed);
            };
            proceed(gdk::Key::Escape, gdk::ModifierType::CONTROL_MASK);
            proceed(gdk::Key::Left, gdk::ModifierType::empty());

            let modal = gtk::Window::builder()
                .transient_for(&window.widget)
                .modal(true)
                .build();
            modal.present();
            assert!(!test.escape());
            modal.destroy();

            let dialog = adw::Dialog::builder().child(&gtk::Label::new(None)).build();
            dialog.present(Some(&window.widget));
            pump_dialog(&dialog);
            assert!(!test.escape());
            dialog.force_close();
            pump(|| window.widget.visible_dialog().is_none());

            let entry = gtk::Entry::new();
            let popover = gtk::Popover::builder().child(&entry).build();
            popover.set_parent(&window.shell.header);
            popover.popup();
            pump(|| entry.is_mapped());
            entry.grab_focus();
            assert!(!test.escape());
            popover.popdown();
            popover.unparent();
            pump(|| !entry.is_mapped());
            assert_eq!(window.route(), Route::Profiles);
            assert!(test.escape());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn alt_and_a_number_open_the_pages_of_an_awake_mouse() {
        preview(|test| {
            let window = &test.window;
            window.widget.present();
            let press = |key| window.key_pressed(key, gdk::ModifierType::ALT_MASK);
            for (key, route) in [
                (gdk::Key::_1, Route::Buttons),
                (gdk::Key::KP_2, Route::Point),
                (gdk::Key::_5, Route::Settings),
            ] {
                assert_eq!(press(key), glib::Propagation::Stop);
                assert_eq!(window.route(), route);
            }
            for key in [gdk::Key::_0, gdk::Key::_6, gdk::Key::Escape] {
                assert_eq!(press(key), glib::Propagation::Proceed);
            }
            let plain = window.key_pressed(gdk::Key::_1, gdk::ModifierType::empty());
            assert_eq!(plain, glib::Propagation::Proceed);

            let menu = window.shell.menu.popover().unwrap();
            menu.popup();
            pump(|| menu.is_mapped());
            assert_eq!(press(gdk::Key::_1), glib::Propagation::Proceed);
            menu.popdown();
            pump(|| !menu.is_mapped());

            let dialog = adw::Dialog::builder().child(&gtk::Label::new(None)).build();
            dialog.present(Some(&window.widget));
            pump_dialog(&dialog);
            assert_eq!(press(gdk::Key::_1), glib::Propagation::Proceed);
            dialog.force_close();
            pump(|| window.widget.visible_dialog().is_none());

            let mut scan = test.mouse.scan();
            scan.devices[0].unit.online = false;
            window.show(scan);
            assert_eq!(press(gdk::Key::_1), glib::Propagation::Proceed);
            assert_eq!(window.route(), Route::Settings);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_settings_shortcut_waits_for_an_open_question() {
        preview(|test| {
            let window = &test.window;
            window.widget.present();
            window.navigate(Route::Profiles);
            let press = || ActionGroupExt::activate_action(&window.widget, "application", None);
            let question = window.ask_to_delete_profile("Work");
            pump_dialog(&question);
            press();
            assert_eq!(window.route(), Route::Profiles);
            question.force_close();
            pump(|| window.widget.visible_dialog().is_none());
            press();
            assert_eq!(window.route(), Route::Application);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_lowest_window_shows_a_warning_and_the_status_line() {
        preview(|test| {
            let window = &test.window;
            set_animations(false);
            window.widget.set_default_size(400, 740);
            window.widget.present();
            pump(|| window.widget.has_css_class("mx4-compact"));
            window.set_status("Cancelling… The mouse finishes its current step first.");
            window.cancel_device.set_visible(true);
            window.integration_warning.set_title("[!]  Mouse integration is off, but the normal buttons may not be back. Wake or reconnect the mouse, then use Recover.");
            window.integration_warning.set_revealed(true);
            pump(|| window.integration_warning.height() > 0);
            for route in [Route::Home, Route::Buttons, Route::Settings, Route::Guide] {
                window.navigate(route);
                let (needed, ..) = window.toasts.measure(gtk::Orientation::Vertical, 400);
                let (minimum, ..) = window.widget.measure(gtk::Orientation::Vertical, 400);
                assert!(minimum >= needed, "{route:?} needs {needed} px");
            }
            set_animations(true);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_control_opens_only_if_an_awake_mouse_has_it() {
        preview(|test| {
            let window = &test.window;
            let mut scan = test.mouse.scan();
            let settings = &mut scan.devices[0].unit.settings;
            settings.retain(|setting| setting.name != "force-sensing");
            window.show(scan.clone());
            window.navigate(Route::Point);
            window.select_target(Target::Pressure);
            assert_eq!(window.selected_target(), None);
            window.select_target(Target::Pointer);
            assert_eq!(window.selected_target(), Some(Target::Pointer));
            scan.devices[0].unit.online = false;
            window.show(scan);
            assert_eq!(window.selected_target(), None);
            window.select_target(Target::Pointer);
            assert_eq!(window.selected_target(), None);
            window.show(Scan::default());
            assert!(window.current().is_none());
            assert_eq!(test.status(), "No MX Master 4 found.");
        });
    }
}

mod devices {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn an_awake_mouse_is_preferred_until_the_user_chooses_another() {
        preview(|test| {
            let window = &test.window;
            let mut scan = test.mouse.scan();
            let mut other = scan.devices[0].clone();
            other.unit.id = "other".to_owned();
            other.unit.online = false;
            scan.devices.push(other);
            let shown = || window.current().unwrap().unit.id.clone();
            window.show(scan.clone());
            assert_eq!(shown(), "demo");
            window.select_device(1);
            assert_eq!(shown(), "other");
            window.show(scan.clone());
            assert_eq!(shown(), "other");
            assert!(test.status().contains("asleep"));
            let without = Scan {
                devices: scan.devices[..1].to_vec(),
                ..Scan::default()
            };
            window.show(without);
            window.show(scan);
            assert_eq!(shown(), "demo");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_change_survives_choosing_another_mouse_and_coming_back() {
        preview(|test| {
            let mut scan = test.mouse.scan();
            let mut other = scan.devices[0].clone();
            other.unit.id = "other".to_owned();
            scan.devices.push(other);
            test.window.show(scan);
            test.change("dpi", 1600, None);
            test.settle();
            test.window.select_device(1);
            assert_eq!(test.setting("dpi").value, 1000);
            test.window.select_device(0);
            assert_eq!(test.setting("dpi").value, 1600);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_new_battery_reading_is_not_a_change_of_the_devices() {
        preview(|test| {
            let mut scan = test.mouse.scan();
            test.window.show(scan.clone());
            scan.devices[0].battery.battery_observed_at = Some(1.0);
            assert!(test.window.shows(&scan));
            scan.devices[0].unit.online = false;
            assert!(!test.window.shows(&scan));
            assert!(!test.window.shows(&Scan::default()));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn only_a_changed_hidraw_node_schedules_one_scan_after_the_running_job() {
        real(|test| {
            let window = &test.window;
            let directory = test.files.join("dev");
            fs::create_dir(&directory).unwrap();
            let (node, disk) = (directory.join("hidraw3"), directory.join("sda"));
            fs::write(&node, "").unwrap();
            let path = CString::new(directory.as_os_str().as_bytes()).unwrap();
            let mut events = device::watch_nodes(&path).unwrap();
            fs::write(&node, "traffic").unwrap();
            fs::write(disk, "").unwrap();
            window.nodes_changed(&mut events);
            assert!(!window.refresh_timer.is_set());
            for change in [
                (|node| fs::set_permissions(node, fs::Permissions::from_mode(0o600)))
                    as fn(&PathBuf) -> std::io::Result<()>,
                |node| fs::remove_file(node),
                |node| fs::write(node, ""),
            ] {
                window.refresh_timer.cancel();
                change(&node).unwrap();
                window.nodes_changed(&mut events);
                assert!(window.refresh_timer.is_set());
            }
            window.pending_hardware.set(Some(0));
            test.time.advance(2 * SECOND);
            assert!(window.refresh_timer.is_set() && !window.busy.get());
            window.pending_hardware.set(None);
            test.time.advance(SECOND);
            test.settle();
            test.time.advance(5 * SECOND);
            assert_eq!(test.mouse.count("scan"), 1);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_changed_node_waits_for_a_visible_draft_without_a_timer() {
        let hide = |test: &Fixture| test.window.widget.set_visible(false);
        let clear = |test: &Fixture| {
            test.range("haptic-level").set_value(50.0);
            let entry = test.window.profile_name.borrow().clone().unwrap();
            entry.set_text("");
        };
        let endings: [(Act, Duration); 2] = [(hide, SECOND), (clear, 31 * SECOND)];
        for draft in DRAFTS {
            for (end, delay) in endings {
                real(move |test| {
                    let window = &test.window;
                    test.present_without_resync();
                    test.mouse.forget();
                    draft(test);
                    let shown = test.range("haptic-level");
                    window.schedule_refresh(true);
                    test.time.advance(3 * SECOND);
                    assert_eq!(test.mouse.count("scan"), 0);
                    assert_eq!(test.range("haptic-level"), shown);
                    assert!(!window.refresh_timer.is_set());
                    end(test);
                    test.time.advance(delay);
                    test.settle();
                    assert_eq!(test.mouse.count("scan"), 1);
                    assert!(!window.refresh_timer.is_set());
                });
            }
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn adding_a_device_explains_pairing_and_scans_now_or_after_the_job() {
        preview(|test| {
            let window = &test.window;
            let (release, wait) = mpsc::channel::<()>();
            window.navigate(Route::Buttons);
            let working = Job::device("Working…");
            window.job(working, move || Ok(wait.recv().is_ok()), |_, _| {});
            window.add_device();
            assert!(test.status().starts_with("Pair in") && window.route() == Route::Home);
            test.time.advance(SECOND);
            assert_eq!(test.mouse.count("scan"), 0);
            drop(release);
            test.settle();
            test.time.advance(SECOND);
            test.settle();
            assert_eq!(test.mouse.count("scan"), 1);
            window.add_device();
            assert!(window.busy.get() && test.status().starts_with("Pair in"));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_new_connection_is_recovered_once_and_replays_unless_a_switch_paused_it() {
        for paused in [false, true] {
            real(move |test| {
                let window = &test.window;
                test.remember("dpi", 1600);
                window
                    .replay_suppressed
                    .replace(paused.then(|| UNIT.to_owned()));
                window.reload();
                test.settle();
                test.time.advance(Duration::ZERO);
                assert!(!window.busy.get());
                window.observed_online.take();
                window.reload();
                test.settle();
                test.time.advance(Duration::ZERO);
                test.settle();
                test.time.advance(Duration::ZERO);
                test.settle();
                assert_eq!(test.mouse.count("recover"), 1);
                let dpi = if paused { 1000 } else { 1600 };
                assert_eq!(test.setting("dpi").value, dpi);
                let applied = test.status().contains("Remembered settings applied");
                assert_eq!(applied, !paused);
            });
        }
    }
}

mod changes {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn a_confirmed_change_updates_the_same_control_without_a_scan() {
        preview(|test| {
            let dropdown = test.dropdown("dpi", None);
            dropdown.set_selected(3);
            test.settle();
            assert_eq!(test.setting("dpi").value, 1600);
            assert_eq!(test.dropdown("dpi", None), dropdown);
            assert_eq!(test.status(), "Simulated change.");
            test.change("dpi", 1600, None);
            assert!(!test.window.busy.get());
            assert_eq!(test.mouse.count("write"), 1);

            let mapping = test.dropdown(MAPPINGS, Some(83));
            assert_eq!(
                dropdown_strings(&mapping)[..2],
                ["Middle button", "Back button"]
            );
            mapping.set_selected(2);
            test.settle();
            assert_eq!(test.setting(MAPPINGS).value["83"], 86);
            assert_eq!(test.mouse.count("scan"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_change_shows_what_the_mouse_has_and_is_not_repeated() {
        preview(|test| {
            let window = &test.window;
            window.navigate(Route::Point);
            window.select_target(Target::Pointer);
            test.mouse.fail("write", "Mouse disconnected");
            let switch = test.control("hires-smooth-invert", None);
            switch.downcast::<gtk::Switch>().unwrap().set_active(true);
            test.settle();
            let switch = test.control("hires-smooth-invert", None);
            assert!(!switch.downcast::<gtk::Switch>().unwrap().is_active());
            assert_eq!(test.setting("hires-smooth-invert").value, false);
            assert_eq!(test.status(), "Mouse disconnected");
            assert_eq!(
                (test.mouse.count("write"), test.mouse.count("scan")),
                (1, 1)
            );
            assert_eq!(window.selected_target(), Some(Target::Pointer));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_related_value_updates_its_control_without_another_write() {
        preview(|test| {
            test.mouse.script(|request| {
                let reply = json!({"ok": true, "value": 1, "values": {"smart-shift": 1}});
                (request["op"] == "write").then_some(Ok(reply))
            });
            test.dropdown("scroll-ratchet", None).set_selected(0);
            test.settle();
            assert_eq!(test.setting("smart-shift").value, 1);
            assert_eq!(test.range("smart-shift").value_as_int(), 1);
            assert_eq!(
                (test.mouse.count("write"), test.mouse.count("scan")),
                (1, 0)
            );
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn unknown_related_values_are_read_before_anything_else() {
        preview(|test| {
            test.mouse.script(|request| match request["op"].as_str() {
                Some("write") => {
                    let reply = json!({"ok": true, "value": 1, "refresh_required": true});
                    Some(Ok(reply))
                }
                _ => Some(Err(anyhow::anyhow!("Related settings unavailable"))),
            });
            test.change("scroll-ratchet", 1, None);
            test.settle();
            assert_eq!(test.mouse.count("scan"), 1);
            let window = &test.window;
            assert!(window.current().is_none() && window.setting_widgets.borrow().is_empty());
            assert!(test.offers_another_check());
            assert_eq!(test.details(), "Related settings unavailable");
            assert_eq!(
                test.status(),
                "Simulated change. Related settings unavailable"
            );
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_range_is_a_draft_until_it_is_applied() {
        preview(|test| {
            let spin = test.range("haptic-level");
            let apply = spin
                .next_sibling()
                .and_downcast::<gtk::Button>()
                .expect("Apply is next to the number");
            let marked = || apply.has_css_class("suggested-action");
            assert!(!marked());
            spin.set_value(70.0);
            assert!(marked() && test.window.range_draft());
            assert_eq!(test.mouse.count("write"), 0);
            let text = spin
                .delegate()
                .and_downcast::<gtk::Text>()
                .expect("the text");
            text.set_text("30");
            text.emit_activate();
            test.settle();
            assert_eq!(test.mouse.value("haptic-level"), 30);
            assert_eq!(test.setting("haptic-level").value, 30);
            assert!(!marked() && !test.window.range_draft());

            test.mouse.set("haptic-level", json!(0), None);
            apply.emit_clicked();
            test.settle();
            assert_eq!(test.mouse.value("haptic-level"), 30);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn an_unread_value_says_so_and_becomes_usable_once_it_is_known() {
        preview(|test| {
            test.mouse.set("haptic-level", Value::Null, None);
            test.mouse.set("hires-smooth-invert", Value::Null, None);
            test.window.reload();
            test.settle();
            let spin = test.range("haptic-level");
            let apply = spin.next_sibling().unwrap();
            let switch = test.control("hires-smooth-invert", None);
            let notes = || {
                let mut labels = Vec::<gtk::Label>::new();
                collect(test.window.shell.controls.upcast_ref(), &mut labels);
                let unread =
                    |label: &&gtk::Label| label.text().starts_with("The mouse did not report this");
                let shown = |label: &&gtk::Label| label.get_visible();
                labels.iter().filter(unread).filter(shown).count()
            };
            for control in [spin.upcast_ref(), &apply, &switch] {
                assert!(!control.get_sensitive());
            }
            assert_eq!(notes(), 2);
            test.window.confirm_value("haptic-level", None, json!(40));
            test.window
                .confirm_value("hires-smooth-invert", None, json!(true));
            for control in [spin.upcast_ref(), &apply, &switch] {
                assert!(control.get_sensitive());
            }
            assert_eq!((spin.value_as_int(), notes()), (40, 0));
            assert_eq!(test.mouse.count("write"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn an_emptied_range_goes_back_and_writes_nothing() {
        preview(|test| {
            let spin = test.range("haptic-level");
            let text = spin.delegate().and_downcast::<gtk::Text>().unwrap();
            let apply = spin.next_sibling().and_downcast::<gtk::Button>().unwrap();
            for shown in [50, 70] {
                spin.set_value(shown.into());
                let submit: [&dyn Fn(); 3] =
                    [&|| text.emit_activate(), &|| apply.emit_clicked(), &|| {
                        spin.update();
                        apply.emit_clicked();
                    }];
                for submit in submit {
                    text.set_text("");
                    submit();
                    test.settle();
                    assert_eq!(spin.text(), shown.to_string());
                    assert_eq!(test.mouse.count("write"), 0);
                }
            }
            text.set_text("");
            spin.update();
            spin.set_value(60.0);
            apply.emit_clicked();
            test.settle();
            assert_eq!(test.mouse.value("haptic-level"), 60);
            text.set_text("0");
            text.emit_activate();
            test.settle();
            assert_eq!(test.mouse.value("haptic-level"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_range_accepts_only_digits() {
        preview(|test| {
            let text = test.range("haptic-level").delegate().unwrap();
            for (typed, shown) in [("6o", "6"), ("abc", "")] {
                text.set_text("");
                for character in typed.chars() {
                    text.insert_text(&character.to_string(), &mut -1);
                }
                assert_eq!(text.text(), shown);
            }
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_waveform_plays_only_on_request_and_stays_available() {
        preview(|test| {
            test.change("haptic-play", 3, None);
            test.settle();
            test.change("haptic-play", 3, None);
            test.settle();
            assert_eq!(test.mouse.count("write"), 2);
            assert!(test.setting("haptic-play").value.is_null());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_mouse_without_an_identity_is_never_changed() {
        real(|test| {
            test.window
                .update_current(|device| device.unit.stable_id = None);
            let dropdown = test.dropdown("dpi", None);
            dropdown.set_selected(3);
            assert_eq!(selected(&dropdown), Some(2));
            assert!(test.status().contains("has not reported its ID"));
            assert!(!test.window.busy.get() && test.mouse.count("write") == 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failure_to_remember_a_change_is_a_side_note() {
        for refresh in [false, true] {
            real(move |test| {
                fs::write(&test.window.backend.remembered.path, "{").unwrap();
                test.mouse.script(move |request| {
                    let reply = json!({"ok": true, "value": 1600, "refresh_required": refresh});
                    (request["op"] == "write").then_some(Ok(reply))
                });
                test.change("dpi", 1600, None);
                test.settle();
                assert_eq!(test.mouse.count("scan"), usize::from(refresh));
                let status = test.status();
                let note =
                    "Applied Sensitivity (DPI). Remembered settings were not updated: Cannot ";
                assert!(status.starts_with(note), "{status}");
                let shown = if refresh { 1000 } else { 1600 };
                assert_eq!(test.setting("dpi").value, shown);
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_saved_profile_is_applied_and_deleted_from_its_row() {
        preview(|test| {
            let window = &test.window;
            let click = |name: &str| {
                let mut buttons = Vec::<gtk::Button>::new();
                collect(window.shell.profile_controls.upcast_ref(), &mut buttons);
                let named = |button: &gtk::Button| {
                    button.label().is_some_and(|label| label == name)
                        || button.tooltip_text().is_some_and(|text| text == name)
                };
                let button = buttons.into_iter().find(named);
                button.unwrap_or_else(|| panic!("{name}")).emit_clicked();
                test.settle();
            };
            let entry = window.profile_name.borrow().clone().unwrap();
            entry.set_text("Work");
            click("Save");
            test.dropdown("dpi", None).set_selected(3);
            test.settle();
            assert_eq!(test.mouse.value("dpi"), 1600);
            click("Apply");
            assert_eq!(test.mouse.value("dpi"), 1000);
            assert!(test.status().starts_with("Profile applied"));
            click("Delete Work");
            let question = window.widget.visible_dialog().unwrap();
            let question = question.downcast::<adw::AlertDialog>().unwrap();
            assert_eq!(question.heading().unwrap(), "Delete Work?");
            question.emit_by_name::<()>("response", &[&"confirm"]);
            test.settle();
            assert!(window.profiles.read().unwrap().is_empty());
        });
    }

    fn save_profile(test: &Fixture, name: &str) {
        let entry = test.window.profile_name.borrow().clone().unwrap();
        entry.set_text(name);
        entry.emit_activate();
        test.settle();
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_profile_deleted_during_a_device_job_is_deleted_after_it() {
        preview(|test| {
            let window = &test.window;
            save_profile(test, "Work");
            let question = window.ask_to_delete_profile("Work");
            let gate = test.mouse.block("write");
            test.change("dpi", 1600, None);
            question.emit_by_name::<()>("response", &[&"confirm"]);
            assert!(window.profiles.read().unwrap().contains_key("Work"));
            drop(gate);
            test.settle();
            pump(|| test.status() == "Profile deleted.");
            assert!(window.profiles.read().unwrap().is_empty());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_typed_profile_name_stays_until_it_is_saved() {
        preview(|test| {
            let window = &test.window;
            let typed = || window.profile_name.borrow().clone().unwrap().text();
            save_profile(test, "Work");
            assert_eq!(typed(), "");
            window
                .profile_name
                .borrow()
                .clone()
                .unwrap()
                .set_text("Home");
            let question = window.ask_to_delete_profile("Work");
            question.emit_by_name::<()>("response", &[&"confirm"]);
            test.settle();
            assert!(window.profiles.read().unwrap().is_empty());
            assert_eq!(typed(), "Home");
            let mut buttons = Vec::<gtk::Button>::new();
            collect(window.shell.profile_controls.upcast_ref(), &mut buttons);
            assert!(buttons[0].get_sensitive());

            let mut scan = test.mouse.scan();
            scan.devices[0].unit.online = false;
            window.show(scan);
            assert!(!window.unsaved_draft());
            window.show(test.mouse.scan());
            assert_eq!(typed(), "Home");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_preview_remembers_and_saves_only_in_its_own_files() {
        preview(|test| {
            let window = &test.window;
            let remembered = || window.backend.remembered.get(Some(PREVIEW)).unwrap();
            window.remember_current(true);
            test.settle();
            test.dropdown("dpi", None).set_selected(3);
            test.settle();
            assert_eq!(remembered().unwrap().settings["dpi"], 1600);
            let entry = window.profile_name.borrow().clone().unwrap();
            entry.set_text("Work");
            entry.emit_activate();
            test.settle();
            let profile = window.profiles.read().unwrap().swap_remove("Work").unwrap();
            assert_eq!(profile.settings["dpi"], 1600);
            assert!(!profile.settings.contains_key("haptic-play"));
            assert_eq!(test.status(), "Profile saved.");
            for (response, names) in [("cancel", &["Work"][..]), ("confirm", &[])] {
                let question = window.ask_to_delete_profile("Work");
                question.emit_by_name::<()>("response", &[&response]);
                test.settle();
                assert!(window.profiles.read().unwrap().keys().eq(names));
            }
            assert_eq!(test.status(), "Profile deleted.");
            window.remember_current(false);
            test.settle();
            assert!(remembered().is_none());
            assert_eq!(test.mouse.count("scan"), 0);

            let (config, state) = (
                mx4_core::storage::config_dir(),
                mx4_core::storage::state_dir(),
            );
            assert!(!config.exists() && !state.exists());
        });
    }
}

mod jobs {
    use super::*;

    fn profile(settings: Value) -> Profile {
        serde_json::from_value(json!({"model": "MX Master 4", "demo": true, "settings": settings}))
            .unwrap()
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_job_disables_the_controls_but_not_navigation_or_stop() {
        preview(|test| {
            let window = &test.window;
            let gate = test.mouse.block("write");
            test.change("haptic-level", 60, None);
            assert!(window.busy.get() && !window.shell.controls.is_sensitive());
            assert!(window.cancel_device.get_visible() && window.spinner.is_spinning());
            assert!(window.cancel_action.parent().unwrap().is_sensitive());
            window.navigate(Route::Point);
            window.select_target(Target::Pointer);
            assert!(!test.dropdown("dpi", None).is_sensitive());
            test.dropdown("dpi", None).set_selected(3);
            assert_eq!(selected(&test.dropdown("dpi", None)), Some(2));
            drop(gate);
            test.settle();
            assert!(window.shell.controls.is_sensitive() && !window.cancel_device.get_visible());
            assert_eq!(test.mouse.count("write"), 1);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn stopping_a_routine_is_offered_only_while_one_runs() {
        preview(|test| {
            let stop = &test.window.cancel_action;
            let row = stop.ancestor(adw::ActionRow::static_type()).unwrap();
            assert!(!row.get_visible());
            stop.set_sensitive(true);
            assert!(row.get_visible());
            test.window.update_desktop_status();
            assert!(!row.get_visible());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_refused_request_is_told_on_the_page_where_it_was_made() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            let edit = || controller.configure(None, EditorPage::Ring);
            test.save(|document| {
                let milliseconds = 30_000;
                let wait = mx4_core::config::Step::Delay { milliseconds };
                document.actions["copy"].steps = vec![wait];
                document.button_bindings.insert(83, "copy".to_owned());
            });
            test.listen();
            test.event(Event::Button {
                control: 83,
                pressed: true,
                cancelled: false,
            });
            pump(|| controller.action_busy());
            window.navigate(Route::Buttons);
            let before = test.status();
            assert_ne!(before, "Running Smart Action…");
            edit();
            assert_eq!(test.status(), before, "the window is hidden");
            test.present_without_resync();
            edit();
            assert!(test.status().starts_with("Wait for the running routine"));
            window.navigate(Route::Home);
            assert_eq!(test.status(), "");
            window.set_status("Profile saved.");
            controller.open_ring(true, false);
            assert!(
                controller
                    .message()
                    .starts_with("A Smart Action is running")
            );
            assert_eq!(test.status(), "Profile saved.");
            controller.stop_action();
            pump(|| !controller.action_busy());

            window.navigate(Route::Ring);
            fs::write(&controller.store.path, "{").unwrap();
            edit();
            assert!(test.status().contains("desktop.json") && window.visible_editor().is_none());
            assert!(!window.integration_warning.is_revealed());
            controller.open_ring(true, false);
            assert!(window.integration_warning.is_revealed());
            assert_eq!(test.status(), "");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_cancelled_profile_reports_what_it_changed() {
        preview(|test| {
            let gate = test.mouse.block("write");
            test.window
                .apply_profile(profile(json!({"dpi": 1600, "haptic-level": 60})));
            pump(|| test.mouse.count("write") == 1);
            test.window.cancel_hardware();
            drop(gate);
            test.settle();
            test.settle();
            assert_eq!(test.mouse.count("write"), 1);
            assert!(test.status().contains("1/2"), "{}", test.status());
            assert_eq!(test.setting("dpi").value, 1600);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_cancelled_operation_reads_the_mouse_again_but_a_cancelled_read_does_not() {
        for read in [false, true] {
            real(move |test| {
                let window = &test.window;
                window.navigate(Route::Buttons);
                window.select_target(Target::Button(83));
                let shown = test.dropdown("dpi", None);
                let (release, wait) = mpsc::channel::<()>();
                if read {
                    test.mouse.script(move |_| {
                        let _ = wait.recv();
                        None
                    });
                    window.reload();
                } else {
                    let job = Job::device("Applying…").counting(|count| Some(*count));
                    let work = move || {
                        let _ = wait.recv();
                        Ok(2)
                    };
                    window.job(job, work, |_, _| panic!("a stale result was used"));
                }
                window.cancel_hardware();
                assert!(test.status().starts_with("Cancelling"));
                drop(release);
                test.settle();
                let target = read.then_some(Target::Button(83));
                assert_eq!(window.selected_target(), target);
                assert!(window.awake().is_some());
                assert_eq!(test.dropdown("dpi", None) == shown, read);
                assert_eq!(test.mouse.count("scan"), 1);
                assert!(test.status().starts_with(if read {
                    "Reading was cancelled."
                } else {
                    "The operation finished with 2 changes"
                }));
                test.time.advance(Duration::ZERO);
                assert!(!window.busy.get());
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_cancelled_read_after_a_write_offers_another_check() {
        preview(|test| {
            let window = &test.window;
            let gate = test.mouse.block("scan");
            window.refresh_after_write("Profile partly applied.".to_owned());
            window.cancel_hardware();
            drop(gate);
            test.settle();
            assert!(window.current().is_none() && window.setting_widgets.borrow().is_empty());
            assert!(test.offers_another_check());
            window.reload();
            test.settle();
            assert!(window.awake().is_some() && !window.setting_widgets.borrow().is_empty());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_refresh_keeps_the_shown_values() {
        preview(|test| {
            let shown = test.dropdown("dpi", None);
            test.mouse.fail("scan", "Mouse still unavailable");
            test.window.reload();
            test.settle();
            assert_eq!(test.dropdown("dpi", None), shown);
            assert!(test.window.awake().is_some() && !test.offers_another_check());
            assert_eq!(test.status(), "Mouse still unavailable");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_read_keeps_the_notice_and_the_error() {
        preview(|test| {
            test.mouse.fail("scan", "Mouse still unavailable");
            test.window
                .refresh_after_write("Profile partly applied.".to_owned());
            test.settle();
            assert!(test.window.current().is_none() && test.offers_another_check());
            assert_eq!(test.details(), "Mouse still unavailable");
            assert_eq!(
                test.status(),
                "Profile partly applied. Mouse still unavailable"
            );
        });
    }
}

mod hardware {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn a_mapping_waits_for_the_original_buttons_and_listening_resumes() {
        real(|test| {
            let window = &test.window;
            test.listen();
            test.dropdown(MAPPINGS, Some(83)).set_selected(2);
            assert_eq!(test.sent(), ["stop"]);
            assert!(window.pending_hardware.get().is_some());
            assert!(!window.shell.controls.is_sensitive() && window.cancel_device.get_visible());
            assert_eq!(test.mouse.count("write"), 0);
            test.stopped(Some(true));
            test.settle();
            assert_eq!(test.setting(MAPPINGS).value["83"], 86);
            assert_eq!(test.status(), "Applied Mouse function.");
            test.confirm_listening();
            assert_eq!(
                (test.mouse.count("write"), test.mouse.count("scan")),
                (1, 0)
            );
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_mapping_that_was_not_written_is_shown_as_it_is() {
        for (restored, cancelled) in [
            (Some(false), false),
            (None, false),
            (Some(true), true),
            (None, true),
        ] {
            real(move |test| {
                let window = &test.window;
                test.listen();
                let dropdown = test.dropdown(MAPPINGS, Some(83));
                dropdown.set_selected(2);
                if cancelled {
                    window.cancel_hardware();
                    assert!(window.pending_hardware.get().is_none());
                }
                test.stopped(restored);
                assert_eq!(selected(&dropdown), Some(1));
                assert!(!window.busy.get() && test.mouse.count("write") == 0);
                let unconfirmed = test.status().contains("not confirmed");
                assert_eq!(unconfirmed, !cancelled);
                let controller = &window.controller;
                assert!(controller.requested() && controller.reconnect_scheduled());
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_mapping_resumes_listening_and_keeps_its_error() {
        real(|test| {
            test.listen();
            test.mouse.fail("write", "Write timed out");
            test.change(MAPPINGS, 86, Some(83));
            test.stopped(Some(true));
            test.settle();
            test.confirm_listening();
            assert_eq!(test.status(), "Write timed out");
            assert_eq!(test.mouse.count("scan"), 1);
        });
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then {
        Listens,
        Reconnects,
        StaysOff,
    }

    fn after_readback(then: Then, readback: fn(&mut Scan) -> Result<()>) {
        real(move |test| {
            let (window, controller) = (&test.window, &test.window.controller);
            test.listen();
            let (release, wait) = mpsc::channel::<()>();
            let mut scan = test.mouse.scan();
            test.mouse.script(move |request| {
                assert_eq!(request["op"], "scan");
                let _ = wait.recv();
                Some(readback(&mut scan).map(|()| as_reply(&scan)))
            });
            window.hardware_job(
                Job::device("Applying…"),
                || Ok(()),
                |window, _| window.refresh_after_write("Applied.".to_owned()),
                |_| panic!("the restoration was confirmed"),
            );
            test.stopped(Some(true));
            pump(|| test.mouse.count("scan") == 1);
            assert!(!controller.starting() && !controller.reconnect_scheduled());
            if then == Then::StaysOff {
                controller.stop(false);
            }
            drop(release);
            test.settle();
            let state = (
                controller.starting() || controller.session.running(),
                controller.reconnect_scheduled(),
            );
            assert_eq!(
                state,
                (then == Then::Listens, then == Then::Reconnects),
                "{then:?}"
            );
            assert_eq!(controller.requested(), then != Then::StaysOff);
        });
    }

    fn as_reply(scan: &Scan) -> Value {
        let devices: Vec<_> = scan
            .devices
            .iter()
            .map(|device| {
                let mut value = serde_json::to_value(&device.unit).unwrap();
                value["name"] = device.name.as_str().into();
                value["path"] = json!(device.path);
                value
            })
            .collect();
        let diagnostics: Vec<_> = scan
            .diagnostics
            .iter()
            .map(|item| json!({"path": item.path, "message": item.message}))
            .collect();
        json!({"ok": true, "devices": devices, "diagnostics": diagnostics})
    }

    fn diagnostic(path: Option<&str>) -> Diagnostic {
        Diagnostic {
            path: path.map(str::to_owned),
            message: "Battery: timeout".to_owned(),
            permission_denied: false,
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn listening_resumes_only_after_a_clean_readback_of_the_same_mouse() {
        after_readback(Then::Listens, |_| Ok(()));
        after_readback(Then::Listens, |scan| {
            scan.diagnostics.push(diagnostic(Some("/dev/hidraw9")));
            Ok(())
        });
        after_readback(Then::Reconnects, |scan| {
            let path = scan.devices[0].path.clone();
            scan.diagnostics.push(diagnostic(path.as_deref()));
            Ok(())
        });
        after_readback(Then::Reconnects, |scan| {
            scan.diagnostics.push(diagnostic(None));
            Ok(())
        });
        after_readback(Then::Reconnects, |scan| {
            scan.devices[0].unit.stable_id = Some("unit:0badcafe".to_owned());
            Ok(())
        });
        after_readback(Then::Reconnects, |_| bail!("Readback unavailable"));
        after_readback(Then::StaysOff, |_| Ok(()));
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_computer_switch_keeps_the_integration_wanted() {
        for (reply, stays) in [
            (Err("Mouse is busy"), true),
            (Ok((false, "Already selected.")), true),
            (Ok((true, "Switch requested; mouse may disconnect.")), false),
        ] {
            real(move |test| {
                let (window, controller) = (&test.window, &test.window.controller);
                test.listen();
                test.mouse.script(move |request| {
                    assert_eq!(request["index"], 1);
                    Some(match reply {
                        Ok((requested, message)) => {
                            Ok(json!({"ok": true, "requested": requested, "message": message}))
                        }
                        Err(message) => Err(anyhow::anyhow!(message)),
                    })
                });
                window.request_host_switch(1);
                assert_eq!(test.mouse.count("switch_host"), 0);
                test.stopped(Some(true));
                test.settle();
                let message = reply.map_or_else(|error| error, |(_, message)| message);
                assert_eq!(test.status(), message);
                assert!(controller.requested() && !window.suppresses(UNIT));
                assert_eq!(controller.starting(), stays);
                assert_eq!(controller.reconnect_scheduled(), !stays);
                assert_eq!(window.current().unwrap().easy_switch.current, Some(0));
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_integration_resumes_when_the_mouse_returns_from_another_computer() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            test.listen();
            window.request_host_switch(1);
            test.stopped(Some(true));
            test.settle();
            let mut away = test.mouse.simulate(&json!({"op": "scan"})).unwrap();
            away["devices"][0]["online"] = json!(false);
            test.mouse
                .script(move |request| (request["op"] == "scan").then(|| Ok(away.clone())));
            test.sent();
            for _ in 0..3 {
                test.time.advance(5 * SECOND);
                test.settle();
            }
            assert!(window.awake().is_none() && test.mouse.count("scan") > 1);
            assert_eq!(
                (test.mouse.count("recover"), test.mouse.count("write")),
                (0, 0)
            );
            assert!(test.sent().is_empty() && !controller.session.running());

            test.mouse.script(|_| None);
            test.time.advance(30 * SECOND);
            test.settle();
            test.confirm_listening();
            assert_eq!(test.mouse.count("switch_host"), 1);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_computer_switch_without_the_integration_starts_nothing() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            window.request_host_switch(1);
            test.settle();
            assert_eq!(test.mouse.count("switch_host"), 1);
            assert!(window.suppresses(UNIT));
            assert!(!controller.requested() && !controller.reconnect_scheduled());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_cancelled_reconnect_ends_the_integration_and_is_not_repeated() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            let intent = test.files.join("integration.json");
            test.remember("dpi", 1600);
            test.listen();
            assert_eq!(read_integration_intent(&intent).as_deref(), Some(UNIT));
            test.stopped(None);
            window.observed_online.take();
            let gate = test.mouse.block("recover");
            assert!(controller.reconnect_now());
            pump(|| test.mouse.count("recover") == 1);
            window.cancel_hardware();
            drop(gate);
            test.settle();
            test.settle();
            test.time.advance(Duration::ZERO);
            test.settle();
            assert_eq!(
                (test.mouse.count("recover"), test.mouse.count("write")),
                (1, 0)
            );
            assert!(window.current().is_some() && !controller.requested());
            assert_eq!(read_integration_intent(&intent), None);
        });
    }
}

mod reconnecting {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn an_open_panel_offers_the_integration_only_while_it_is_off() {
        real(|test| {
            let mut buttons = Vec::<gtk::Button>::new();
            collect(test.window.shell.controls.upcast_ref(), &mut buttons);
            buttons.retain(|button| button.label().as_deref() == Some("Enable"));
            assert_eq!(buttons.len(), 7);
            let shown = || {
                let shown = |button: &gtk::Button| button.parent().unwrap().get_visible();
                let shown: Vec<_> = buttons.iter().map(shown).collect();
                assert!(shown.iter().all(|other| *other == shown[0]));
                shown[0]
            };
            assert!(shown() && buttons[0].get_sensitive());
            buttons[0].emit_clicked();
            assert!(!shown());
            test.confirm_listening();
            assert!(!shown());
            test.window.controller.disable();
            assert!(!shown());
            test.stopped(Some(true));
            assert!(shown() && buttons[0].get_sensitive());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_status_line_shows_the_result_of_an_unsuccessful_attempt() {
        real(|test| {
            let controller = &test.window.controller;
            test.listen();
            test.stopped(None);
            let mut asleep = test.mouse.simulate(&json!({"op": "scan"})).unwrap();
            asleep["devices"][0]["online"] = json!(false);
            test.mouse
                .script(move |request| (request["op"] == "scan").then(|| Ok(asleep.clone())));
            let attempt = || {
                assert!(controller.reconnect_now());
                test.settle();
            };
            attempt();
            assert!(test.status().starts_with("Mouse is asleep"));
            attempt();
            assert_eq!(test.status(), "Waiting for the mouse to wake up.");
            test.mouse.fail("scan", "scan failed");
            attempt();
            assert_eq!(controller.message(), "scan failed");
            assert_eq!(test.status(), "scan failed");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_reconnect_by_itself_keeps_an_unapplied_draft() {
        for draft in DRAFTS {
            real(move |test| {
                let (window, controller) = (&test.window, &test.window.controller);
                test.present_without_resync();
                test.listen();
                draft(test);
                let range = test.range("haptic-level");
                let typed = || {
                    let name = window.profile_name.borrow().clone().unwrap();
                    (test.range("haptic-level").text(), name.text())
                };
                let before = typed();
                test.mouse.set("dpi", json!(1600), None);
                test.stopped(None);

                let mouse = test.mouse.clone();
                let mut online = false;
                test.mouse.script(move |request| {
                    let mut request = request.clone();
                    if request["op"] != "scan" {
                        request["device_id"] = json!("demo");
                        return Some(mouse.simulate(&request));
                    }
                    let mut scan = mouse.simulate(&request).unwrap();
                    scan["devices"][0]["id"] = json!("moved");
                    scan["devices"][0]["online"] = json!(online);
                    online = true;
                    Some(Ok(scan))
                });
                assert!(controller.reconnect_now());
                test.settle();
                assert_eq!(
                    (test.range("haptic-level"), typed()),
                    (range.clone(), before.clone())
                );

                assert!(controller.reconnect_now());
                test.settle();
                test.confirm_listening();
                assert_eq!((test.range("haptic-level"), typed()), (range, before));
                assert_eq!(window.current().unwrap().unit.id, "moved");
                assert_eq!(window.selected_id().unwrap(), "moved");
                assert_eq!(test.setting("dpi").value, 1600);
                assert_eq!(selected(&test.dropdown("dpi", None)), Some(3));
                test.mouse.script(|_| None);
            });
        }
    }
}

mod recovery {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn only_the_user_recovers_from_an_unconfirmed_stop() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            test.listen();
            test.event(Event::Error {
                message: "Mouse identity is unavailable or changed".to_owned(),
                reason: None,
            });
            test.stopped(Some(false));
            assert!(window.integration_warning.is_revealed());
            window.recover_current(true, true);
            assert!(!window.busy.get() && test.status().contains("was not confirmed"));
            window.recover_current(false, false);
            test.settle();
            assert_eq!(test.mouse.count("recover"), 1);
            assert!(!window.integration_warning.is_revealed() && controller.error().is_none());
            assert_eq!(controller.message(), "Previous button behavior restored.");
            assert_eq!(test.status(), "Previous button behavior restored.");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn only_the_user_takes_the_buttons_back_from_another_application() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            test.listen();
            test.event(Event::Error {
                message: "Another application changed button reporting".to_owned(),
                reason: Some(Reason::OwnershipConflict),
            });
            test.stopped(Some(true));
            assert!(controller.reacquire_blocked() && window.integration_warning.is_revealed());
            window.navigate(Route::Point);
            assert!(window.integration_warning.is_revealed());
            window.recover_current(false, true);
            assert!(!window.busy.get() && test.status().starts_with("Another program"));
            window.recover_current(false, false);
            test.settle();
            assert_eq!(test.mouse.count("recover"), 1);
            assert!(!controller.reacquire_blocked());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_running_integration_has_to_be_disabled_first() {
        real(|test| {
            test.listen();
            test.window.recover_current(false, false);
            assert!(test.status().contains("Disable it before you recover"));
            test.window.set_status("Profile saved.");
            test.window.recover_current(false, true);
            assert_eq!(test.status(), "Profile saved.");
            assert_eq!(test.mouse.count("recover"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_replay_does_not_hide_the_recovery() {
        real(|test| {
            test.remember("dpi", 1600);
            test.mouse.fail("write", "dpi failed");
            test.window.recover_current(true, false);
            test.settle();
            let status = test.status();
            assert!(status.starts_with("Previous button behavior restored."));
            assert!(status.contains("not fully applied") && status.contains("dpi failed"));
            assert_eq!(test.window.controller.restoration_confirmed(), Some(true));
            assert_eq!(test.mouse.count("scan"), 2);
        });
    }
}

mod quiet_reads {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn a_battery_poll_keeps_the_controls_and_the_notice() {
        real(|test| {
            let window = &test.window;
            test.present_without_resync();
            test.mouse.forget();
            window.set_status("Profile saved.");
            let gate = test.mouse.block("battery");
            window.refresh_battery();
            window.refresh_battery();
            assert!(!window.busy.get() && window.shell.controls.is_sensitive());
            assert!(!window.cancel_device.get_visible() && !window.spinner.get_visible());
            assert_eq!(test.status(), "Profile saved.");
            test.change("dpi", 1600, None);
            assert!(window.busy.get() && test.mouse.count("write") == 0);
            drop(gate);
            test.settle();
            assert_eq!(
                (test.mouse.count("battery"), test.mouse.count("write")),
                (1, 1)
            );
            assert_eq!(test.setting("dpi").value, 1600);

            test.mouse.script(|_| {
                Some(Ok(
                    json!({"ok": true, "battery": "75%", "battery_percent": 75,
                    "battery_observed_at": 12345}),
                ))
            });
            window.set_status("Profile saved.");
            test.time.advance(30 * SECOND);
            test.settle();
            let battery = &window.current().unwrap().battery;
            assert_eq!(battery.battery_percent, Some(75.0));
            assert_eq!(battery.battery.as_deref(), Some("75%"));
            assert_eq!(test.status(), "Profile saved.");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_hidden_window_reads_the_battery_only_if_someone_needs_it() {
        real(|test| {
            let window = &test.window;
            let polls = |expected: usize| {
                for _ in 0..2 {
                    test.time.advance(30 * SECOND);
                    test.settle();
                }
                assert_eq!(test.mouse.count("battery"), 2 * expected);
                assert_eq!(window.battery_timer.is_set(), expected > 0);
                test.mouse.forget();
            };
            polls(0);
            test.remember("dpi", 1000);
            window.update_desktop_status();
            polls(1);
            let forget = |test: &Fixture| {
                let device = window.current().unwrap();
                let store = &test.window.backend.remembered;
                store.set_enabled(&device.unit, false).unwrap();
            };
            forget(test);
            polls(0);
            let observed = window.observed_online.take();
            window.update_desktop_status();
            assert!(window.battery_timer.is_set());
            window.observed_online.replace(observed);
            polls(0);

            test.listen();
            polls(0);
            test.save(|document| document.haptic_power_save = Some(true));
            window.update_desktop_status();
            polls(1);
            test.save(|document| document.haptic_power_save = None);
            polls(0);
            test.event(Event::Error {
                message: "Unexpected reply".to_owned(),
                reason: None,
            });
            pump(|| !window.controller.session.ready());
            assert!(window.controller.requested() && window.battery_timer.is_set());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn showing_the_window_reads_the_mouse_once_and_starts_the_polls() {
        real(|test| {
            let window = &test.window;
            window.update_current(|device| device.battery = Default::default());
            assert!(!window.battery_timer.is_set());
            window.widget.present();
            assert!(window.polling.get() && window.battery_timer.is_set());
            test.settle();
            assert_eq!(
                (test.mouse.count("scan"), test.mouse.count("battery")),
                (1, 0)
            );
            let battery = || window.current().unwrap().battery.battery_percent;
            assert_eq!(battery(), Some(80.0));

            test.range("haptic-level").delegate().unwrap().set_text("7");
            window.widget.set_visible(false);
            assert!(!window.battery_timer.is_set());
            window.update_current(|device| device.battery = Default::default());
            window.widget.present();
            test.settle();
            assert_eq!(
                (test.mouse.count("scan"), test.mouse.count("battery")),
                (1, 1)
            );
            assert_eq!(battery(), Some(80.0));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_battery_that_answers_again_after_a_failure_is_a_wake() {
        real(|test| {
            let poll = || {
                test.window.refresh_battery();
                test.settle();
            };
            poll();
            assert_eq!(test.mouse.count("scan"), 0);
            test.mouse.fail("battery", "asleep");
            poll();
            assert_eq!(
                test.window.current().unwrap().battery,
                crate::backend::Battery::default()
            );
            assert_eq!(test.mouse.count("scan"), 0);
            test.mouse.script(|_| None);
            poll();
            assert_eq!(test.mouse.count("scan"), 1);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_wake_seen_by_the_battery_waits_for_a_visible_draft() {
        for draft in DRAFTS {
            real(move |test| {
                let window = &test.window;
                test.present_without_resync();
                test.mouse.fail("battery", "asleep");
                window.refresh_battery();
                test.settle();
                test.mouse.script(|_| None);
                test.mouse.forget();
                draft(test);
                test.time.advance(30 * SECOND);
                test.settle();
                assert_eq!(
                    (test.mouse.count("battery"), test.mouse.count("scan")),
                    (1, 0)
                );
                assert_eq!(
                    window.current().unwrap().battery.battery_percent,
                    Some(80.0)
                );
                test.range("haptic-level").set_value(50.0);
                window.profile_name.borrow().clone().unwrap().set_text("");
                test.time.advance(30 * SECOND);
                test.settle();
                assert_eq!(test.mouse.count("scan"), 1);
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_focus_shows_changes_from_elsewhere_in_the_same_controls() {
        real(|test| {
            let window = &test.window;
            test.mouse.set("scroll-ratchet", json!(1), None);
            test.mouse.set("haptic-level", json!(0), None);
            test.mouse.set(MAPPINGS, json!(86), Some(83));
            let (wheel, level) = (
                test.dropdown("scroll-ratchet", None),
                test.range("haptic-level"),
            );
            window.resync_settings();
            assert!(!window.busy.get() && window.shell.controls.is_sensitive());
            test.settle();
            assert_eq!((selected(&wheel), level.value_as_int()), (Some(0), 0));
            assert_eq!(test.dropdown("scroll-ratchet", None), wheel);
            assert_eq!(selected(&test.dropdown(MAPPINGS, Some(83))), Some(2));
            assert_eq!(test.setting("scroll-ratchet").value, 1);
            assert_eq!(test.mouse.count("write"), 0);
            window.resync_settings();
            assert!(!window.polling.get());
            test.time.advance(10 * SECOND);
            window.resync_settings();
            assert!(window.polling.get());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_focus_never_replaces_a_draft_or_a_newer_change() {
        real(|test| {
            let window = &test.window;
            test.mouse.set("haptic-level", json!(0), None);
            let spin = test.range("haptic-level");
            let text = spin.delegate().unwrap();
            text.set_text("7");
            window.resync_settings();
            assert!(!window.polling.get());
            text.set_text("50");
            window.resync_settings();
            spin.set_value(70.0);
            test.settle();
            assert_eq!(spin.text(), "70");
            assert_eq!(test.setting("haptic-level").value, 50);
        });
        real(|test| {
            test.mouse.set("dpi", json!(400), None);
            test.window.resync_settings();
            test.change("dpi", 1600, None);
            test.settle();
            assert_eq!(test.setting("dpi").value, 1600);
        });
    }
}

mod wake {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn settings_lost_in_a_sleep_are_reapplied_once_and_listening_resumes() {
        real(|test| {
            let window = &test.window;
            test.remember("dpi", 1600);
            test.listen();
            test.wake();
            test.time.advance(SECOND);
            pump(|| window.pending_hardware.get().is_some());
            assert_eq!(test.sent(), ["stop"]);
            test.stopped(Some(true));
            test.settle();
            test.settle();
            assert_eq!(test.mouse.value("dpi"), 1600);
            assert_eq!(test.setting("dpi").value, 1600);
            assert!(test.status().starts_with("Remembered settings applied"));
            test.confirm_listening();
            assert!(!window.wake_timer.is_set() && !window.wake_replaying.get());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn without_a_lost_setting_the_buttons_keep_working() {
        real(|test| {
            test.remember("scroll-ratchet", 1);
            let dropdown = test.dropdown("dpi", None);
            test.listen();
            test.window.observed_online.take();
            test.wake();
            test.time.advance(SECOND);
            test.settle();
            test.window.refresh_battery();
            test.settle();
            assert_eq!(test.mouse.count("scan"), 1);
            assert!(test.sent().is_empty() && !test.window.wake_timer.is_set());
            assert_eq!(test.dropdown("dpi", None), dropdown);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_replay_waits_for_jobs_and_drafts_and_ends_with_the_integration() {
        let blockers: [fn(&Fixture); 5] = [
            |test| test.window.busy.set(true),
            |test| {
                let text = test.range("haptic-level").delegate().unwrap();
                text.set_text("7");
            },
            |test| {
                let entry = test.window.profile_name.borrow().clone().unwrap();
                entry.set_text("Wor");
            },
            |test| {
                test.edited();
            },
            |test| test.open_ring(),
        ];
        for block in blockers {
            real(move |test| {
                test.remember("dpi", 1600);
                test.present_without_resync();
                test.listen();
                test.wake();
                block(test);
                test.time.advance(3 * SECOND);
                assert!(test.window.wake_timer.is_set() && !test.window.polling.get());
                test.window.busy.set(false);
                test.window.controller.disable();
                test.time.advance(SECOND);
                assert!(!test.window.wake_timer.is_set() && !test.window.polling.get());
                assert_eq!(test.mouse.count("scan"), 0);
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_replay_waits_for_a_draft_typed_during_the_scan() {
        real(|test| {
            test.remember("dpi", 1600);
            test.present_without_resync();
            test.listen();
            test.wake();
            test.time.advance(SECOND);
            let spin = test.range("haptic-level");
            spin.delegate().unwrap().set_text("7");
            test.settle();
            assert!(test.sent().is_empty() && test.window.wake_timer.is_set());
            assert_eq!(test.range("haptic-level").text(), "7");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_draft_left_in_the_hidden_window_does_not_block_the_replay() {
        for draft in DRAFTS {
            real(move |test| {
                let window = &test.window;
                test.remember("dpi", 1600);
                test.present_without_resync();
                test.listen();
                draft(test);
                window.close_requested();
                assert!(!window.widget.is_visible());
                test.wake();
                test.time.advance(SECOND);
                pump(|| window.pending_hardware.get().is_some());
                assert_eq!(test.sent(), ["stop"]);
                test.stopped(Some(true));
                test.settle();
                assert_eq!(test.mouse.value("dpi"), 1600);
                assert!(!window.wake_timer.is_set());
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_cancelled_replay_is_not_repeated_by_the_reconnect() {
        for writing in [false, true] {
            real(move |test| {
                let window = &test.window;
                test.remember("dpi", 1600);
                test.listen();
                test.wake();
                let gate = test.mouse.block("write");
                test.time.advance(SECOND);
                pump(|| window.pending_hardware.get().is_some());
                if writing {
                    test.stopped(Some(true));
                    pump(|| test.mouse.count("write") == 1);
                }
                window.cancel_hardware();
                drop(gate);
                if !writing {
                    test.stopped(Some(true));
                }
                test.settle();
                test.settle();
                let writes = test.mouse.count("write");
                assert_eq!(writes, usize::from(writing));
                assert!(window.controller.reconnect_scheduled());
                test.time.advance(SECOND);
                test.settle();
                test.confirm_listening();
                assert_eq!(test.mouse.count("recover"), 1);
                assert_eq!(test.mouse.count("write"), writes);
                test.mouse.set("dpi", json!(1000), None);
                test.stopped(None);
                window.cancel_hardware();
                test.time.advance(SECOND);
                test.settle();
                assert!(test.mouse.count("write") > writes);
                assert_eq!(test.mouse.value("dpi"), 1600);
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_wake_replaces_the_offline_page() {
        for remember in [false, true] {
            real(move |test| {
                let window = &test.window;
                if remember {
                    test.remember("dpi", 1000);
                }
                test.listen();
                let mut scan = test.mouse.scan();
                scan.devices[0].unit.online = false;
                window.show(scan);
                assert!(window.setting_widgets.borrow().is_empty());
                test.wake();
                test.time.advance(SECOND);
                test.settle();
                assert!(window.awake().is_some() && !window.setting_widgets.borrow().is_empty());
                assert!(test.sent().is_empty() && !window.wake_timer.is_set());
            });
        }
    }
}

mod files {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn a_saved_preference_shows_the_file_and_keeps_what_others_wrote() {
        preview(|test| {
            let window = &test.window;
            let store = &window.controller.store;
            store
                .update(|document| {
                    document.background = Some(false);
                    Ok(())
                })
                .unwrap();
            window.save_local_preference(Preference::Appearance(Appearance::Light));
            assert!(!window.cancel_device.get_visible());
            window.cancel_hardware();
            test.settle();
            let config = window.controller.config().unwrap();
            assert_eq!(*config, test.document());
            assert_eq!(config.background, Some(false));
            assert_eq!(config.appearance, Some(Appearance::Light));
            assert!(window.widget.has_css_class("mx4-light"));
            assert_eq!(test.status(), "Setting saved.");
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_saved_preference_leaves_an_open_ring_alone() {
        preview(|test| {
            let controller = &test.window.controller;
            test.open_ring();
            test.window
                .save_local_preference(Preference::AdaptToApp(false));
            test.settle();
            assert_eq!(controller.config().unwrap().adapt_to_app, Some(false));
            assert!(controller.ring_visible());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_save_shows_the_file_as_it_is() {
        preview(|test| {
            let window = &test.window;
            test.break_saving();
            window.save_local_preference(Preference::HapticFeedback(false));
            test.settle();
            assert!(window.controller.config().unwrap().haptic_feedback);
            assert!(test.status().starts_with("Cannot save"));
            window.save_button_assignment(83, copy(), None);
            test.settle();
            assert!(test.status().starts_with("Cannot save"));
            assert_eq!(test.mouse.count("write"), 0);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_preference_changed_during_a_device_job_is_saved_after_it() {
        preview(|test| {
            let gate = test.mouse.block("write");
            test.change("dpi", 1600, None);
            let background = Preference::Background(false);
            test.window.save_local_preference(background);
            assert!(test.document().background.unwrap_or(true));
            drop(gate);
            pump(|| test.status() == "Setting saved.");
            assert_eq!(test.document().background, Some(false));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_save_that_ends_after_the_window_is_dropped() {
        preview(|test| {
            let window = &test.window;
            window.set_status("Before");
            window.save_local_preference(Preference::Background(false));
            window.close_requested();
            assert!(window.is_closed());
            let status = test.status();
            let done = Rc::new(Cell::new(false));
            window.worker.run(|| Ok(()), {
                let done = done.clone();
                move |_| done.set(true)
            });
            pump(|| done.get());
            assert_eq!(test.status(), status);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn an_assignment_reaches_the_running_listener() {
        real(|test| {
            test.listen();
            test.window.save_button_assignment(83, copy(), None);
            test.settle();
            assert_eq!(test.document().button_bindings[&83], "copy");
            assert_eq!(test.status(), "Action saved.");
            assert_eq!(test.sent(), ["configure"]);
            assert!(test.window.controller.session.running());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn menus_edit_the_shown_application_even_if_adapting_is_off() {
        preview(|test| {
            let window = &test.window;
            test.save(|document| {
                let app = "org.example.Editor";
                let profile = app_profile(document, app);
                let profiles = document.assignment_profiles.get_or_insert_default();
                profiles.insert("app".to_owned(), profile);
                let active = document.active_profiles.get_or_insert_default();
                active.insert(app.to_owned(), "app".to_owned());
                document.adapt_to_app = Some(false);
            });
            let mut choosers = Vec::new();
            collect(window.widget.upcast_ref(), &mut choosers);
            let chooser: gtk::DropDown = choosers
                .into_iter()
                .find(|menu| {
                    dropdown_strings(menu)
                        .first()
                        .is_some_and(|name| name == "General")
                })
                .unwrap();
            chooser.set_selected(1);
            window.navigate(Route::Buttons);
            let choose = |cid: u16, name: &str| {
                let menu = test.menus()[&cid].clone();
                let index = dropdown_strings(&menu).iter().position(|item| item == name);
                crate::widgets::select(&menu, index);
                test.settle();
            };
            let profile = || test.document().assignment_profiles.unwrap()["app"].clone();
            assert_eq!(test.menus().len(), 6);
            assert_eq!(selected(&test.menus()[&416]), Some(1));
            choose(416, "Copy");
            assert_eq!(test.document().ring_button, Some(416));
            assert_eq!(profile().ring_button, Some(None));
            assert_eq!(profile().button_bindings[&416], "copy");
            choose(83, "Show Actions Ring");
            assert_eq!(profile().ring_button, Some(Some(83)));
            assert_eq!(selected(&test.menus()[&83]), Some(1));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_refused_assignment_restores_its_menu() {
        preview(|test| {
            let window = &test.window;
            test.save(|document| {
                let mut profile = app_profile(document, "app.inactive");
                profile.button_bindings.insert(83, "copy".to_owned());
                let profiles = document.assignment_profiles.get_or_insert_default();
                profiles.insert("inactive".to_owned(), profile);
            });
            let before = test.document();
            window.navigate(Route::Buttons);
            window.select_target(Target::Button(83));
            test.menus()[&83].set_selected(1);
            test.settle();
            assert_eq!(test.document(), before);
            assert_eq!(selected(&test.menus()[&83]), Some(0));
            assert_eq!(window.selected_target(), Some(Target::Button(83)));
            assert!(test.status().contains("distinct"), "{}", test.status());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_mapping_first_clears_the_local_assignment_of_its_button() {
        preview(|test| {
            let store = test.window.controller.store.clone();
            assert_eq!(test.document().ring_button, Some(416));
            test.mouse.script(move |request| {
                if request["op"] == "write" {
                    assert_eq!(store.read().unwrap().ring_button, None);
                }
                None
            });
            test.change(MAPPINGS, 83, Some(416));
            test.settle();
            assert_eq!(test.setting(MAPPINGS).value["416"], 83);
            pump(|| {
                test.window
                    .controller
                    .config()
                    .unwrap()
                    .ring_button
                    .is_none()
            });

            test.window
                .save_button_assignment(416, ButtonAssignment::ShowRing, None);
            test.settle();
            test.change(MAPPINGS, 83, Some(416));
            test.settle();
            assert_eq!(test.mouse.count("write"), 2);
            assert_eq!(test.document().ring_button, None);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_mapping_is_not_written_if_the_assignment_cannot_be_cleared() {
        preview(|test| {
            let before = test.document();
            test.break_saving();
            test.change(MAPPINGS, 83, Some(416));
            test.settle();
            assert_eq!(test.mouse.count("write"), 0);
            assert_eq!(test.document(), before);
            assert!(test.status().contains("mouse function was not changed"));
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_failed_mapping_reports_the_cleared_assignment_too() {
        preview(|test| {
            test.mouse.fail("write", "readback missing");
            test.change(MAPPINGS, 83, Some(416));
            test.settle();
            assert_eq!(test.document().ring_button, None);
            assert_eq!(test.window.controller.config().unwrap().ring_button, None);
            assert_eq!(
                test.status(),
                "Action set to Default, but the mouse did not confirm its function: readback missing"
            );
        });
    }

    #[test]
    fn clearing_an_assignment_changes_only_its_application() {
        let mut document = mx4_core::config::default_config();
        let mut profile = app_profile(&document, "editor");
        profile.button_bindings.insert(83, "copy".to_owned());
        document.assignment_profiles = Some([("app".to_owned(), profile)].into_iter().collect());
        document.active_profiles = Some(
            [("editor".to_owned(), "app".to_owned())]
                .into_iter()
                .collect(),
        );
        let general = AssignmentTarget::App(None);
        set_button_assignment(&mut document, 83, copy(), general).unwrap();
        let clear = super::super::settings::clear_assignment;
        assert!(clear(&mut document, Some("editor"), 83).unwrap());
        assert!(!clear(&mut document, Some("editor"), 83).unwrap());
        assert_eq!(document.button_bindings[&83], "copy");
        assert!(clear(&mut document, Some("editor"), 416).unwrap());
        assert_eq!(document.ring_button, Some(416));
        assert!(clear(&mut document, None, 416).unwrap());
        assert_eq!(document.ring_button, None);
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_broken_document_keeps_the_mouse_usable_until_it_is_repaired() {
        let break_it = |setup: &Setup| {
            fs::write(&setup.desktop.path, "not <valid> & json").unwrap();
        };
        run(true, break_it, |test| {
            let (window, controller) = (&test.window, &test.window.controller);
            let path = controller.store.path.clone();
            assert!(window.current().is_some() && controller.config().is_none());
            assert!(window.integration_warning.is_revealed());
            let title = window.integration_warning.title();
            assert!(title.contains(path.to_str().unwrap()), "{title}");
            window.save_local_preference(Preference::Background(false));
            assert!(!window.busy.get() && test.status().contains("desktop.json"));
            window.save_button_assignment(83, copy(), None);
            assert!(!window.busy.get());
            assert_eq!(fs::read_to_string(&path).unwrap(), "not <valid> & json");

            fs::remove_file(&path).unwrap();
            controller
                .store
                .update(|document| {
                    document.appearance = Some(Appearance::Light);
                    Ok(())
                })
                .unwrap();
            window.reload();
            test.settle();
            assert!(controller.config().is_some());
            assert!(!window.integration_warning.is_revealed());
            assert!(window.widget.has_css_class("mx4-light"));
        });
    }
}

mod quitting {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn closing_hides_an_enabled_integration_and_quit_waits_for_the_buttons() {
        real(|test| {
            let (window, controller) = (&test.window, &test.window.controller);
            let application = window.widget.application().unwrap();
            let registered = || !application.windows().is_empty();
            window.widget.present();
            window.navigate(Route::Point);
            window.select_target(Target::Pointer);
            test.listen();
            let control = test.dropdown("dpi", None);
            assert_eq!(window.close_requested(), glib::Propagation::Stop);
            assert!(!window.widget.is_visible() && !window.is_closed() && registered());
            assert!(test.sent().is_empty() && controller.session.running());
            assert!(!window.widget.is_realized() && window.trim_timer.is_set());
            test.time.advance(TRIM_DELAY);
            assert!(window.trim_timer.is_set());
            test.time.advance(TRIM_DELAY);
            assert!(!window.trim_timer.is_set());
            window.close_requested();
            window.widget.present();
            assert!(window.widget.is_mapped() && !window.trim_timer.is_set());
            assert_eq!(window.selected_target(), Some(Target::Pointer));
            assert_eq!(test.dropdown("dpi", None), control);
            window.close_requested();

            window.request_quit(false);
            assert_eq!(test.sent(), ["stop"]);
            assert!(window.is_quitting() && !window.is_closed() && registered());
            assert!(!window.widget.is_sensitive());
            let job = || Job::device("Requested while quitting");
            assert!(!window.job(job(), || Ok(()), |_, _| {}));
            window.hardware_job(job(), || Ok(()), |_, _| {}, |_| {});
            assert!(window.pending_hardware.get().is_none());
            assert_eq!(window.close_requested(), glib::Propagation::Stop);
            window.request_quit(false);
            assert!(test.sent().is_empty());
            test.event(Event::Stopped {
                restored: Some(true),
            });
            pump(|| window.is_closed());
            assert!(!controller.requested() && !registered());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn closing_quits_without_an_integration_or_if_it_may_not_stay() {
        real(|test| {
            let application = test.window.widget.application().unwrap();
            assert_eq!(test.window.close_requested(), glib::Propagation::Stop);
            assert!(test.window.is_closed() && application.windows().is_empty());
        });
        real(|test| {
            test.save(|document| document.background = Some(false));
            test.listen();
            test.window.close_requested();
            assert!(test.window.is_quitting() && !test.window.is_closed());
            assert_eq!(test.sent(), ["stop"]);
        });
    }

    fn click(root: &impl IsA<gtk::Widget>, name: &str) {
        let mut buttons = Vec::<gtk::Button>::new();
        collect(root.upcast_ref(), &mut buttons);
        let button = buttons
            .iter()
            .find(|button| button.label().is_some_and(|label| label == name));
        button.unwrap_or_else(|| panic!("{name}")).emit_clicked();
    }

    #[test]
    #[ignore = "needs a display"]
    fn unsaved_changes_are_asked_about_and_keeping_them_ends_the_quit() {
        preview(|test| {
            let window = &test.window;
            let editor = test.edited();
            window.request_quit(false);
            window.request_quit(false);
            let question = editor.close_question().unwrap();
            pump_dialog(&question);
            click(&question, "Keep editing");
            assert!(editor.dirty() && editor.visible() && !window.is_quitting());
            pump(|| editor.widget.visible_dialog().is_none());
            editor.close();
            let question = editor.close_question().unwrap();
            pump_dialog(&question);
            click(&question, "Discard changes");
            pump(|| !editor.visible());
            assert!(!window.is_quitting());

            let editor = test.edited();
            window.request_quit(false);
            let question = editor.close_question().unwrap();
            pump_dialog(&question);
            click(&question, "Discard changes");
            pump(|| window.is_closed());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_signal_quits_without_a_question() {
        preview(|test| {
            let editor = test.edited();
            test.window.request_quit(true);
            assert!(test.window.is_closed() && editor.close_question().is_none());
            assert!(!editor.visible());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_quit_waits_until_the_editor_has_saved() {
        preview(|test| {
            let editor = test.edited();
            let before = test.document();
            click(&editor.widget, "Save changes");
            assert!(editor.saving());
            test.window.request_quit(false);
            assert!(!test.window.is_quitting() && editor.visible());
            test.time.advance(Duration::from_millis(100));
            assert!(!test.window.is_quitting());
            pump(|| !editor.saving());
            assert_ne!(test.document(), before);
            test.time.advance(Duration::from_millis(100));
            assert!(test.window.is_closed());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_device_job_disables_the_integration_switch_of_the_editor() {
        real(|test| {
            let editor = test.edited();
            let enable = || {
                let mut buttons = Vec::<gtk::Button>::new();
                collect(editor.widget.upcast_ref(), &mut buttons);
                let named =
                    |button: &gtk::Button| button.label().is_some_and(|name| name == "Enable");
                buttons.into_iter().find(named).unwrap().is_sensitive()
            };
            assert!(enable());
            test.change("dpi", 1600, None);
            assert!(!enable());
            test.settle();
            assert!(enable());
        });
    }
}

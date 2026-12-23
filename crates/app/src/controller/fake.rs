use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use gtk::glib;
use mx4_core::config::{Config, DesktopConfigStore, LocalStep};
use mx4_core::execute::Direction;
use mx4_core::execute::Executor;

use super::{Controller, EditorPage, Host, Message, Parts, Reconnected, RingView};
use crate::backend::{Backend, Device, Scan};
use crate::background::Worker;
use crate::device_process::DeviceProcess;
use crate::ring::RingCallbacks;
use crate::setup::Setup;
use crate::testing::{FakeNiri, main_loop};
use crate::timer::virtual_time::VirtualTime;

type Work = Box<dyn FnOnce() -> Result<Reconnected> + Send>;
type Done = Box<dyn FnOnce(Result<Reconnected>)>;

pub struct Fixture<'a> {
    pub controller: Rc<Controller>,
    pub host: Rc<FakeHost>,
    pub ring: Rc<FakeRing>,
    pub process: Arc<DeviceProcess>,
    pub niri: FakeNiri,
    pub launched: Arc<Mutex<Vec<String>>>,
    pub time: VirtualTime,
    context: &'a glib::MainContext,
}

impl Fixture<'_> {
    #[track_caller]
    pub fn settle(&self, condition: impl Fn() -> bool) {
        let started = std::time::Instant::now();
        while !condition() {
            assert!(started.elapsed().as_secs() < 10, "The condition timed out");
            if !self.context.iteration(false) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

pub fn fixture(test: impl FnOnce(&Fixture)) {
    fixture_with(|_| {}, test);
}

pub fn fixture_with(prepare: fn(&mut Executor), test: impl FnOnce(&Fixture)) {
    main_loop(|context| {
        let time = VirtualTime::new();
        let setup = Setup::demo().unwrap();
        let directory = setup.directory.as_ref().unwrap().path().to_owned();
        let niri = FakeNiri::new(&directory, &[(7, "editor"), (8, "browser")]);
        let launched = Arc::new(Mutex::new(Vec::new()));
        let mut executor = Executor::new({
            let launched = launched.clone();
            move |id| {
                launched.lock().unwrap().push(id.to_owned());
                Ok(())
            }
        });
        executor.niri = niri.niri.clone();
        prepare(&mut executor);
        let mailbox = setup.mailbox.clone();
        let process = Arc::new(DeviceProcess::recorder(move |message| {
            mailbox.push(Message::Device(message));
        }));
        let mut device = setup.backend.scan().unwrap().devices.remove(0);
        device.unit.id = "mouse".to_owned();
        device.unit.stable_id = Some("unit:a1b2c3d4".to_owned());
        let ring = Rc::new(FakeRing::default());
        let host = Rc::new(FakeHost {
            backend: RefCell::new(setup.backend.clone()),
            current: RefCell::new(Some(Arc::new(device))),
            ring: ring.clone(),
            busy: Cell::default(),
            job: RefCell::default(),
            shown: RefCell::default(),
            calls: RefCell::default(),
            status: RefCell::default(),
        });
        let weak: Weak<FakeHost> = Rc::downgrade(&host);
        let controller = Controller::new(
            weak,
            Parts {
                demo: false,
                store: DesktopConfigStore::new(&setup.desktop.path),
                intent: setup.intent.clone(),
                process: process.clone(),
                mailbox: setup.mailbox.clone(),
                executor: Arc::new(executor),
                worker: Worker::new().unwrap(),
            },
        );
        test(&Fixture {
            controller,
            host,
            ring,
            process,
            niri,
            launched,
            time,
            context,
        });
    });
}

pub struct FakeHost {
    pub backend: RefCell<Backend>,
    pub current: RefCell<Option<Arc<Device>>>,
    pub ring: Rc<FakeRing>,
    pub busy: Cell<bool>,
    job: RefCell<Option<(Work, Done)>>,
    pub shown: RefCell<Option<Scan>>,
    pub calls: RefCell<Vec<&'static str>>,
    pub status: RefCell<Option<Box<dyn Fn()>>>,
}

impl FakeHost {
    pub fn has_job(&self) -> bool {
        self.job.borrow().is_some()
    }

    pub fn run_job(&self) {
        let (work, done) = self.job.take().expect("a waiting job");
        let result = work();
        self.busy.set(false);
        done(result);
    }

    fn call(&self, name: &'static str) {
        self.calls.borrow_mut().push(name);
    }
}

impl Host for FakeHost {
    fn busy(&self) -> bool {
        self.busy.get()
    }

    fn current(&self) -> Option<Arc<Device>> {
        self.current.borrow().clone()
    }

    fn backend(&self) -> Backend {
        self.backend.borrow().clone()
    }

    fn reconnect_job(&self, work: Work, done: Done) {
        assert!(!self.busy.replace(true), "one job at a time");
        self.job.replace(Some((work, done)));
    }

    fn show_scan(&self, scan: Scan, selected: Option<&str>) {
        let device = selected.and_then(|id| scan.devices.iter().find(|item| item.unit.id == id));
        self.current.replace(device.cloned().map(Arc::new));
        self.shown.replace(Some(scan));
        self.call("show_scan");
    }

    fn shows(&self, scan: &Scan) -> bool {
        self.shown.borrow().as_ref() == Some(scan)
    }

    fn settings_replayed(&self, _: &Device) {
        self.call("settings_replayed");
    }

    fn allow_replay(&self) {
        self.call("allow_replay");
    }

    fn replay_after_wake(&self) {
        self.call("replay_after_wake");
    }

    fn update_desktop_status(&self) {
        if let Some(status) = &*self.status.borrow() {
            status();
        }
    }

    fn request_refused(&self) {
        self.call("request_refused");
    }

    fn desktop_config_changed(&self) {
        self.call("desktop_config_changed");
    }

    fn local_assignment_cleared(&self) {
        self.call("local_assignment_cleared");
    }

    fn create_ring(&self, callbacks: RingCallbacks) -> Rc<dyn RingView> {
        self.ring.callbacks.replace(Some(callbacks));
        self.ring.clone()
    }

    fn show_utility(&self, operation: &LocalStep) -> Result<()> {
        ensure!(!matches!(operation, LocalStep::TapTempo), "No display");
        self.call("show_utility");
        Ok(())
    }

    fn open_editor(&self, _: Option<u16>, _: EditorPage) -> Result<()> {
        self.call("open_editor");
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeRing {
    pub visible: Cell<bool>,
    pub preview: Cell<bool>,
    pub yielded: Cell<bool>,
    pub config: RefCell<Option<Config>>,
    callbacks: RefCell<Option<RingCallbacks>>,
}

impl FakeRing {
    pub fn choose(&self, action_id: &str) {
        self.visible.set(false);
        let callbacks = self.callbacks.borrow();
        (callbacks.as_ref().expect("a created ring").selected)(action_id);
    }

    pub fn hover(&self) {
        (self
            .callbacks
            .borrow()
            .as_ref()
            .expect("a created ring")
            .hovered)();
    }

    pub fn adjust(&self, action_id: &str, direction: Direction) -> bool {
        let callbacks = self.callbacks.borrow();
        (callbacks.as_ref().expect("a created ring").adjusted)(action_id, direction)
    }
}

impl RingView for FakeRing {
    fn show(&self, config: &Config, preview: bool) -> Result<()> {
        self.config.replace(Some(config.clone()));
        self.preview.set(preview);
        self.visible.set(true);
        self.yielded.set(false);
        Ok(())
    }

    fn visible(&self) -> bool {
        self.visible.get()
    }

    fn preview(&self) -> bool {
        self.preview.get()
    }

    fn dismiss(&self) {
        if self.visible.replace(false)
            && let Some(callbacks) = &*self.callbacks.borrow()
        {
            (callbacks.dismissed)();
        }
    }

    fn hide(&self) {
        self.visible.set(false);
    }

    fn yield_keyboard(&self) {
        self.yielded.set(true);
    }

    fn resume_keyboard(&self) {
        self.yielded.set(false);
    }

    fn overlay_supported(&self) -> bool {
        true
    }
}

mod tests {
    use super::*;

    #[test]
    fn a_controller_needs_no_display_and_leaves_nothing_behind() {
        let mut weak = Weak::new();
        fixture(|test| {
            assert!(test.controller.config().is_some() && !test.controller.integration_active());
            assert_eq!(
                test.host.current().unwrap().identity(),
                Some("unit:a1b2c3d4")
            );
            weak = Rc::downgrade(&test.controller);
        });
        assert!(weak.upgrade().is_none());
    }
}

use std::sync::{Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::bail;
use mx4_core::config::{Action, Adjustment, HapticSource, Profile, Step, default_config};
use mx4_core::execute::Direction;
use mx4_core::niri::Niri;
use mx4_core::profiles::read_integration_intent;
use serde_json::{Value, json};

use super::fake::{Fixture, fixture, fixture_with};
use super::integration::Waiter;
use super::*;
use crate::background::Flag;
use crate::device_process::{Event, Reason};

const MOUSE: &str = "unit:a1b2c3d4";
const PANEL: u16 = 416;
const BACK: u16 = 83;
const FORWARD: u16 = 86;
const MIDDLE: u16 = 82;
const SECOND: Duration = Duration::from_secs(1);
const UNMAP: Duration = Duration::from_millis(80);

fn launch(id: &str) -> Step {
    Step::Application {
        desktop_id: format!("{id}.desktop"),
    }
}

fn slow(id: &str) -> Vec<Step> {
    vec![
        Step::Delay {
            milliseconds: 20_000,
        },
        launch(id),
    ]
}

fn profile(app_id: &str, config: &Config, bindings: &[(u16, &str)]) -> Profile {
    Profile {
        label: app_id.to_owned(),
        app_id: app_id.to_owned(),
        ring: config.ring.clone(),
        button_bindings: bindings
            .iter()
            .map(|(cid, action)| (*cid, (*action).to_owned()))
            .collect(),
        ring_groups: None,
        ring_button: None,
        thumb_wheel: None,
    }
}

fn document() -> Config {
    let mut config = default_config();
    for (id, action) in &mut config.actions {
        action.steps = vec![launch(id)];
    }
    config.actions["copy"].adjustment = Some(Adjustment {
        increase: vec![launch("up")],
        decrease: vec![launch("down")],
    });
    config.actions["undo"].adjustment = Some(Adjustment {
        increase: slow("up"),
        decrease: slow("down"),
    });
    config.assignment_profiles = Some(
        [
            ("general", profile("*", &config, &[(MIDDLE, "copy")])),
            ("editor", profile("editor", &config, &[(BACK, "paste")])),
        ]
        .map(|(id, profile)| (id.to_owned(), profile))
        .into_iter()
        .collect(),
    );
    config.active_profiles = Some(
        [("*", "general"), ("editor", "editor")]
            .map(|(app, id)| (app.to_owned(), id.to_owned()))
            .into_iter()
            .collect(),
    );
    config
}

fn window(window_id: u64, app_id: &str) -> FocusedWindow {
    FocusedWindow {
        window_id,
        app_id: app_id.to_owned(),
    }
}

fn press(control: u16) -> Event {
    Event::Button {
        control,
        pressed: true,
        cancelled: false,
    }
}

fn release(control: u16) -> Event {
    Event::Button {
        control,
        pressed: false,
        cancelled: false,
    }
}

fn failure(reason: Option<Reason>) -> Event {
    Event::Error {
        message: "Mouse disconnected".to_owned(),
        reason,
    }
}

const STOPPED: Event = Event::Stopped {
    restored: Some(true),
};

impl Fixture<'_> {
    fn save(&self, config: &Config) {
        self.controller.store.save(config).unwrap();
    }

    fn edit(&self, change: impl FnOnce(&mut Config)) {
        let edited = self.controller.store.update(|config| {
            change(config);
            Ok(())
        });
        edited.unwrap();
    }

    fn event(&self, event: Event) {
        self.session_event(self.controller.session.id(), event);
    }

    fn session_event(&self, session: u64, event: Event) {
        let message = DeviceMessage::Event { session, event };
        self.controller.receive(Message::Device(message));
    }

    fn focus(&self, event: ContextEvent) {
        let token = self.controller.focus.token.get();
        self.controller.receive(Message::Focus { token, event });
    }

    fn focus_on(&self, id: u64, app_id: &str) {
        self.niri.focus(Some(id));
        self.focus(ContextEvent::Focus(Some(window(id, app_id))));
    }

    fn confirm(&self) {
        let id = self.controller.focus.pending.borrow().as_ref().unwrap().0;
        self.event(Event::Configured { config_id: id });
    }

    #[track_caller]
    fn finish_work(&self) {
        let done = Rc::new(Cell::new(false));
        let set = done.clone();
        self.controller
            .worker
            .run(|| Ok(()), move |_| set.set(true));
        self.settle(|| done.get());
    }

    #[track_caller]
    fn listen(&self) {
        self.controller.start(false);
        self.settle(|| self.controller.session.running());
        self.event(Event::Ready);
        self.settle(|| self.controller.focus.available.get() == Some(true));
        assert!(self.controller.session.ready() && self.controller.assignments_current());
        self.process.sent();
    }

    #[track_caller]
    fn show_ring(&self) {
        self.controller.open_ring(false, false);
        self.settle(|| self.ring.visible());
    }

    fn launched(&self) -> Vec<String> {
        let launched = std::mem::take(&mut *self.launched.lock().unwrap());
        launched
            .iter()
            .map(|id| id.trim_end_matches(".desktop").to_owned())
            .collect()
    }

    fn sent(&self) -> Vec<String> {
        let describe = |request: Value| match (&request["op"], request.get("controls")) {
            (Value::String(op), Some(controls)) => format!("{op} {controls}"),
            (Value::String(op), None) => op.clone(),
            _ => panic!("no operation: {request}"),
        };
        self.process.sent().into_iter().map(describe).collect()
    }

    fn watch<T: 'static>(&self, read: fn(&Controller) -> T) -> Rc<RefCell<Vec<T>>> {
        let seen = Rc::<RefCell<Vec<T>>>::default();
        let (controller, log) = (Rc::downgrade(&self.controller), seen.clone());
        self.host.status.replace(Some(Box::new(move || {
            log.borrow_mut().push(read(&controller.upgrade().unwrap()));
        })));
        seen
    }

    fn called(&self, name: &str) -> usize {
        let calls = self.host.calls.borrow();
        calls.iter().filter(|call| **call == name).count()
    }

    fn intent(&self) -> Option<String> {
        read_integration_intent(&self.controller.intent_path)
    }

    #[track_caller]
    fn reconnects_after(&self, delay: Duration) {
        let moment = Duration::from_millis(1);
        self.time.advance(delay - moment);
        assert!(!self.host.has_job(), "earlier than after {delay:?}");
        self.time.advance(moment);
        assert!(self.host.has_job(), "not after {delay:?}");
    }

    #[track_caller]
    fn never_reconnects(&self) {
        self.time.advance(100 * SECOND);
        assert!(!self.host.has_job() && !self.controller.reconnect_scheduled());
    }

    fn change_device(&self, change: impl FnOnce(&mut Device)) {
        let mut device = Device::clone(&self.host.current().unwrap());
        change(&mut device);
        self.host.current.replace(Some(Arc::new(device)));
    }

    fn mouse(&self, connection: &str) -> Arc<Mouse> {
        let backend = self.host.backend();
        let mut scan = backend.request(json!({"op": "scan"})).unwrap();
        scan["devices"][0]["id"] = connection.into();
        scan["devices"][0]["stable_id"] = MOUSE.into();
        let mouse = Arc::new(Mouse {
            scan: Mutex::new(scan),
            operations: Mutex::default(),
            broken: Mutex::default(),
            cancel: Mutex::default(),
        });
        let answering = mouse.clone();
        self.host
            .backend
            .replace(backend.scripted(move |request| answering.answer(request)));
        mouse
    }
}

struct Mouse {
    scan: Mutex<Value>,
    operations: Mutex<Vec<String>>,
    broken: Mutex<Option<&'static str>>,
    cancel: Mutex<Option<(&'static str, Flag)>>,
}

impl Mouse {
    fn answer(&self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().unwrap();
        self.operations.lock().unwrap().push(op.to_owned());
        if let Some((_, intent)) = self.cancel.lock().unwrap().take_if(|(at, _)| *at == op) {
            intent.set();
        }
        if *self.broken.lock().unwrap() == Some(op) {
            bail!("{op} failed");
        }
        let mut scan = self.scan.lock().unwrap();
        if op == "scan" {
            return Ok(scan.clone());
        }
        assert_eq!(request["device_id"], scan["devices"][0]["id"]);
        assert_eq!(request["expected_stable_id"], MOUSE);
        match op {
            "recover" => Ok(json!({"ok": true, "restored": true})),
            "write" => {
                let settings = scan["devices"][0]["settings"].as_array_mut().unwrap();
                let name = &request["setting"];
                let setting = settings.iter_mut().find(|setting| setting["name"] == *name);
                setting.unwrap()["value"] = request["value"].clone();
                Ok(json!({"ok": true, "value": request["value"]}))
            }
            _ => bail!("Unexpected {op}"),
        }
    }

    fn operations(&self) -> Vec<String> {
        std::mem::take(&mut self.operations.lock().unwrap())
    }

    fn replace(&self, devices: &[&str]) {
        let mut scan = self.scan.lock().unwrap();
        let device = scan["devices"][0].clone();
        scan["devices"] = devices
            .iter()
            .map(|stable_id| {
                let mut device = device.clone();
                device["stable_id"] = (*stable_id).into();
                device
            })
            .collect();
    }
}

fn configured(test: impl FnOnce(&Fixture)) {
    fixture(|fixture| {
        fixture.save(&document());
        fixture.controller.reload_config();
        test(fixture);
    });
}

fn listening(test: impl FnOnce(&Fixture)) {
    configured(|fixture| {
        fixture.listen();
        test(fixture);
    });
}

#[test]
fn one_press_opens_a_latched_ring_and_the_next_closes_it() {
    listening(|test| {
        test.event(press(PANEL));
        test.event(release(PANEL));
        test.settle(|| test.ring.visible());
        assert_eq!(
            test.controller.invocation().unwrap().config.ring_button,
            Some(PANEL)
        );
        test.event(press(PANEL));
        assert!(!test.ring.visible());
        test.event(press(PANEL));
        test.event(release(PANEL));
        test.finish_work();
        assert!(!test.ring.visible() && !test.controller.ring_in_use());

        test.event(press(PANEL));
        test.settle(|| test.ring.visible());
        test.event(press(PANEL));
        test.event(release(PANEL));
        assert!(test.ring.visible() && test.controller.ring.held_button.get().is_none());
        assert!(test.launched().is_empty() && test.sent().is_empty());
    });
}

#[test]
fn a_second_press_cancels_a_ring_that_is_still_opening() {
    listening(|test| {
        test.event(press(PANEL));
        test.event(release(PANEL));
        test.event(press(PANEL));
        assert!(!test.controller.ring.opening.get());
        test.finish_work();
        assert!(!test.ring.visible());
    });
}

#[test]
fn everything_that_ends_the_input_closes_the_ring_and_drops_its_choice() {
    type End = fn(&Fixture);
    let ends: [(&str, End); 8] = [
        ("cancelled", |test| {
            test.event(Event::Button {
                control: PANEL,
                pressed: false,
                cancelled: true,
            })
        }),
        ("error", |test| test.event(failure(None))),
        ("stopped", |test| test.event(STOPPED)),
        ("stop", |test| test.controller.stop(false)),
        ("pause", |test| test.controller.stop(true)),
        ("reload", |test| test.controller.reload_config()),
        ("editor", |test| {
            test.controller.configure(None, EditorPage::Ring)
        }),
        ("close", |test| test.controller.close()),
    ];
    for (name, end) in ends {
        listening(|test| {
            test.event(press(PANEL));
            if name != "reload" {
                end(test);
                test.finish_work();
                assert!(!test.ring.visible(), "{name} while opening");
                assert!(test.controller.ring.held_button.get().is_none(), "{name}");
            }
        });
        listening(|test| {
            test.show_ring();
            end(test);
            assert!(!test.ring.visible(), "{name} while open");
        });
        listening(|test| {
            test.show_ring();
            test.ring.choose("copy");
            end(test);
            test.time.advance(UNMAP);
            test.finish_work();
            assert!(test.launched().is_empty(), "{name} after a choice");
            assert!(!test.controller.ring_in_use(), "{name}");
        });
    }
}

#[test]
fn events_of_an_earlier_session_change_nothing() {
    listening(|test| {
        let session = test.controller.session.id();
        test.session_event(session - 1, press(PANEL));
        test.session_event(session - 1, failure(None));
        assert!(!test.controller.ring.opening.get() && test.controller.error().is_none());
        for control in [0, 1000] {
            test.event(press(control));
        }
        test.finish_work();
        assert!(test.launched().is_empty());
    });
}

#[test]
fn a_choice_acts_on_the_window_and_the_document_of_the_open_ring() {
    listening(|test| {
        test.show_ring();
        assert_eq!(
            test.ring.config.borrow().as_ref().unwrap().button_bindings[&BACK],
            "paste"
        );
        test.ring.choose("copy");
        test.edit(|config| config.actions["copy"].steps = vec![launch("edited")]);
        test.controller.reconcile_config();
        test.focus_on(8, "browser");
        test.time.advance(UNMAP - Duration::from_millis(1));
        assert!(!test.controller.action_busy());
        test.time.advance(Duration::from_millis(1));
        test.settle(|| !test.controller.ring_in_use());
        assert_eq!(test.launched(), ["copy"]);
        assert_eq!(test.niri.actions(), [json!({"FocusWindow": {"id": 7}})]);
    });
}

#[test]
fn a_ring_opened_right_after_a_choice_replaces_it() {
    configured(|test| {
        test.show_ring();
        test.ring.choose("copy");
        test.time.advance(UNMAP / 2);
        test.controller.open_ring(false, false);
        assert!(test.controller.ring.selection.borrow().is_none());
        test.settle(|| test.ring.visible());
        test.ring.choose("paste");
        test.time.advance(UNMAP / 2);
        assert!(
            !test.controller.action_busy(),
            "this was the time of the first"
        );
        test.time.advance(UNMAP / 2);
        test.settle(|| !test.controller.ring_in_use());
        assert_eq!(test.launched(), ["paste"]);
    });
}

#[test]
fn a_choice_from_a_changed_definition_does_not_advance_the_toggle() {
    configured(|test| {
        let original = Action {
            toggle_steps: Some(vec![vec![launch("second")]]),
            steps: vec![launch("first")],
            ..document().actions["copy"].clone()
        };
        test.edit(|config| config.actions["copy"] = original.clone());
        test.show_ring();
        test.edit(|config| config.actions["copy"].label = "Changed".to_owned());
        test.controller.reconcile_config();
        test.edit(|config| config.actions["copy"] = original.clone());
        test.controller.reconcile_config();
        for expected in ["first", "first", "second", "first"] {
            if !test.ring.visible() {
                test.show_ring();
            }
            test.ring.choose("copy");
            test.time.advance(UNMAP);
            test.settle(|| !test.controller.ring_in_use());
            assert_eq!(test.launched(), [expected]);
        }
        let dispatch = test.controller.running.dispatch.flag();
        test.edit(|config| config.actions["copy"].label = "Changed".to_owned());
        test.controller.reconcile_config();
        assert!(!dispatch.is_set());
        test.show_ring();
        test.ring.choose("copy");
        test.time.advance(UNMAP);
        test.settle(|| !test.controller.ring_in_use());
        assert_eq!(test.launched(), ["first"]);
    });
}

#[test]
fn a_ring_without_integration_watches_the_focus_itself() {
    configured(|test| {
        test.show_ring();
        assert!(test.controller.ring.observer.borrow().is_some());
        let first = test.controller.ring.focus_lost.borrow().clone();
        let token = test.controller.ring.observer_token.get();
        test.ring.dismiss();
        assert!(test.controller.ring.observer.borrow().is_none());

        test.show_ring();
        first.set();
        test.controller.receive(Message::RingFocus { token });
        assert!(test.ring.visible(), "an event for the first ring");
        test.niri.focus(None);
        test.niri.focus(Some(7));
        test.niri.focus(Some(8));
        test.settle(|| !test.ring.visible());
        assert!(test.controller.ring_focus_lost());
    });
    listening(|test| {
        test.show_ring();
        assert!(test.controller.ring.observer.borrow().is_none());
        test.ring.dismiss();
        test.focus(ContextEvent::Unavailable);
        test.show_ring();
        assert!(test.controller.ring.observer.borrow().is_some());
    });
}

#[test]
fn any_other_window_closes_the_ring_and_no_window_does_not() {
    listening(|test| {
        test.show_ring();
        test.focus(ContextEvent::Focus(None));
        test.focus(ContextEvent::Focus(Some(window(7, "editor"))));
        assert!(test.ring.visible());
        let settings = window(99, "io.github.mx4linux.Control");
        test.focus(ContextEvent::Focus(Some(settings.clone())));
        assert!(!test.ring.visible());
        assert_eq!(*test.controller.focus.context.borrow(), Some(settings));
    });
}

#[test]
fn a_window_that_closed_under_the_ring_no_longer_decides_the_assignments() {
    listening(|test| {
        test.focus_on(7, "editor");
        let editor = Some(window(7, "editor"));
        for returns in [true, false] {
            test.show_ring();
            test.focus(ContextEvent::Focus(None));
            test.controller.dismiss_ring();
            test.controller.dismissed();
            assert_eq!(*test.controller.focus.context.borrow(), editor);
            if returns {
                test.focus(ContextEvent::Focus(editor.clone()));
            }
            test.time.advance(Duration::from_secs(1));
            let expected = editor.clone().filter(|_| returns);
            assert_eq!(*test.controller.focus.context.borrow(), expected);
        }
    });
}

#[test]
fn a_button_types_nothing_into_the_open_ring() {
    configured(|test| {
        test.edit(|config| {
            let profiles = config.assignment_profiles.as_mut().unwrap();
            let bindings = &mut profiles["general"].button_bindings;
            bindings.insert(BACK, "undo".to_owned());
            config.actions["undo"].steps = vec![Step::Text {
                text: "1".to_owned(),
            }];
        });
        test.controller.reload_config();
        test.niri.focus(None);
        test.listen();
        test.show_ring();
        test.event(press(BACK));
        assert!(test.controller.message().contains("Close the Actions Ring"));
        assert!(!test.controller.action_busy() && test.ring.visible());
        test.event(press(MIDDLE));
        test.settle(|| !test.controller.action_busy());
        assert_eq!(test.launched(), ["copy"]);
    });
}

fn two_applications(trigger: Option<u16>) -> Config {
    let mut config = document();
    let mut a = profile("editor", &config, &[]);
    let mut b = profile("browser", &config, &[]);
    a.ring_button = Some(Some(PANEL));
    b.ring_button = Some(trigger);
    b.ring.reverse();
    if trigger != Some(PANEL) {
        b.button_bindings.insert(PANEL, "copy".to_owned());
    }
    config.assignment_profiles = Some(
        [("a".to_owned(), a), ("b".to_owned(), b)]
            .into_iter()
            .collect(),
    );
    config.active_profiles = Some(
        [("editor", "a"), ("browser", "b")]
            .map(|(app, id)| (app.to_owned(), id.to_owned()))
            .into_iter()
            .collect(),
    );
    config
}

#[test]
fn the_ring_belongs_to_the_window_that_has_the_focus_when_it_opens() {
    for trigger in [Some(PANEL), None, Some(BACK)] {
        fixture(|test| {
            let document = two_applications(trigger);
            test.save(&document);
            test.listen();
            test.controller.focus.observer.take();
            test.niri.focus(Some(8));
            test.event(press(PANEL));
            test.finish_work();
            let context = test.controller.focus.context.borrow().clone();
            assert_eq!(context, Some(window(8, "browser")));
            assert!(test.controller.requested());
            assert_eq!(test.ring.visible(), trigger == Some(PANEL), "{trigger:?}");
            if trigger == Some(PANEL) {
                assert!(test.sent().is_empty() && test.controller.assignments_current());
                let reversed: Vec<_> = document.ring.iter().rev().cloned().collect();
                assert_eq!(test.ring.config.borrow().as_ref().unwrap().ring, reversed);
            } else {
                assert_eq!(test.sent().len(), 1);
                assert!(test.controller.message().contains("assignments changed"));
                test.event(release(PANEL));
                assert!(test.controller.ring.held_button.get().is_none());
                test.confirm();
                test.finish_work();
                assert!(test.launched().is_empty());
            }
        });
    }
}

#[test]
fn a_newer_focus_event_wins_over_the_query_of_an_opening_ring() {
    for from_button in [true, false] {
        for confirmed in [true, false] {
            fixture(|test| {
                test.save(&two_applications(None));
                test.listen();
                if from_button {
                    test.event(press(PANEL));
                } else {
                    test.controller.open_ring(false, false);
                }
                test.focus(ContextEvent::Focus(Some(window(8, "browser"))));
                if confirmed {
                    test.confirm();
                }
                let revision = test.controller.focus.revision.get();
                test.controller.focus.observer.take();
                test.finish_work();
                assert!(!test.ring.visible());
                let context = test.controller.focus.context.borrow().clone();
                assert_eq!(context, Some(window(8, "browser")));
                assert_eq!(test.controller.focus.revision.get(), revision);
                assert!(test.launched().is_empty());
            });
        }
    }
}

#[test]
fn the_ring_opens_by_hand_where_no_button_opens_it() {
    fixture(|test| {
        test.save(&two_applications(None));
        test.niri.focus(Some(8));
        test.show_ring();
        assert_eq!(
            test.ring.config.borrow().as_ref().unwrap().ring_button,
            None
        );
        assert_eq!(test.controller.ring_target(), Some(window(8, "browser")));
        assert_eq!(
            *test.controller.focus.context.borrow(),
            Some(window(8, "browser"))
        );
        assert!(test.sent().is_empty());
        test.controller.open_ring(false, false);
        assert!(!test.ring.visible(), "the second request closes it");
    });
}

#[test]
fn a_press_waits_for_a_file_that_changed_before_it() {
    listening(|test| {
        test.edit(|config| {
            let profiles = config.assignment_profiles.as_mut().unwrap();
            profiles["editor"]
                .button_bindings
                .insert(86, "copy".to_owned());
        });
        test.event(press(PANEL));
        assert!(!test.controller.ring.opening.get());
        assert!(
            test.controller
                .message()
                .starts_with("Assignments are updating")
        );
        assert_eq!(test.sent(), ["configure [83,86,416]"]);
        test.event(release(PANEL));
        test.confirm();
        test.event(press(PANEL));
        test.settle(|| test.ring.visible());
    });
}

#[test]
fn assignments_apply_once_the_mouse_has_confirmed_them() {
    listening(|test| {
        test.focus_on(8, "browser");
        assert_eq!(test.sent(), ["configure [82,416]"]);
        test.event(press(PANEL));
        assert!(
            !test.controller.ring.opening.get() && test.controller.ring.held_button.get().is_none()
        );
        test.event(press(BACK));
        test.confirm();
        assert!(test.launched().is_empty() && !test.controller.action_busy());
        test.event(press(MIDDLE));
        test.settle(|| !test.controller.action_busy());
        assert_eq!(test.launched(), ["copy"]);
        assert!(test.niri.actions().is_empty());
        test.event(press(PANEL));
        test.settle(|| test.ring.visible());
    });
}

#[test]
fn a_press_before_the_confirmation_runs_under_the_new_assignments_if_it_is_recent() {
    for (waited, stopped, expected) in [
        (Duration::ZERO, false, vec!["copy"]),
        (2 * SECOND, false, vec!["copy"]),
        (3 * SECOND, false, vec![]),
        (Duration::ZERO, true, vec![]),
    ] {
        listening(|test| {
            test.focus_on(8, "browser");
            let id = test.controller.focus.pending.borrow().as_ref().unwrap().0;
            test.event(press(MIDDLE));
            assert!(!test.controller.action_busy());
            test.time.advance(waited);
            if stopped {
                test.controller.stop_context();
            }
            test.event(Event::Configured { config_id: id });
            test.settle(|| !test.controller.action_busy());
            assert_eq!(test.launched(), expected);
        });
    }
}

#[test]
fn only_the_latest_request_can_be_confirmed() {
    listening(|test| {
        test.focus_on(8, "browser");
        let first = test.controller.focus.pending.borrow().as_ref().unwrap().0;
        test.focus_on(7, "editor");
        assert_eq!(test.sent(), ["configure [82,416]", "configure [83,416]"]);
        test.event(Event::Configured { config_id: first });
        assert!(!test.controller.assignments_current());
        test.event(press(BACK));
        assert!(!test.controller.action_busy());
        test.confirm();
        test.settle(|| !test.controller.action_busy());
        assert_eq!(test.launched(), ["paste"]);
    });
}

#[test]
fn changes_for_the_same_controls_never_reach_the_mouse() {
    listening(|test| {
        test.focus_on(8, "browser");
        test.confirm();
        test.sent();
        test.focus_on(9, "terminal");
        test.edit(|config| {
            config.haptic_events = Some([(HapticSource::Select, true)].into_iter().collect());
            let profiles = config.assignment_profiles.as_mut().unwrap();
            profiles["general"].button_bindings[&MIDDLE] = "paste".to_owned();
        });
        test.controller.reconcile_config();
        assert!(test.sent().is_empty() && test.controller.assignments_current());
        assert!(
            test.controller
                .active_config()
                .unwrap()
                .haptic_events
                .is_some()
        );
        test.event(press(MIDDLE));
        test.settle(|| !test.controller.action_busy());
        assert_eq!(test.launched(), ["paste"]);
    });
}

#[test]
fn a_saved_document_becomes_live_without_disabling() {
    listening(|test| {
        test.edit(|config| {
            let profiles = config.assignment_profiles.as_mut().unwrap();
            profiles["editor"].button_bindings =
                [(MIDDLE, "copy".to_owned()), (BACK, "undo".to_owned())]
                    .into_iter()
                    .collect();
        });
        test.controller.saved();
        assert_eq!(test.sent(), ["configure [82,83,416]"]);
        assert!(test.controller.requested());
        assert_eq!(test.controller.message(), "Configuration saved.");
        assert_eq!(test.called("desktop_config_changed"), 1);
        assert_eq!(
            test.controller.active_config().unwrap().button_bindings[&BACK],
            "paste"
        );
        test.confirm();
        assert_eq!(
            test.controller.active_config().unwrap().button_bindings[&BACK],
            "undo"
        );
    });
    configured(|test| {
        test.controller.saved();
        assert!(
            test.controller
                .message()
                .contains("Enable mouse integration to use")
        );
    });
}

#[test]
fn the_editor_opens_without_disabling_but_not_during_an_action() {
    listening(|test| {
        test.controller.configure(None, EditorPage::Actions);
        assert_eq!(test.called("open_editor"), 1);
        assert!(test.controller.requested() && test.sent().is_empty());
        test.event(press(BACK));
        assert!(test.controller.action_busy());
        test.controller.configure(None, EditorPage::Actions);
        assert_eq!(test.called("open_editor"), 1);
        assert!(
            test.controller
                .message()
                .starts_with("Wait for the running routine")
        );
        test.settle(|| !test.controller.action_busy());
        assert_eq!(test.launched(), ["paste"]);
    });
}

#[test]
fn adaptation_can_be_switched_off_under_an_open_ring() {
    listening(|test| {
        test.show_ring();
        let pinned = test.controller.invocation().unwrap();
        let dispatch = test.controller.running.dispatch.flag();
        test.edit(|config| config.adapt_to_app = Some(false));
        test.controller.reconcile_config();
        assert!(test.ring.visible() && !dispatch.is_set() && test.controller.requested());
        assert!(Rc::ptr_eq(&pinned, &test.controller.invocation().unwrap()));
        assert_eq!(
            *test.controller.focus.context.borrow(),
            Some(window(7, "editor"))
        );
        assert_eq!(test.sent(), ["configure [82,416]"]);
        test.confirm();
        assert_eq!(
            test.controller.active_config().unwrap().button_bindings[&MIDDLE],
            "copy"
        );
    });
}

#[test]
fn the_release_of_a_former_ring_button_is_still_consumed() {
    listening(|test| {
        test.event(press(PANEL));
        test.settle(|| test.ring.visible());
        test.edit(|config| {
            config.ring_button = None;
            let profiles = config.assignment_profiles.as_mut().unwrap();
            profiles["editor"]
                .button_bindings
                .insert(PANEL, "copy".to_owned());
        });
        test.controller.reconcile_config();
        test.confirm();
        test.event(release(PANEL));
        test.finish_work();
        assert!(test.controller.ring.held_button.get().is_none() && test.launched().is_empty());
    });
}

#[test]
fn a_dead_observer_leaves_the_general_assignments_and_is_restarted() {
    listening(|test| {
        test.focus(ContextEvent::Unavailable);
        assert_eq!(*test.controller.focus.context.borrow(), None);
        assert_eq!(test.sent(), ["configure [82,416]"]);
        assert!(
            test.controller
                .message()
                .contains("General assignments remain active")
        );
        test.controller.notify("Something newer");
        test.focus(ContextEvent::Unavailable);
        assert_eq!(test.controller.message(), "Something newer");
        test.time.advance(SECOND);
        test.settle(|| test.controller.focus.available.get() == Some(true));
        assert_eq!(
            *test.controller.focus.context.borrow(),
            Some(window(7, "editor"))
        );
        assert_eq!(test.controller.focus.attempt.get(), 0);
    });
}

#[test]
fn a_new_start_forgets_that_the_last_observer_was_dead() {
    listening(|test| {
        test.focus(ContextEvent::Unavailable);
        test.controller.stop(false);
        test.event(STOPPED);
        test.controller.start(false);
        test.settle(|| test.controller.session.running());
        test.event(Event::Ready);
        let message = test.controller.message();
        assert!(message.ends_with("then click an action."), "{message}");
    });
}

#[test]
fn the_observer_is_restarted_with_a_backoff_until_the_integration_stops() {
    listening(|test| {
        let directory = test.controller.intent_path.parent().unwrap();
        std::fs::remove_file(directory.join("niri.sock")).unwrap();
        test.focus(ContextEvent::Unavailable);
        for (attempt, seconds) in [1, 2, 5, 10, 30, 30].into_iter().enumerate() {
            assert_eq!(test.controller.focus.attempt.get(), attempt + 1);
            let moment = Duration::from_millis(1);
            test.time.advance(seconds * SECOND - moment);
            assert!(test.controller.focus.restart.is_set(), "{seconds}");
            test.time.advance(moment);
            assert!(!test.controller.focus.restart.is_set(), "{seconds}");
            test.settle(|| test.controller.focus.restart.is_set());
        }
        test.controller.stop(false);
        test.time.advance(30 * SECOND);
        assert!(test.controller.focus.observer.borrow().is_none());
    });
}

#[test]
fn without_a_niri_socket_the_observer_is_not_restarted() {
    fixture_with(
        |executor| executor.niri = Niri::at(""),
        |test| {
            test.save(&document());
            test.controller.reload_config();
            test.controller.start(false);
            test.settle(|| test.controller.focus.available.get() == Some(false));
            assert!(test.controller.focus.observer.borrow().is_some());
            assert!(!test.controller.focus.restart.is_set());
        },
    );
}

#[test]
fn feedback_follows_the_sources_and_waveforms_of_the_document() {
    use HapticSource::{Complete, Hover, Open, Select};
    listening(|test| {
        for (source, events, expected) in [
            (Hover, None, true),
            (Open, None, false),
            (Select, None, false),
            (Complete, None, false),
            (Open, Some((Open, true)), true),
            (Hover, Some((Hover, false)), false),
        ] {
            let mut config = document();
            config.haptic_events = events.map(|event| [event].into_iter().collect());
            config.haptic_waveforms = Some([(source, 3)].into_iter().collect());
            test.controller.feedback(source, None, &config, false);
            let sent = test.process.sent();
            assert_eq!(!sent.is_empty(), expected, "{source:?}");
            assert!(sent.iter().all(|request| request["waveform"] == 3));
            test.time.advance(SECOND);
        }
    });
}

#[test]
fn pulses_never_stack() {
    use HapticSource::{Complete, Hover, Open, Select};
    listening(|test| {
        let mut config = document();
        let events = [Open, Hover, Select, Complete].map(|source| (source, true));
        config.haptic_events = Some(events.into_iter().collect());
        for (step, (waited, source, action_id, plays)) in [
            (0, Hover, None, true),
            (0, Open, None, true),
            (149, Hover, None, false),
            (1, Hover, None, true),
            (149, Hover, None, false),
            (1, Hover, None, true),
            (0, Select, Some("copy"), true),
            (149, Hover, None, false),
            (250, Complete, Some("copy"), false),
            (0, Complete, Some("undo"), true),
            (149, Hover, None, false),
            (0, Complete, Some("copy"), true),
            (0, Select, Some("copy"), true),
            (0, Select, Some("undo"), true),
            (0, Complete, Some("undo"), false),
            (0, Open, None, true),
        ]
        .into_iter()
        .enumerate()
        {
            test.time.advance(Duration::from_millis(waited));
            test.controller.feedback(source, action_id, &config, false);
            assert_eq!(test.sent().len(), usize::from(plays), "{step}: {source:?}");
        }
    });
}

#[test]
fn the_ring_is_felt_when_it_opens_moves_and_is_left() {
    use HapticSource::{Open, Select};
    for (preview, button, [opened, hovered, left]) in [
        (false, None, [1, 0, 2]),
        (false, Some(FORWARD), [1, 0, 2]),
        (false, Some(PANEL), [0, 1, 2]),
        (true, None, [0, 0, 0]),
    ] {
        configured(|test| {
            test.edit(|config| {
                config.haptic_events = Some([(Open, true), (Select, true)].into_iter().collect());
                config.ring_button = button.or(config.ring_button);
            });
            test.controller.reload_config();
            test.listen();
            match button {
                Some(control) => test.event(press(control)),
                None => test.controller.open_ring(preview, false),
            }
            test.settle(|| test.ring.visible());
            assert_eq!(test.sent(), vec!["haptic"; opened], "{button:?}");
            test.ring.hover();
            assert_eq!(test.sent(), vec!["haptic"; hovered], "{button:?}");
            test.time.advance(Duration::from_millis(150));
            test.ring.hover();
            test.ring.choose("copy");
            assert_eq!(test.sent(), vec!["haptic"; left], "{button:?}");
            test.time.advance(UNMAP);
            test.settle(|| !test.controller.ring_in_use());
            assert_eq!(test.launched().len(), usize::from(!preview));
        });
    }
}

#[test]
fn feedback_needs_the_ready_mouse_and_a_real_invocation() {
    type Change = fn(&Fixture, &mut Config);
    let cases: [(&str, bool, bool, Change); 7] = [
        ("master", false, false, |_, config| {
            config.haptic_feedback = false
        }),
        ("preview", true, false, |_, _| {}),
        ("stopping", false, false, |test, _| {
            test.controller.stop(true);
            test.sent();
        }),
        ("offline", false, false, |test, _| {
            test.change_device(|device| device.unit.online = false);
        }),
        ("another device", false, false, |test, _| {
            test.change_device(|device| device.unit.id = "replacement".to_owned());
        }),
        ("no device", false, true, |test, _| {
            drop(test.host.current.take())
        }),
        ("low battery", false, false, |test, config| {
            config.haptic_power_save = Some(true);
            test.change_device(|device| device.battery = battery(Some(10.0), 0.0));
        }),
    ];
    for (name, preview, expected, change) in cases {
        listening(|test| {
            let mut config = document();
            change(test, &mut config);
            test.controller
                .feedback(HapticSource::Hover, None, &config, preview);
            assert_eq!(!test.sent().is_empty(), expected, "{name}");
        });
    }
}

fn battery(percent: Option<f64>, age: f64) -> crate::backend::Battery {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    crate::backend::Battery {
        battery_percent: percent,
        battery_observed_at: Some(now.as_secs_f64() - age),
        ..Default::default()
    }
}

#[test]
fn only_a_recent_known_low_battery_saves_power() {
    for (percent, age, low) in [
        (Some(0.0), 0.0, true),
        (Some(10.0), 50.0, true),
        (Some(11.0), 0.0, false),
        (Some(-1.0), 0.0, false),
        (Some(f64::NAN), 0.0, false),
        (None, 0.0, false),
        (Some(5.0), 70.0, false),
        (Some(5.0), -10.0, false),
        (Some(5.0), f64::NAN, false),
        (Some(5.0), f64::INFINITY, false),
    ] {
        let state = battery(percent, age);
        assert_eq!(ring::battery_low(&state), low, "{percent:?} {age}");
    }
    let unknown = crate::backend::Battery {
        battery_percent: Some(5.0),
        ..Default::default()
    };
    assert!(!ring::battery_low(&unknown));
}

#[test]
fn a_burst_of_wheel_steps_is_bounded_and_returns_the_keyboard() {
    configured(|test| {
        let controller = &test.controller;
        test.show_ring();
        assert!(
            !test.ring.adjust("paste", Direction::Increase),
            "it has no adjustment"
        );
        assert!(test.ring.adjust("copy", Direction::Increase));
        assert!(test.ring.yielded.get() && !controller.action_busy());
        test.time.advance(UNMAP);
        assert!(controller.action_busy());
        for _ in 0..1000 {
            assert!(test.ring.adjust("copy", Direction::Increase));
        }
        let pending = || {
            controller
                .adjusting
                .pending
                .borrow()
                .as_ref()
                .map(|item| item.count)
        };
        assert_eq!(pending(), Some(4));
        for _ in 0..4 {
            test.ring.adjust("copy", Direction::Decrease);
        }
        assert_eq!(pending(), None);
        for _ in 0..2 {
            test.ring.adjust("copy", Direction::Decrease);
        }
        test.settle(|| !controller.adjusting.active.get());
        assert_eq!(test.launched(), ["up", "down", "down"]);
        assert!(!test.ring.yielded.get() && test.ring.visible());
        assert!(!controller.action_busy());
    });
}

#[test]
fn nothing_is_adjusted_in_a_preview_or_after_the_ring() {
    configured(|test| {
        test.controller.open_ring(true, false);
        test.settle(|| test.ring.visible());
        assert!(!test.ring.adjust("copy", Direction::Increase));
        test.ring.dismiss();
        test.show_ring();
        test.ring.dismiss();
        assert!(!test.ring.adjust("copy", Direction::Increase));
        assert!(!test.ring.yielded.get());
    });
}

#[test]
fn a_choice_waits_for_the_cancelled_adjustment_and_for_the_unmapped_ring() {
    for adjustment_first in [true, false] {
        configured(|test| {
            let controller = &test.controller;
            test.show_ring();
            test.ring.adjust("undo", Direction::Increase);
            test.time.advance(UNMAP);
            assert!(controller.adjusting.running.get());
            test.ring.choose("copy");
            if adjustment_first {
                test.settle(|| !controller.action_busy());
                assert!(!controller.adjusting.running.get() && test.launched().is_empty());
                test.time.advance(UNMAP);
            } else {
                test.time.advance(UNMAP);
                assert!(controller.ring.selection.borrow().is_some());
            }
            test.settle(|| !controller.ring_in_use());
            assert_eq!(test.launched(), ["copy"]);
            assert!(test.ring.yielded.get());
        });
    }
}

#[test]
fn a_dismissal_ends_running_and_pending_adjustments() {
    configured(|test| {
        test.show_ring();
        test.ring.adjust("undo", Direction::Increase);
        test.time.advance(UNMAP);
        test.ring.adjust("undo", Direction::Increase);
        test.ring.dismiss();
        assert!(test.controller.adjusting.pending.borrow().is_none());
        test.settle(|| !test.controller.action_busy());
        test.time.advance(SECOND);
        test.finish_work();
        assert!(test.launched().is_empty());
        assert!(!test.ring.visible() && test.ring.yielded.get());
    });
}

#[test]
fn another_window_ends_adjustments_but_the_pinned_one_does_not() {
    listening(|test| {
        test.show_ring();
        test.ring.adjust("copy", Direction::Increase);
        test.focus(ContextEvent::Focus(Some(window(7, "editor"))));
        test.focus(ContextEvent::Focus(None));
        assert!(test.controller.adjusting.active.get());
        test.focus(ContextEvent::Focus(Some(window(8, "browser"))));
        assert!(!test.controller.adjusting.active.get() && !test.ring.visible());
        test.time.advance(UNMAP);
        assert!(!test.controller.action_busy());
    });
    configured(|test| {
        test.show_ring();
        test.controller.ring.observer.take();
        test.ring.adjust("copy", Direction::Increase);
        test.niri.focus(Some(8));
        test.time.advance(UNMAP);
        test.settle(|| !test.ring.visible());
        assert!(test.launched().is_empty() && test.niri.actions().is_empty());
    });
}

#[test]
fn a_button_cannot_take_the_turn_of_an_adjustment() {
    listening(|test| {
        test.show_ring();
        test.ring.adjust("copy", Direction::Increase);
        test.event(press(BACK));
        assert!(test.controller.message().contains("already running"));
        test.time.advance(UNMAP);
        test.settle(|| !test.controller.adjusting.active.get());
        assert_eq!(test.launched(), ["up"]);
    });
}

#[test]
fn a_refused_adjustment_does_not_block_later_choices() {
    configured(|test| {
        test.show_ring();
        test.ring.adjust("copy", Direction::Increase);
        std::fs::write(&test.controller.store.path, "{").unwrap();
        test.controller.reconcile_config();
        test.time.advance(UNMAP);
        assert!(!test.controller.adjusting.running.get() && !test.ring.yielded.get());
        test.save(&document());
        test.controller.reconcile_config();
        test.ring.choose("paste");
        test.time.advance(UNMAP);
        test.settle(|| !test.controller.ring_in_use());
        assert_eq!(test.launched(), ["paste"]);
    });
}

#[test]
fn listening_starts_with_the_assignments_of_the_focused_application() {
    for (focused, controls) in [(Some(7), "[83,416]"), (None, "[82,416]")] {
        configured(|test| {
            test.niri.focus(focused);
            test.controller.start(false);
            assert!(test.controller.starting() && test.sent().is_empty());
            test.settle(|| test.controller.session.running());
            let request = &test.process.sent()[0];
            assert_eq!(request["op"], "listen");
            assert_eq!(request["device_id"], "mouse");
            assert_eq!(request["expected_stable_id"], MOUSE);
            assert_eq!(request["controls"].to_string(), controls);
            assert!(test.controller.focus.observer.borrow().is_some());
            test.event(Event::Ready);
            assert!(
                test.controller
                    .message()
                    .starts_with("Enabled · press the haptic panel once")
            );
            assert!(test.sent().is_empty() && test.controller.assignments_current());
        });
    }
}

#[test]
fn a_stop_during_the_first_query_starts_nothing() {
    configured(|test| {
        test.controller.start(false);
        test.controller.stop(false);
        test.finish_work();
        assert!(test.sent().is_empty() && !test.controller.integration_active());
        test.never_reconnects();
    });
}

#[test]
fn a_preference_changed_during_the_first_query_is_respected() {
    configured(|test| {
        test.controller.start(false);
        test.edit(|config| config.adapt_to_app = Some(false));
        test.controller.reconcile_config();
        test.settle(|| test.controller.session.running());
        assert_eq!(test.sent(), ["listen [82,416]"]);
        assert_eq!(
            *test.controller.focus.context.borrow(),
            Some(window(7, "editor"))
        );
    });
}

#[test]
fn an_explicit_enable_overrides_a_pause_and_a_conflict() {
    configured(|test| {
        test.controller.set_paused(true);
        test.controller.integration.reacquire_blocked.set(true);
        test.controller.start(false);
        assert!(!test.controller.integration.paused.get());
        assert!(!test.controller.reacquire_blocked() && test.controller.requested());
        assert_eq!(test.called("allow_replay"), 1);
        test.controller.start(false);
        assert!(
            test.controller
                .message()
                .contains("already starting or running")
        );
    });
}

#[test]
fn only_an_automatic_start_that_cannot_run_is_repeated() {
    type State = fn(&Fixture);
    let states: [(&str, State); 4] = [
        ("busy", |test| test.host.busy.set(true)),
        ("offline", |test| {
            test.change_device(|device| device.unit.online = false);
        }),
        ("no identity", |test| {
            test.change_device(|device| device.unit.stable_id = None);
        }),
        ("preview mouse", |test| {
            test.change_device(|device| device.unit.stable_id = Some("demo:mouse".to_owned()));
        }),
    ];
    for (name, state) in states {
        for automatic in [true, false] {
            configured(|test| {
                state(test);
                if automatic {
                    test.controller.want(true);
                    test.controller
                        .integration
                        .target
                        .replace(Some(MOUSE.to_owned()));
                }
                test.controller.start(automatic);
                assert!(!test.controller.starting(), "{name}");
                assert_eq!(test.controller.reconnect_scheduled(), automatic, "{name}");
                assert_eq!(test.controller.requested(), automatic, "{name}");
                test.host.busy.set(false);
                if automatic {
                    test.reconnects_after(SECOND);
                }
            });
        }
    }
}

#[test]
fn a_start_that_the_mouse_or_a_job_interrupts_is_repeated() {
    type State = fn(&Fixture);
    let states: [State; 3] = [
        |test| test.host.busy.set(true),
        |test| drop(test.host.current.take()),
        |test| test.change_device(|device| device.unit.id = "reconnected".to_owned()),
    ];
    for state in states {
        configured(|test| {
            test.controller.start(false);
            state(test);
            test.finish_work();
            assert!(test.sent().is_empty() && !test.controller.starting());
            assert!(test.controller.requested());
            test.host.busy.set(false);
            test.reconnects_after(SECOND);
        });
    }
}

#[test]
fn only_enable_and_disable_are_remembered_for_the_next_login() {
    listening(|test| {
        assert_eq!(test.intent().as_deref(), Some(MOUSE));
        test.controller.stop(true);
        assert!(test.controller.requested());
        test.controller.stop(false);
        assert!(!test.controller.requested());
        assert_eq!(test.intent().as_deref(), Some(MOUSE));
        test.controller.disable();
        assert_eq!(test.intent(), None);
    });
}

#[test]
fn a_failure_to_remember_is_shown_after_the_messages_of_the_start() {
    configured(|test| {
        std::fs::create_dir(&test.controller.intent_path).unwrap();
        test.listen();
        let message = test.controller.message();
        assert!(message.starts_with("Enabled · "), "{message}");
        assert!(
            message.contains("Cannot remember mouse integration"),
            "{message}"
        );
        test.controller.disable();
        assert!(test.controller.message().starts_with("Cannot remember"));
    });
}

#[test]
fn a_stop_cancels_everything_that_would_resume() {
    configured(|test| {
        test.controller.want(true);
        let intent = test.controller.intent();
        test.controller.schedule_reconnect(true);
        test.controller.stop(false);
        assert!(intent.is_set() && !test.controller.integration_active());
        test.never_reconnects();
    });
}

#[test]
fn disabling_without_a_listener_says_whether_the_buttons_are_restored() {
    for (used, confirmed, expected) in [
        (false, None, "Mouse integration is off."),
        (true, Some(true), "Mouse integration is off."),
        (
            true,
            None,
            "Mouse integration is off, but the normal buttons may not be back.",
        ),
    ] {
        configured(|test| {
            if used {
                test.listen();
                test.event(Event::Stopped {
                    restored: confirmed,
                });
            } else {
                test.controller.want(true);
            }
            assert!(test.controller.integration_active());
            let seen =
                test.watch(|controller| (controller.message(), controller.integration_active()));
            test.controller.disable();
            let seen = seen.borrow();
            assert!(seen.len() == 1 && seen[0].0.starts_with(expected) && !seen[0].1);
        });
    }
}

#[test]
fn a_waiter_gets_the_final_outcome_once() {
    let waiter = |outcomes: &Rc<RefCell<Vec<Option<bool>>>>| -> Waiter {
        let outcomes = outcomes.clone();
        Box::new(move |outcome| outcomes.borrow_mut().push(outcome))
    };
    for restored in [Some(true), Some(false), None] {
        listening(|test| {
            let outcomes = Rc::default();
            test.controller.wait_stopped(false, waiter(&outcomes));
            assert_eq!(test.sent(), ["stop"]);
            assert!(outcomes.borrow().is_empty());
            let seen = test.watch(Controller::restoration_confirmed);
            test.event(Event::Stopped { restored });
            assert_eq!(*seen.borrow(), [restored], "together with its message");
            assert_eq!(*outcomes.borrow(), [restored]);
            assert_eq!(test.controller.restoration_confirmed(), restored);
            let unknown = test.controller.message().contains("may not be back");
            assert_eq!(unknown, restored != Some(true));
            test.time.advance(40 * SECOND);
            assert_eq!(outcomes.borrow().len(), 1);

            test.controller.wait_stopped(false, waiter(&outcomes));
            assert_eq!(outcomes.borrow()[1..], [restored]);
            test.controller.recovered();
            test.controller.wait_stopped(false, waiter(&outcomes));
            assert_eq!(outcomes.borrow()[2..], [Some(true)]);
        });
    }
    configured(|test| {
        let outcomes = Rc::default();
        test.controller.wait_stopped(false, waiter(&outcomes));
        assert_eq!(
            *outcomes.borrow(),
            [Some(true)],
            "nothing was ever diverted"
        );
    });
}

#[test]
fn a_fatal_error_asks_for_restoration_and_ends_the_observation() {
    listening(|test| {
        test.event(failure(None));
        assert_eq!(test.sent(), ["stop"]);
        assert!(test.controller.focus.observer.borrow().is_none());
        assert_eq!(
            test.controller.error().as_deref(),
            Some("Mouse disconnected")
        );
        assert_eq!(test.controller.message(), "Mouse disconnected");
        test.event(STOPPED);
        assert_eq!(test.controller.message(), "Mouse disconnected");
        assert!(!test.controller.reacquire_blocked());
        test.reconnects_after(SECOND);
    });
}

#[test]
fn nothing_happens_after_the_close() {
    listening(|test| {
        test.controller.close();
        assert_eq!(test.sent(), ["stop"]);
        test.focus(ContextEvent::Focus(Some(window(8, "browser"))));
        test.event(press(BACK));
        test.event(STOPPED);
        test.controller.open_ring(false, false);
        assert_eq!(
            *test.controller.focus.context.borrow(),
            Some(window(7, "editor"))
        );
        assert!(test.controller.focus.observer.borrow().is_none());
        test.finish_work();
        assert!(test.sent().is_empty() && test.launched().is_empty());
        test.never_reconnects();
    });
}

#[test]
fn only_a_warning_about_a_reconnected_mouse_asks_for_a_replay() {
    listening(|test| {
        for (reconnected, expected) in [(false, 0), (true, 1)] {
            test.event(Event::Warning {
                message: "The mouse".to_owned(),
                reconnected,
            });
            assert_eq!(test.called("replay_after_wake"), expected);
        }
        assert!(test.controller.session.ready() && test.controller.error().is_none());
    });
}

#[test]
fn the_same_mouse_is_recovered_and_replayed_before_listening_again() {
    for restored in [Some(true), Some(false), None] {
        listening(|test| {
            let mouse = test.mouse("reconnected");
            let mut backend = test.host.backend();
            let device = backend.scan().unwrap().devices.remove(0);
            backend.remembered.set_enabled(&device.unit, true).unwrap();
            mx4_core::profiles::Backend::write(
                &mut backend,
                &device.unit,
                "dpi",
                &json!(400),
                None,
            )
            .unwrap();
            mouse.operations();

            test.event(Event::Stopped { restored });
            test.reconnects_after(SECOND);
            test.host.run_job();
            let operations = mouse.operations();
            assert_eq!(operations[..2], ["scan", "recover"]);
            assert_eq!(operations.last().unwrap(), "scan");
            assert!(operations.contains(&"write".to_owned()), "{operations:?}");
            assert_eq!(test.controller.restoration_confirmed(), Some(true));
            assert_eq!(test.host.current().unwrap().unit.id, "reconnected");
            assert_eq!(test.called("settings_replayed"), 1);
            assert_eq!(
                test.called("allow_replay"),
                1,
                "only by the explicit Enable"
            );
            test.settle(|| test.controller.session.running());
            assert_eq!(test.process.sent()[0]["device_id"], "reconnected");
        });
    }
}

#[test]
fn a_failed_replay_does_not_keep_the_listener_off() {
    listening(|test| {
        let mouse = test.mouse("mouse");
        let backend = test.host.backend();
        let device = backend.scan().unwrap().devices.remove(0);
        backend.remembered.set_enabled(&device.unit, true).unwrap();
        mouse.scan.lock().unwrap()["devices"][0]["settings"][0]["value"] = 400.into();
        *mouse.broken.lock().unwrap() = Some("write");
        test.event(STOPPED);
        test.reconnects_after(SECOND);
        test.host.run_job();
        assert!(
            test.controller
                .message()
                .starts_with("Remembered settings were not fully")
        );
        test.settle(|| test.controller.session.running());
        test.event(Event::Ready);
        let message = test.controller.message();
        assert!(
            message.starts_with("Enabled · ") && message.contains("write failed"),
            "{message}"
        );
    });
}

#[test]
fn a_successful_replay_clears_the_failure_of_an_earlier_attempt() {
    listening(|test| {
        let mouse = test.mouse("mouse");
        let backend = test.host.backend();
        let device = backend.scan().unwrap().devices.remove(0);
        backend.remembered.set_enabled(&device.unit, true).unwrap();
        mouse.scan.lock().unwrap()["devices"][0]["settings"][0]["value"] = 400.into();
        *mouse.broken.lock().unwrap() = Some("write");
        let unsaved = "Cannot remember mouse integration";
        test.controller
            .integration
            .note
            .replace(Some(unsaved.to_owned()));
        test.event(STOPPED);
        test.reconnects_after(SECOND);
        test.host.run_job();
        assert!(test.controller.message().contains("not fully applied"));
        test.settle(|| test.controller.session.running());
        *mouse.broken.lock().unwrap() = None;
        mouse.operations();
        test.event(failure(None));
        test.event(STOPPED);
        test.reconnects_after(2 * SECOND);
        test.host.run_job();
        assert!(mouse.operations().contains(&"write".to_owned()));
        test.settle(|| test.controller.session.running());
        test.event(Event::Ready);
        let message = test.controller.message();
        assert!(
            message.starts_with("Enabled · ")
                && message.contains(unsaved)
                && !message.contains("not fully applied"),
            "{message}"
        );
    });
}

#[test]
fn a_cancelled_replay_is_not_repeated_by_the_reconnect() {
    configured(|test| {
        let mouse = test.mouse("mouse");
        let backend = test.host.backend();
        let device = backend.scan().unwrap().devices.remove(0);
        backend.remembered.set_enabled(&device.unit, true).unwrap();
        mouse.scan.lock().unwrap()["devices"][0]["settings"][0]["value"] = 400.into();
        mouse.operations();
        test.controller.want(true);
        test.controller
            .integration
            .target
            .replace(Some(MOUSE.to_owned()));
        test.controller.schedule_reconnect(false);
        test.reconnects_after(SECOND);
        test.host.run_job();
        assert_eq!(mouse.operations(), ["scan", "recover", "scan"]);
        assert!(test.controller.starting());
    });
}

#[test]
fn a_failed_recovery_is_repeated_without_a_replay_or_a_start() {
    listening(|test| {
        let mouse = test.mouse("mouse");
        *mouse.broken.lock().unwrap() = Some("recover");
        test.event(Event::Stopped { restored: None });
        test.reconnects_after(SECOND);
        test.host.run_job();
        assert_eq!(mouse.operations(), ["scan", "recover"]);
        assert_eq!(test.controller.message(), "recover failed");
        assert_eq!(test.controller.restoration_confirmed(), None);
        assert!(!test.controller.starting() && !test.controller.reconnect_busy());
        test.reconnects_after(2 * SECOND);
    });
}

#[test]
fn a_stop_during_the_reconnect_job_prevents_all_that_follows() {
    listening(|test| {
        let mouse = test.mouse("mouse");
        test.event(STOPPED);
        test.reconnects_after(SECOND);
        assert!(test.controller.reconnect_busy());
        test.controller.stop(false);
        test.host.run_job();
        assert_eq!(mouse.operations(), ["scan"]);
        assert!(!test.controller.reconnect_busy() && !test.controller.starting());
        assert_eq!(test.called("show_scan"), 0);
        test.never_reconnects();
    });
    listening(|test| {
        let mouse = test.mouse("mouse");
        test.event(STOPPED);
        *mouse.cancel.lock().unwrap() = Some(("recover", test.controller.intent()));
        test.reconnects_after(SECOND);
        test.host.run_job();
        assert_eq!(mouse.operations(), ["scan", "recover"]);
        assert!(!test.controller.starting());
    });
}

#[test]
fn the_wait_for_the_original_mouse_never_ends_and_shows_only_changes() {
    listening(|test| {
        let mouse = test.mouse("other");
        mouse.replace(&["unit:d1e2f3a4"]);
        test.event(STOPPED);
        for seconds in [1, 2, 3, 5, 10, 30, 30] {
            test.reconnects_after(seconds * SECOND);
            test.host.run_job();
            assert_eq!(
                test.controller.message(),
                "Waiting for the mouse to wake up."
            );
            assert_eq!(
                test.called("show_scan"),
                1,
                "an unchanged scan rebuilds nothing"
            );
        }
        assert!(
            mouse
                .operations()
                .iter()
                .all(|operation| operation == "scan")
        );
        assert_eq!(test.controller.target_identity().as_deref(), Some(MOUSE));
        mouse.scan.lock().unwrap()["diagnostics"] =
            json!([{"message": "No access", "permission_denied": true}]);
        test.reconnects_after(30 * SECOND);
        test.host.run_job();
        assert_eq!(test.called("show_scan"), 2);
        mouse.replace(&[MOUSE]);
        test.reconnects_after(30 * SECOND);
        test.host.run_job();
        test.settle(|| test.controller.session.running());
        test.event(Event::Ready);
        test.event(STOPPED);
        test.reconnects_after(SECOND);
    });
}

#[test]
fn a_changed_device_node_reconnects_at_once_where_that_is_allowed() {
    listening(|test| {
        assert!(!test.controller.reconnect_now(), "listening");
        test.event(STOPPED);
        test.controller.integration.attempt.set(4);
        for block in [
            &test.controller.integration.reacquire_blocked,
            &test.controller.integration.reconnect_busy,
            &test.controller.integration.paused,
        ] {
            block.set(true);
            assert!(!test.controller.reconnect_now());
            block.set(false);
        }
        assert!(test.controller.reconnect_now() && test.host.has_job());
        assert!(!test.controller.reconnect_scheduled());
        assert_eq!(test.controller.integration.attempt.get(), 1);
        test.controller.stop(false);
        test.controller.reconnect_cancelled();
        assert!(!test.controller.reconnect_now(), "not requested");
    });
}

#[test]
fn a_reconnect_waits_for_a_job_of_the_window_and_for_a_pause() {
    listening(|test| {
        test.event(STOPPED);
        test.host.busy.set(true);
        test.time.advance(5 * SECOND);
        assert!(!test.host.has_job() && test.controller.reconnect_scheduled());
        test.host.busy.set(false);
        test.controller.set_paused(true);
        test.time.advance(5 * SECOND);
        assert!(!test.host.has_job() && test.controller.reconnect_scheduled());
        test.controller.set_paused(false);
        test.reconnects_after(Duration::from_millis(500));
        assert_eq!(test.controller.integration.attempt.get(), 1);
    });
}

#[test]
fn a_conflict_leaves_the_buttons_to_the_other_application_for_good() {
    listening(|test| {
        test.event(failure(Some(Reason::OwnershipConflict)));
        test.event(STOPPED);
        assert!(test.controller.reacquire_blocked());
        assert!(!test.controller.requested() && !test.controller.integration_active());
        assert_eq!(test.intent(), None);
        assert!(!test.controller.restore_intent());
        test.never_reconnects();
        for _ in 0..2 {
            test.controller.reconcile_config();
            assert!(test.controller.error().is_none());
            assert!(test.controller.message().contains("Use Recover or enable"));
        }
    });
}

#[test]
fn the_integration_of_the_last_login_is_resumed() {
    configured(|test| {
        assert!(!test.controller.restore_intent());
        let path = &test.controller.intent_path;
        mx4_core::profiles::save_integration_intent(path, true, Some("unit:cafe0001")).unwrap();
        assert!(test.controller.restore_intent());
        assert!(test.controller.requested() && test.controller.integration_active());
        assert_eq!(
            test.controller.target_identity().as_deref(),
            Some("unit:cafe0001")
        );
        assert!(
            test.controller
                .message()
                .starts_with("Waiting for the mouse")
        );
        assert!(!test.controller.restore_intent(), "it is requested already");
        test.reconnects_after(SECOND);
    });
}

#[test]
fn an_automatic_start_polls_a_broken_file_and_not_the_mouse() {
    configured(|test| {
        let controller = &test.controller;
        test.mouse("mouse");
        std::fs::write(&controller.store.path, "{\"version\": 1,").unwrap();
        controller.config.take();
        controller.start(false);
        assert!(!controller.reconnect_scheduled() && !controller.requested());
        assert_eq!(controller.error(), Some(controller.message()));

        controller.want(true);
        controller
            .integration
            .target
            .replace(Some(MOUSE.to_owned()));
        controller.start(true);
        test.time.advance(60 * SECOND);
        assert!(controller.reconnect_scheduled() && !test.host.has_job());
        assert_eq!(test.called("desktop_config_changed"), 0);
        test.save(&document());
        test.reconnects_after(5 * SECOND);
        assert!(!controller.reconnect_scheduled());

        test.host.run_job();
        assert!(controller.starting() && controller.error().is_none());
        assert_eq!(test.called("desktop_config_changed"), 1);
    });
}

#[test]
fn a_repaired_file_replaces_its_error_and_resumes_the_integration() {
    configured(|test| {
        let controller = &test.controller;
        let break_file = || {
            std::fs::write(&controller.store.path, "{").unwrap();
            controller.reconcile_config();
            assert_eq!(controller.error(), Some(controller.message()));
        };
        break_file();
        controller.open_ring(false, false);
        assert!(!controller.ring_in_use(), "actions wait for a valid file");
        test.save(&document());
        controller.reconcile_config();
        assert!(controller.error().is_none());
        assert_eq!(controller.message(), "Your actions are loaded.");
        assert!(!controller.reconnect_scheduled());

        controller.config.take();
        controller.reconcile_config();
        assert_eq!(test.called("desktop_config_changed"), 1);
        let revision = controller.focus.revision.get();
        controller.reconcile_config();
        assert_eq!(test.called("desktop_config_changed"), 1);
        assert_eq!(controller.focus.revision.get(), revision, "nothing changed");

        break_file();
        controller.want(true);
        test.save(&document());
        controller.reconcile_config();
        assert!(controller.reconnect_scheduled());
    });
}

#[test]
fn a_late_request_for_a_window_shows_nothing() {
    listening(|test| {
        let show = |abandoned: &Flag| {
            let (shown, result) = mpsc::channel();
            test.controller.receive(Message::ShowUtility {
                operation: LocalStep::Stopwatch,
                abandoned: abandoned.clone(),
                shown,
            });
            result.try_recv().is_ok_and(|result| result.is_ok())
        };
        test.event(press(BACK));
        assert!(show(&Flag::default()));
        let abandoned = Flag::default();
        abandoned.set();
        assert!(!show(&abandoned));
        test.controller.stop_action();
        assert!(!show(&Flag::default()));
        test.settle(|| !test.controller.action_busy());
        test.event(press(BACK));
        assert!(show(&Flag::default()), "the next action is not cancelled");
        test.controller.dismissed();
        assert!(!show(&Flag::default()));
        assert_eq!(test.called("show_utility"), 2);
    });
}

#[test]
fn changes_of_actions_and_jobs_are_passed_on() {
    listening(|test| {
        test.edit(|config| config.adapt_to_app = Some(false));
        test.controller.receive(Message::ConfigSaved);
        assert_eq!(test.sent(), ["configure [82,416]"]);
        assert_eq!(test.called("desktop_config_changed"), 1);
        test.controller.receive(Message::AssignmentCleared);
        assert_eq!(test.called("local_assignment_cleared"), 1);
    });
}

#[test]
#[ignore = "needs a display"]
fn the_preview_shows_the_real_ring_and_never_the_mouse() {
    use crate::testing::{application, gui, pump};
    gui(|| {
        let setup = crate::setup::Setup::demo().unwrap();
        let window = crate::window::Window::new(&application(), setup).unwrap();
        pump(|| !window.busy());
        let controller = Rc::downgrade(&window.controller);
        window.controller.start(false);
        assert!(window.controller.message().starts_with("Preview mode"));
        assert!(!window.controller.integration_active() && !window.controller.restore_intent());

        window.controller.open_ring(false, false);
        pump(|| window.controller.ring_visible());
        assert!(
            window.controller.ring_is_preview(),
            "everything is a preview here"
        );
        window.controller.open_ring(false, false);
        assert!(!window.controller.ring_visible());
        window.controller.open_ring(true, false);
        pump(|| window.controller.ring_visible());
        window.request_quit(true);
        drop(window);
        pump(|| controller.upgrade().is_none());
    });
}

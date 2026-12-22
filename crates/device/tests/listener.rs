//! Listening sessions against the simulated mouse.

mod support;

use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use mx4_core::reporting::{Ownership, OwnershipConflict};
use mx4_device::{
    features::{HAPTIC, REPROG_CONTROLS, THUMB_WHEEL},
    hidpp::{Device, SOFTWARE_ID},
    hidraw::{
        Connection::{Bluetooth, Bolt},
        Transport,
    },
    listener::{self, Event, Listener, Request, recover_reporting},
};
use serde_json::{Value as Json, json};
use support::{Fault, IDENTITY, Mouse, Sim, Sleep, State};
use tempfile::TempDir;

const OTHER_UNIT: [u8; 4] = [0xD1, 0xE2, 0xF3, 0xA4];
const ASLEEP: &str = "The mouse is asleep or out of range; its buttons resume when it wakes.";
const RECONNECTED: &str = "The mouse reconnected; configured buttons are active again.";

/// A mouse whose flags and mapping are not the defaults, so that lost ones are noticed.
fn sim() -> Sim {
    let mut mouse = Mouse::default();
    for (cid, mapping) in [(82, 83), (83, 0), (416, 0)] {
        let control = mouse.control(cid);
        (control.reporting, control.mapping) = (0x104, mapping);
    }
    mouse.thumb = [0x00, 0x01];
    Sim::with(Bolt, mouse)
}

/// The part of the device process that drives a listener, in virtual time.
struct Session {
    sim: Sim,
    dev: Option<Device>,
    listener: Option<Listener>,
    journals: TempDir,
    events: Vec<Json>,
}

impl Session {
    fn start(sim: &Sim, request: Json) -> Self {
        Self::with_journals(sim, request, TempDir::new().unwrap())
    }

    fn with_journals(sim: &Sim, mut request: Json, journals: TempDir) -> Self {
        if request.get("device_id").is_none() {
            request["device_id"] = sim.id().into();
        }
        let mut session = Self {
            sim: sim.clone(),
            dev: None,
            listener: None,
            journals,
            events: Vec::new(),
        };
        let found = Request::parse(&request)
            .and_then(|request| Ok((listener::find(&sim.hardware(), &request)?, request)));
        let events = match found {
            Err(error) => listener::refused(&error),
            Ok((mut dev, request)) => {
                let started = Listener::start(&mut dev, &request, session.journals.path());
                session.dev = Some(dev);
                match started {
                    Ok((listener, events)) => {
                        session.listener = Some(listener);
                        events
                    }
                    Err(events) => events,
                }
            }
        };
        session.record(events);
        session
    }

    fn record(&mut self, events: Vec<Event>) {
        if matches!(events.last(), Some(Event::Stopped { .. })) {
            self.listener = None;
        }
        for event in events {
            self.events.push(serde_json::to_value(event).unwrap());
        }
    }

    fn drive(&mut self, call: impl FnOnce(&mut Listener, &mut Device) -> Vec<Event>) {
        if let (Some(listener), Some(dev)) = (&mut self.listener, &mut self.dev) {
            let events = call(listener, dev);
            self.record(events);
        }
    }

    /// Let time pass, calling the listener when it asks for it.
    fn wait(&mut self, milliseconds: u64) {
        let end = self.sim.elapsed() + Duration::from_millis(milliseconds);
        self.drive(Listener::on_tick);
        while let (Some(listener), Some(dev)) = (&self.listener, &self.dev) {
            let left = end.saturating_sub(self.sim.elapsed());
            if left.is_zero() {
                break;
            }
            let due = listener.deadline().saturating_duration_since(dev.now());
            let input = self.sim.clone().read(due.min(left));
            assert!(
                matches!(input, Ok(None) | Err(_)),
                "a report was left behind"
            );
            self.drive(Listener::on_tick);
        }
    }

    fn command(&mut self, command: Json) {
        self.drive(|listener, dev| listener.on_command(dev, &command));
    }

    fn configure(
        &mut self,
        config_id: u64,
        controls: &[u16],
        ring: Option<u16>,
        thumb_wheel: bool,
    ) {
        self.command(json!({
            "op": "configure", "config_id": config_id, "controls": controls, "ring_button": ring,
            "raw_xy": ring.is_some(), "thumb_wheel": thumb_wheel,
        }));
    }

    fn haptic(&mut self, waveform: impl Into<Json>) {
        self.command(json!({"op": "haptic", "waveform": waveform.into()}));
    }

    fn stop(&mut self) {
        self.drive(Listener::stop);
    }

    /// Change the mouse, then let the listener notice.
    fn mouse(&mut self, action: impl FnOnce(&mut State)) {
        action(&mut self.sim.lock());
        self.drive(Listener::on_tick);
    }

    fn of_type(&self, kind: &str) -> Vec<&Json> {
        self.events
            .iter()
            .filter(|event| event["type"] == kind)
            .collect()
    }

    fn messages(&self, kind: &str) -> Vec<&str> {
        self.of_type(kind)
            .iter()
            .filter_map(|event| event["message"].as_str())
            .collect()
    }

    fn configured(&self) -> Vec<u64> {
        self.of_type("configured")
            .iter()
            .filter_map(|event| event["config_id"].as_u64())
            .collect()
    }

    fn restored(&self) -> &Json {
        let last = self.events.last().unwrap();
        assert_eq!(last["type"], "stopped");
        &last["restored"]
    }

    /// The session ended with this error as its first and only one.
    fn assert_failed(&self, message: &str, restored: impl Into<Json>) {
        let errors = self.messages("error");
        assert!(
            errors.len() == 1 && errors[0].contains(message),
            "{message}: {errors:?}"
        );
        assert_eq!(*self.restored(), restored.into(), "{message}");
    }

    fn journal(&self) -> Option<Json> {
        journal(self.journals.path())
    }
}

fn button(control: u16, pressed: bool) -> Json {
    json!({"type": "button", "control": control, "pressed": pressed})
}

fn cancelled(control: u16) -> Json {
    json!({"type": "button", "control": control, "pressed": false, "cancelled": true})
}

fn motion(dx: i16, dy: i16) -> Json {
    json!({"type": "motion", "dx": dx, "dy": dy})
}

fn journal_file(directory: &Path) -> Option<PathBuf> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
}

fn journal(directory: &Path) -> Option<Json> {
    Some(serde_json::from_slice(&fs::read(journal_file(directory)?).unwrap()).unwrap())
}

/// A journal left behind by a crash: control, original flags, original mapping, touched bits.
fn orphan(items: &[(u16, u16, u16, u16)]) -> TempDir {
    let directory = TempDir::new().unwrap();
    let journal = Ownership::acquire(IDENTITY, directory.path()).unwrap();
    for (cid, flags, mapping, touched) in items {
        journal.touch(*cid, *flags, *mapping, *touched).unwrap();
    }
    directory
}

/// Reporting changes so far, as control and change bits. None of them may change a mapping.
fn changes(sim: &Sim) -> Vec<(u16, u8)> {
    let index = sim.lock().mouse.index(REPROG_CONTROLS);
    sim.writes()
        .iter()
        .filter(|report| report[2] == index)
        .map(|report| {
            assert_eq!(report[7..9], [0, 0], "a mapping was written");
            (u16::from_be_bytes([report[4], report[5]]), report[6])
        })
        .collect()
}

fn thumb_changes(sim: &Sim) -> Vec<[u8; 2]> {
    let index = sim.lock().mouse.index(THUMB_WHEEL);
    sim.writes()
        .iter()
        .filter(|report| report[2] == index)
        .map(|report| [report[4], report[5]])
        .collect()
}

fn flags(sim: &Sim, cid: u16) -> u16 {
    sim.lock().mouse.control(cid).reporting
}

fn set(sim: &Sim, cid: u16, flags: u16, mapping: u16) {
    let mut state = sim.lock();
    let control = state.mouse.control(cid);
    (control.reporting, control.mapping) = (flags, mapping);
}

fn state(sim: &Sim) -> Json {
    sim.lock().mouse.to_recording()
}

fn requests(sim: &Sim) -> usize {
    sim.lock().requests.len()
}

// ---- compared with the Python worker

enum Step {
    Wait(u64),
    Do(fn(&mut State)),
    Command(Json),
}
use Step::{Command, Do, Wait};

/// What the recording's script does between `ready` and `stop`.
fn script(name: &str) -> Vec<Step> {
    let haptic = |waveform: u8| Command(json!({"op": "haptic", "waveform": waveform}));
    let pulses = || {
        let mut steps = vec![Wait(100)];
        for waveform in [7, 0, 20] {
            steps.extend([haptic(waveform), Wait(100)]);
        }
        steps
    };
    let configure = |id: u8, controls: Json, ring: Json, raw_xy: bool| json!({"op": "configure", "config_id": id, "controls": controls, "ring_button": ring, "raw_xy": raw_xy});
    let sleeping = |sleep: fn(&mut State), wake: fn(&mut State)| {
        vec![
            Do(|state| state.buttons(&[416])),
            Wait(1000),
            Do(sleep),
            Wait(12_000),
            haptic(7),
            Wait(1000),
            Do(wake),
            Wait(6000),
            Do(|state| state.buttons(&[416])),
            Wait(100),
            Do(|state| state.buttons(&[])),
            Wait(100),
        ]
    };
    match name {
        "all_events" => vec![
            Do(|state| state.buttons(&[82])),
            Wait(100),
            Do(|state| state.buttons(&[82, 416])),
            Wait(100),
            Do(|state| {
                for (dx, dy) in [(5, -3), (0, 0), (-300, 260)] {
                    state.raw_xy(dx, dy);
                }
            }),
            Wait(100),
            Do(|state| state.buttons(&[416])),
            Wait(100),
            Do(|state| state.buttons(&[])),
            Wait(100),
            Do(|state| state.raw_xy(9, 9)),
            Wait(100),
            Do(|state| {
                state.buttons(&[196, 83, 86, 195]);
                state.buttons(&[80, 215]);
            }),
            Wait(100),
            Do(|state| {
                state.turn_thumb_wheel(3, 100, 1, 0);
                state.turn_thumb_wheel(-120, 228, 2, 6);
                state.turn_thumb_wheel(0, 300, 3, 0);
                state.turn_thumb_wheel(1, 0, 4, 0);
            }),
            Wait(100),
            Do(|state| {
                state.buttons(&[82, 0, 0, 0, 1]);
                state.reply_number = 3;
                state.buttons(&[82]);
                state.reply_number = support::SLOT;
            }),
            Wait(100),
            Do(|state| state.buttons(&[416])),
            Wait(100),
        ],
        "configure" => {
            let mut second = configure(2, json!([82, 83]), json!(83), true);
            second["thumb_wheel"] = true.into();
            vec![
                Wait(100),
                Command(configure(1, json!([83, 416]), json!(416), false)),
                Wait(200),
                Command(second),
                Wait(200),
                Do(|state| state.buttons(&[83])),
                Wait(100),
                Command(configure(3, json!([]), Json::Null, false)),
                Wait(300),
                Do(|state| state.buttons(&[])),
                Wait(300),
            ]
        }
        "configure_invalid" => vec![
            Wait(100),
            Command(configure(0, json!([83]), json!(83), false)),
        ],
        "press_during_configure" => vec![
            Wait(100),
            Command(configure(1, json!([83, 416]), json!(416), true)),
            Wait(200),
            Do(|state| state.buttons(&[])),
            Wait(100),
        ],
        "unknown_command" => vec![Command(json!({"op": "dance"}))],
        "haptic" | "haptic_missing" | "haptic_error20" | "notification_during_request" => pulses(),
        "haptic_off" => vec![
            haptic(7),
            Wait(500),
            haptic(7),
            Wait(3000),
            haptic(7),
            Wait(1000),
            Do(|state| state.mouse.haptic[0] = 1),
            Wait(2500),
            haptic(7),
        ],
        "sleep_wake_reset" => sleeping(|state| state.sleep(Sleep::Refused(8)), State::wake),
        "sleep_wake_kept" => sleeping(
            |state| state.sleep(Sleep::Refused(9)),
            |state| state.asleep = None,
        ),
        "sleep_silent_link" => sleeping(
            |state| state.sleep(Sleep::Silent),
            |state| {
                state.wake();
                state.link(true);
            },
        ),
        "link_notification" => vec![
            Wait(1000),
            Do(|state| {
                state.mouse.reset_volatile();
                state.link(true);
            }),
            Wait(1000),
        ],
        "heartbeat" | "heartbeat_lost_once" | "heartbeat_lost_twice" => vec![Wait(11_000)],
        "ownership_conflict" => vec![
            Wait(1000),
            Do(|state| state.mouse.control(416).reporting = 1),
            Wait(6000),
        ],
        "mapping_changed" => vec![
            Wait(1000),
            Do(|state| {
                state.mouse.reset_volatile();
                state.mouse.control(416).mapping = 82;
            }),
            Wait(6000),
        ],
        "stop_while_asleep" => vec![
            Wait(1000),
            Do(|state| state.sleep(Sleep::Refused(8))),
            Wait(6000),
        ],
        "bluetooth_reply_index_00" => vec![
            Do(|state| state.buttons(&[416])),
            Wait(100),
            Do(|state| state.buttons(&[])),
            Wait(100),
        ],
        "unplugged" => vec![Wait(1000), Do(|state| state.unplugged = true), Wait(1000)],
        _ => vec![Wait(300)],
    }
}

fn prepare(name: &str, state: &mut State) {
    let mut fail = |function, skip, times, fault| {
        state.fail(REPROG_CONTROLS, function, skip, times, fault);
    };
    match name {
        "heartbeat_lost_once" => fail(0x20, 3, 1, Fault::LoseRequest),
        "heartbeat_lost_twice" => fail(0x20, 3, 2, Fault::LoseRequest),
        "divert_error20" => fail(0x30, 0, 1, Fault::Reject(5)),
        "divert_ack_lost" => fail(0x30, 0, 1, Fault::LoseReply),
        "divert_lost" => fail(0x30, 0, 1, Fault::LoseRequest),
        "press_during_start" => {
            fail(0x30, 1, 1, Fault::Meanwhile(|state| state.buttons(&[82])));
        }
        "press_during_configure" => {
            fail(0x30, 2, 1, Fault::Meanwhile(|state| state.buttons(&[416])));
        }
        "haptic_error20" => state.fail(HAPTIC, 0x40, 0, 1, Fault::Reject(8)),
        "notification_during_request" => {
            let press = |state: &mut State| {
                state.buttons(&[416]);
                state.raw_xy(4, 4);
            };
            state.fail(HAPTIC, 0x40, 0, 1, Fault::Meanwhile(press));
        }
        "haptic_missing" => state.mouse.missing = vec![HAPTIC],
        "bluetooth_reply_index_00" => state.reply_number = 0,
        "offline" => state.asleep = Some(Sleep::Refused(9)),
        "access_denied" => state.open_error = Some(libc::EACCES),
        _ => {}
    }
}

#[test]
fn sessions_equal_the_recordings_of_the_python_worker() {
    let recordings: serde_json::Map<String, Json> =
        serde_json::from_str(include_str!("golden/listen.json")).unwrap();
    for (name, scenario) in &recordings {
        let bolt = scenario["transport"] == "bolt";
        let sim = Sim::with(
            if bolt { Bolt } else { Bluetooth },
            Mouse::from_recording(&scenario["mouse_before"]),
        );
        prepare(name, &mut sim.lock());
        let journals = TempDir::new().unwrap();
        if !scenario["journal_before"].is_null() {
            // Its name is that of the lock file.
            drop(Ownership::acquire(IDENTITY, journals.path()).unwrap());
            let lock = fs::read_dir(journals.path()).unwrap().next().unwrap();
            fs::write(
                lock.unwrap().path().with_extension("json"),
                scenario["journal_before"].to_string(),
            )
            .unwrap();
        }
        let mut request = scenario["request"].clone();
        if name == "no_device" {
            request["device_id"] = r#"["/dev/hidraw99",2]"#.into();
        }
        let mut session = Session::with_journals(&sim, request, journals);
        for step in script(name) {
            match step {
                Wait(milliseconds) => session.wait(milliseconds),
                Do(action) => session.mouse(action),
                Command(command) => session.command(command),
            }
        }
        session.stop();

        // Python gave up at the reply lost during the stop. We ask again, so it ends like the
        // session that lost one reply before the stop.
        let scenario = match name.as_str() {
            "heartbeat_lost_twice" => &recordings["heartbeat_lost_once"],
            _ => scenario,
        };
        let trace = scenario["trace"].as_array().unwrap();
        let mut expected: Vec<Json> = trace
            .iter()
            .filter(|item| item[1] == "event")
            .map(|item| item[2].clone())
            .collect();
        for event in &mut expected {
            // The Python listener had a software ID of its own.
            if let Some(message) = event["message"].as_str() {
                event["message"] = message.replace("D)", "9)").into();
            }
        }
        match name.as_str() {
            // Python ignored these notifications.
            "bluetooth_reply_index_00" => {
                expected.splice(1..1, [button(416, true), button(416, false)]);
            }
            // Python showed the raw exception.
            "unplugged" => {
                expected[1]["message"] =
                    "The connection to the mouse was lost: Input/output error (os error 5)".into();
            }
            _ => {}
        }
        assert_eq!(session.events, expected, "{name}");
        let writes: Vec<String> = sim
            .writes()
            .iter()
            .map(|report| report.iter().map(|byte| format!("{byte:02x}")).collect())
            .collect();
        let recorded: Vec<String> = trace
            .iter()
            .filter(|item| item[1] == ">" && item[4] == "write")
            .map(|item| {
                let mut report = item[2].as_str().unwrap().to_owned();
                report.replace_range(7..8, "9");
                report
            })
            .collect();
        assert_eq!(writes, recorded, "{name}");
        assert_eq!(state(&sim), scenario["mouse_after"], "{name}");
        assert_eq!(
            session.journal().unwrap_or_default(),
            scenario["journal_after"],
            "{name}"
        );
    }
    assert_eq!(recordings.len(), 35);
}

// ---- requests

#[test]
fn invalid_requests_never_open_the_mouse() {
    let controls =
        "Only middle, back, forward, gesture, shift, and haptic controls can be diverted";
    let select = "Select at least one supported mouse control";
    let ring = "The ring control must be selected for raw motion reporting";
    for (request, message) in [
        (json!([]), "Configuration must be a JSON object"),
        (json!({}), "A valid device_id from discovery is required"),
        (json!({"device_id": ""}), "A valid device_id"),
        (json!({"device_id": "x".repeat(1025)}), "A valid device_id"),
        (json!({"device_id": "x", "controls": [80]}), controls),
        (json!({"device_id": "x", "controls": [true]}), controls),
        (json!({"device_id": "x", "controls": [416.0]}), controls),
        (json!({"device_id": "x", "controls": "416"}), select),
        (json!({"device_id": "x", "controls": []}), select),
        (
            json!({"device_id": "x", "controls": [82, 83, 86, 195, 196, 416, 82]}),
            select,
        ),
        (
            json!({"device_id": "x", "controls": [416, 416]}),
            "Controls must not contain duplicates",
        ),
        (
            json!({"device_id": "x", "ring_button": true}),
            "Invalid ring control",
        ),
        (
            json!({"device_id": "x", "raw_xy": 1}),
            "raw_xy must be a JSON boolean",
        ),
        (json!({"device_id": "x", "controls": [82]}), ring),
        (json!({"device_id": "x", "ring_button": null}), ring),
        (
            json!({"device_id": "x", "thumb_wheel": 1}),
            "thumb_wheel must be a JSON boolean",
        ),
    ] {
        let error = Request::parse(&request).unwrap_err();
        assert!(error.to_string().contains(message), "{request}: {error}");
        assert_eq!(
            serde_json::to_value(listener::refused(&error)).unwrap(),
            json!([{"type": "error", "message": error.to_string()}, {"type": "stopped", "restored": null}])
        );
    }
    let sim = sim();
    let session = Session::start(&sim, json!({"device_id": "/dev/untrusted"}));
    session.assert_failed("Selected mouse is unavailable; scan again", Json::Null);
    assert!(sim.lock().opened.is_empty());
}

#[test]
fn another_mouse_or_another_listener_is_never_touched() {
    for expected in [json!("unit:d1e2f3a4"), json!(5)] {
        let sim = sim();
        let session = Session::start(&sim, json!({"expected_stable_id": expected}));
        session.assert_failed("Mouse identity is unavailable or changed", Json::Null);
        assert!(sim.writes().is_empty());
    }
    for request in [
        json!({}),
        json!({"controls": [], "ring_button": null, "raw_xy": false}),
    ] {
        let sim = sim();
        let journals = TempDir::new().unwrap();
        let lock = Ownership::acquire(IDENTITY, journals.path()).unwrap();
        let session = Session::with_journals(&sim, request, journals);
        session.assert_failed("already owned by another active listener", Json::Null);
        assert!(sim.writes().is_empty());
        drop(lock);
    }
}

// ---- diversion and restoration

#[test]
fn only_owned_bits_change_and_everything_else_is_kept() {
    let sim = sim();
    let before = state(&sim);
    let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
    assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x105, 0x115));
    session.stop();
    assert_eq!(
        session.events,
        [
            json!({"type": "ready", "controls": [82, 416], "ring_button": 416, "raw_xy": true}),
            json!({"type": "stopped", "restored": true}),
        ]
    );
    assert_eq!(state(&sim), before);
    assert_eq!(session.journal(), None);
}

#[test]
fn a_session_without_buttons_changes_nothing_but_recovers() {
    let sim = sim();
    set(&sim, 416, 0x115, 0);
    let mut session = Session::with_journals(
        &sim,
        json!({"controls": [], "ring_button": null, "raw_xy": false}),
        orphan(&[(416, 0x104, 416, 17)]),
    );
    session.stop();
    assert_eq!(changes(&sim), [(416, 32), (416, 2)]);
    assert_eq!(flags(&sim, 416), 0x104);
    assert_eq!(
        session.events[0],
        json!({"type": "ready", "controls": [], "ring_button": null, "raw_xy": false})
    );
    assert_eq!(*session.restored(), true);
    assert_eq!(session.journal(), None);
}

#[test]
fn every_button_is_checked_before_the_first_change() {
    // No flags; divertable without raw XY; virtual.
    for (flags, message) in [
        (0, "does not support temporary diversion"),
        (0x20, "does not support raw motion reporting"),
        (0x1A0, "does not support temporary diversion"),
    ] {
        let sim = sim();
        sim.lock().mouse.control(416).flags = flags;
        let session = Session::start(&sim, json!({"controls": [82, 416]}));
        session.assert_failed(message, true);
        assert!(sim.writes().is_empty());
    }
    let sim = sim();
    sim.lock().mouse.missing = vec![REPROG_CONTROLS];
    let session = Session::start(&sim, json!({}));
    session.assert_failed("does not expose REPROG_CONTROLS_V4", true);
}

#[test]
fn a_failed_start_restores_what_it_changed() {
    // Function, good calls before the fault, fault, message, changes that reached the mouse.
    for (function, skip, fault, message, written) in [
        (
            0x20,
            0,
            Fault::LoseReply,
            "No live reporting reply for control 416",
            0,
        ),
        (
            0x20,
            0,
            Fault::Reject(5),
            "HID++ error 0x05, request 0x0929",
            0,
        ),
        (
            0x20,
            0,
            Fault::Answer(vec![0, 82, 0, 0, 0, 0]),
            "Reporting reply identifies another control: 82",
            0,
        ),
        (
            0x20,
            1,
            Fault::LoseReply,
            "No live reporting reply for control 416",
            4,
        ),
        (0x30, 1, Fault::Reject(8), "The mouse is busy", 3),
        (
            0x30,
            1,
            Fault::LoseRequest,
            "did not confirm reporting configuration for control 416",
            3,
        ),
    ] {
        let sim = sim();
        let before = state(&sim);
        sim.lock().fail(REPROG_CONTROLS, function, skip, 1, fault);
        let session = Session::start(&sim, json!({}));
        session.assert_failed(message, true);
        assert!(session.of_type("ready").is_empty(), "{message}");
        assert_eq!(changes(&sim).len(), written, "{message}");
        assert_eq!(state(&sim), before, "{message}");
        assert_eq!(session.journal(), None, "{message}");
    }
}

#[test]
fn the_journal_is_written_before_every_change() {
    let sim = sim();
    let journals = TempDir::new().unwrap();
    let directory = journals.path().to_owned();
    let buttons = sim.lock().mouse.index(REPROG_CONTROLS);
    sim.lock().on_write = Some(Box::new(move |report| {
        let record = journal(&directory).expect("a journal before a change");
        if report[2] == buttons {
            let bit = u64::from(report[6] >> 1 & 0x11);
            let item = &record["controls"][0];
            assert_eq!((&item["cid"], &item["flags"]), (&json!(416), &json!(0x104)));
            assert_eq!(item["touched"].as_u64().unwrap() & bit, bit);
        } else {
            assert_eq!(
                record["thumb"],
                json!({"original": [0, 0x01], "touched": [1, 0]})
            );
        }
    }));
    let mut session = Session::with_journals(&sim, json!({"thumb_wheel": true}), journals);
    session.stop();
    assert_eq!(sim.writes().len(), 6);
    assert_eq!(*session.restored(), true);
    assert_eq!(session.journal(), None);
}

#[test]
fn without_a_journal_nothing_is_changed() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    let directory = session.journals.path().to_owned();
    fs::set_permissions(&directory, Permissions::from_mode(0o500)).unwrap();
    session.configure(1, &[83, 416], Some(416), false);
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    session.assert_failed("Permission denied", false);
    // No new diversion, and what was diverted before is given back at once.
    assert_eq!(changes(&sim), [(416, 3), (416, 48), (416, 32), (416, 2)]);
    assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x104, 0x104));
    // The next start forgets the journal.
    let mut dev = session.dev.take().unwrap();
    let journal = Ownership::acquire(IDENTITY, &directory).unwrap();
    recover_reporting(&mut dev, &journal).unwrap();
    assert_eq!(session.journal(), None);
}

#[test]
fn a_full_disk_does_not_disturb_what_the_journal_already_holds() {
    let sim = sim();
    let request = json!({"controls": [83, 416], "thumb_wheel": true});
    let mut session = Session::start(&sim, request);
    let directory = session.journals.path().to_owned();
    fs::set_permissions(&directory, Permissions::from_mode(0o500)).unwrap();
    session.mouse(|state| state.sleep(Sleep::Refused(9)));
    session.wait(5100);
    session.mouse(State::wake);
    session.wait(3000);
    session.configure(1, &[416], Some(416), false);
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    assert!(
        session.of_type("error").is_empty(),
        "{:?}",
        session.messages("error")
    );
    assert_eq!(session.configured(), [1]);
    assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x104, 0x115));
}

#[test]
fn a_deleted_journal_does_not_leave_the_buttons_diverted() {
    for configured in [false, true] {
        let sim = sim();
        let before = state(&sim);
        let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
        fs::remove_file(journal_file(session.journals.path()).unwrap()).unwrap();
        if configured {
            session.configure(1, &[83, 416], Some(416), true);
            // The new file lists the older diversions too, for the next start after a crash.
            let journal = session.journal().unwrap();
            assert_eq!(journal["controls"].as_array().unwrap().len(), 2);
            assert!(journal["thumb"].is_object());
        }
        session.stop();
        assert_eq!(*session.restored(), true);
        assert_eq!(state(&sim), before);
        assert_eq!(session.journal(), None);
    }
}

#[test]
fn a_deleted_journal_is_written_again_when_the_mouse_is_out_of_reach() {
    let request = json!({"controls": [83, 416], "thumb_wheel": true});
    for whole_directory in [false, true] {
        let sim = sim();
        let before = state(&sim);
        let mut session = Session::start(&sim, request.clone());
        let directory = session.journals.path();
        if whole_directory {
            fs::remove_dir_all(directory).unwrap();
        } else {
            fs::remove_file(journal_file(directory).unwrap()).unwrap();
        }
        session.mouse(|state| state.unplugged = true);
        assert_eq!(*session.restored(), false);
        assert!(session.journal().is_some());
        assert_ne!(state(&sim), before);

        sim.lock().unplugged = false;
        let mut session = Session::with_journals(&sim, request.clone(), session.journals);
        session.stop();
        assert_eq!(*session.restored(), true);
        assert_eq!(state(&sim), before);
        assert_eq!(session.journal(), None);
    }
}

#[test]
fn a_damaged_journal_is_replaced_by_the_session_that_wrote_it() {
    let damages: [fn(&Path); 2] = [
        |file| fs::write(file, "").unwrap(),
        |file| fs::set_permissions(file, Permissions::from_mode(0o000)).unwrap(),
    ];
    let request = json!({"controls": [83, 416], "thumb_wheel": true});
    for damage in damages {
        let sim = sim();
        let before = state(&sim);
        let mut session = Session::start(&sim, request.clone());
        damage(&journal_file(session.journals.path()).unwrap());
        session.stop();
        assert_eq!(*session.restored(), true);
        assert_eq!(state(&sim), before);
        assert_eq!(session.journal(), None);

        // Out of reach: the next start needs the whole record.
        let mut session = Session::start(&sim, request.clone());
        let written = session.journal();
        damage(&journal_file(session.journals.path()).unwrap());
        session.mouse(|state| state.unplugged = true);
        assert_eq!(*session.restored(), false);
        assert_eq!(session.journal(), written);

        sim.lock().unplugged = false;
        let mut session = Session::with_journals(&sim, request.clone(), session.journals);
        session.stop();
        assert_eq!(*session.restored(), true);
        assert_eq!(state(&sim), before);
        assert_eq!(session.journal(), None);
    }
}

#[test]
fn a_full_disk_at_the_stop_does_not_leave_the_buttons_diverted() {
    let sim = sim();
    let before = state(&sim);
    let request = json!({"controls": [82, 83, 416], "thumb_wheel": true});
    let mut session = Session::start(&sim, request);
    assert_ne!(state(&sim), before);
    let directory = session.journals.path().to_owned();
    fs::set_permissions(&directory, Permissions::from_mode(0o500)).unwrap();
    session.stop();
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    // Only the journal could not be removed.
    session.assert_failed("Permission denied", false);
    assert_eq!(state(&sim), before);
}

#[test]
fn restoration_confirms_what_a_lost_reply_left_open() {
    let sim = sim();
    let before = state(&sim);
    let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
    {
        let mut state = sim.lock();
        state.fail(REPROG_CONTROLS, 0x30, 0, 1, Fault::LoseReply);
        state.fail(THUMB_WHEEL, 0x20, 0, 1, Fault::LoseReply);
    }
    session.stop();
    assert_eq!(*session.restored(), true);
    assert!(session.of_type("error").is_empty());
    assert_eq!(state(&sim), before);
    assert_eq!(session.journal(), None);
}

#[test]
fn a_failed_restoration_is_reported_and_the_rest_still_happens() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"controls": [82, 416], "thumb_wheel": true}));
    {
        let mut state = sim.lock();
        // Diversion of 416, in every attempt; the first one also restores its raw motion and 82.
        state.fail(REPROG_CONTROLS, 0x30, 1, 1, Fault::Reject(4));
        state.fail(REPROG_CONTROLS, 0x30, 3, 2, Fault::Reject(4));
        state.fail(THUMB_WHEEL, 0x20, 0, 3, Fault::Reject(4));
    }
    session.stop();
    session.assert_failed("Could not restore mouse reporting", false);
    session.assert_failed(
        "control 416: Reporting restoration was not confirmed: The mouse reported a hardware error",
        false,
    );
    session.assert_failed("; thumb wheel: ", false);
    assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x104, 0x105));
    let record = session.journal().unwrap();
    assert_eq!(record["controls"].as_array().unwrap().len(), 2);
    assert_eq!(record["thumb"]["original"], json!([0, 0x01]));
}

#[test]
fn one_failed_request_at_the_stop_does_not_leave_the_buttons_diverted() {
    for (feature, function, fault) in [
        (0x0003, 0x00, Fault::LoseRequest), // The identity.
        (0x0003, 0x00, Fault::Refuse(8)),
        (REPROG_CONTROLS, 0x20, Fault::LoseRequest), // The reporting of a button.
    ] {
        for skip in 0..6 {
            let sim = sim();
            let before = state(&sim);
            let mut session = Session::start(&sim, json!({"controls": [82, 83, 416]}));
            sim.lock().fail(feature, function, skip, 1, fault.clone());
            session.stop();
            assert_eq!(session.restored(), true, "{feature:x} {fault:?} {skip}");
            assert_eq!(session.messages("error"), Vec::<&str>::new());
            assert_eq!(state(&sim), before);
            assert_eq!(session.journal(), None);
        }
    }
}

#[test]
fn an_unreachable_mouse_does_not_hide_the_first_error() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    sim.lock().mouse.unit = OTHER_UNIT;
    session.command(json!({"op": "configure"}));
    session.assert_failed("Invalid configure command", false);
    assert!(session.journal().is_some());
}

#[test]
fn another_mouse_in_the_slot_stops_before_the_next_change() {
    let sim = sim();
    sim.lock().fail(
        REPROG_CONTROLS,
        0x30,
        0,
        1,
        Fault::Meanwhile(|state| state.mouse.unit = OTHER_UNIT),
    );
    let session = Session::start(&sim, json!({}));
    session.assert_failed("Mouse identity is unavailable or changed", false);
    assert_eq!(changes(&sim).len(), 1);
    assert!(session.journal().is_some());
}

// ---- recovery

fn recover(sim: &Sim, journals: &TempDir) -> anyhow::Result<()> {
    let journal = Ownership::acquire(IDENTITY, journals.path())?;
    recover_reporting(&mut sim.device(), &journal)
}

#[test]
fn a_crashed_session_is_recovered_before_the_next_baseline() {
    let sim = sim();
    set(&sim, 416, 0x115, 0);
    let mut session = Session::with_journals(&sim, json!({}), orphan(&[(416, 0x104, 416, 17)]));
    assert_eq!(changes(&sim), [(416, 32), (416, 2), (416, 3), (416, 48)]);
    session.stop();
    assert_eq!(flags(&sim, 416), 0x104);
    // Already restored: nothing to write.
    let written = sim.writes().len();
    let journals = orphan(&[(416, 0x104, 416, 17)]);
    recover(&sim, &journals).unwrap();
    assert_eq!(journal(journals.path()), None);
    assert_eq!(sim.writes().len(), written);
}

#[test]
fn a_button_with_a_changed_mapping_is_left_alone_and_the_rest_is_restored() {
    let sim = sim();
    let mut session = Session::start(
        &sim,
        json!({"controls": [82, 83, 416], "thumb_wheel": true}),
    );
    set(&sim, 83, 0x105, 86);
    session.stop();
    session.assert_failed("Previous reporting mapping conflicts", false);
    assert_eq!(session.of_type("error")[0]["reason"], "ownership-conflict");
    assert_eq!(
        [82, 83, 416].map(|cid| flags(&sim, cid)),
        [0x104, 0x105, 0x104]
    );
    assert_eq!(sim.lock().mouse.control(83).mapping, 86);
    assert_eq!(sim.lock().mouse.thumb, [0x00, 0x01]);
    assert!(session.journal().is_some());

    // A failure elsewhere is still tried again.
    let sim = self::sim();
    let mut session = Session::start(&sim, json!({"controls": [82, 83, 416]}));
    set(&sim, 83, 0x105, 86);
    sim.lock()
        .fail(REPROG_CONTROLS, 0x30, 0, 1, Fault::LoseRequest);
    session.stop();
    session.assert_failed("Previous reporting mapping conflicts", false);
    assert_eq!(
        [82, 83, 416].map(|cid| flags(&sim, cid)),
        [0x104, 0x105, 0x104]
    );
}

#[test]
fn a_changed_mapping_blocks_recovery_only_while_a_bit_needs_restoring() {
    let sim = sim();
    set(&sim, 82, 0x105, 83);
    set(&sim, 416, 0x115, 86);
    let session = Session::with_journals(
        &sim,
        json!({}),
        orphan(&[(82, 0x104, 83, 1), (416, 0x104, 416, 17)]),
    );
    session.assert_failed("Previous reporting mapping conflicts", false);
    assert_eq!(session.events[0]["reason"], "ownership-conflict");
    assert_eq!(changes(&sim), [(82, 2)]);
    assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x104, 0x115));
    assert!(session.journal().is_some());

    // The volatile mapping was reset together with the flags.
    set(&sim, 416, 0x104, 0);
    let journals = orphan(&[(416, 0x104, 86, 17)]);
    recover(&sim, &journals).unwrap();
    assert_eq!(journal(journals.path()), None);

    set(&sim, 416, 0x105, 83);
    let journals = orphan(&[(416, 0x104, 86, 17)]);
    assert!(
        recover(&sim, &journals)
            .unwrap_err()
            .is::<OwnershipConflict>()
    );
    assert!(journal(journals.path()).is_some());
    assert_eq!(sim.writes().len(), 1);

    // The mouse forgot the mapping, but nobody else took the button.
    set(&sim, 416, 0x105, 0);
    recover(&sim, &journals).unwrap();
    assert_eq!(flags(&sim, 416), 0x104);
    assert_eq!(journal(journals.path()), None);
}

#[test]
fn a_mapping_lost_just_before_the_diversion_does_not_leave_the_button_dead() {
    for at_start in [true, false] {
        let sim = sim();
        let reset = |sim: &Sim| {
            let fault = Fault::Meanwhile(|state| {
                state.mouse.reset_volatile();
                state.mouse.control(82).mapping = 0;
            });
            sim.lock().fail(REPROG_CONTROLS, 0x30, 0, 1, fault);
        };
        let session = if at_start {
            reset(&sim);
            Session::start(&sim, json!({"controls": [82, 416]}))
        } else {
            let mut session = Session::start(&sim, json!({"controls": [416]}));
            reset(&sim);
            session.configure(1, &[82], None, false);
            session
        };
        session.assert_failed(
            "did not confirm reporting configuration for control 82",
            true,
        );
        assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x104, 0x104));
        assert_eq!(session.journal(), None);
    }
}

#[test]
fn recovery_never_trusts_another_mouse_in_the_same_slot() {
    for reads in 0..3 {
        let sim = sim();
        // The other mouse happens to have the original flags.
        sim.lock().fail(
            REPROG_CONTROLS,
            0x20,
            reads,
            1,
            Fault::Meanwhile(|state| state.mouse.unit = OTHER_UNIT),
        );
        let journals = orphan(&[(416, 0x104, 416, 17)]);
        let before = journal(journals.path());
        let error = recover(&sim, &journals).unwrap_err().to_string();
        assert!(error.contains("identity"), "{error}");
        assert_eq!(journal(journals.path()), before);
        assert!(sim.writes().is_empty());
    }
    let sim = sim();
    sim.lock().mouse.unit = OTHER_UNIT;
    let error = recover(&sim, &TempDir::new().unwrap()).unwrap_err();
    assert!(error.to_string().contains("identity"));
}

#[test]
fn an_unreadable_journal_is_kept_and_blocks_the_start() {
    let sim = sim();
    let journals = orphan(&[(416, 0x104, 416, 17)]);
    let file = journal_file(journals.path()).unwrap();
    fs::write(&file, "{\"version\":1").unwrap();
    let session = Session::with_journals(&sim, json!({}), journals);
    session.assert_failed("Previous reporting record is unreadable or invalid", false);
    assert_eq!(fs::read_to_string(file).unwrap(), "{\"version\":1");
    assert!(sim.writes().is_empty());
}

// ---- buttons and movement

#[test]
fn malformed_and_foreign_notifications_are_ignored() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
    session.mouse(|state| {
        state.press(416);
        state.raw_xy(0, 0);
        state.notify(REPROG_CONTROLS, 0x00, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        state.notify(REPROG_CONTROLS, 0x10, &[0, 1, 0, 1, 1]);
        state.notify(REPROG_CONTROLS, 0x20, &[]);
        state.notify(HAPTIC, 0x00, &[]);
        state.notify(THUMB_WHEEL, 0x10, &[0, 1]);
        state.notify(THUMB_WHEEL, 0x00, &[0, 1, 0, 0, 4, 0]);
        state.notify(THUMB_WHEEL, 0x00, &[0, 1, 0, 0, 1, 0, 1]);
        let buttons = state.mouse.index(REPROG_CONTROLS);
        state.push(vec![0x10, support::SLOT, buttons, 0, 0, 0, 0]);
        state.push(vec![0x10, support::SLOT, 0, 0x1B, 0, 0, 0]);
        state.reply_number = 1;
        state.buttons(&[]);
        state.turn_thumb_wheel(1, 1, 1, 1);
        state.reply_number = support::SLOT;
        state.turn_thumb_wheel(i16::MIN, u16::MAX, 2, 3);
    });
    // A tick ends at the first report that is no notification; the node stays readable then.
    session.mouse(|_| {});
    assert_eq!(
        session.events[1..],
        [
            button(416, true),
            json!({"type": "thumb", "rotation": -32768, "timestamp": 65535, "status": 2, "flags": 3}),
        ]
    );
}

#[test]
fn movement_is_reported_only_while_the_ring_button_is_held() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
    session.mouse(|state| {
        state.buttons(&[416, 82]);
        state.buttons(&[416, 82]);
        state.raw_xy(-314, 107);
        state.buttons(&[82]);
        state.raw_xy(1, 1);
    });
    session.stop();
    assert_eq!(
        session.events[1..session.events.len() - 1],
        [
            button(82, true),
            button(416, true),
            motion(-314, 107),
            button(416, false),
            cancelled(82),
        ]
    );
}

#[test]
fn commands_must_be_known_objects() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    session.command(json!([]));
    session.command(json!({"op": 5}));
    assert_eq!(
        session.messages("error"),
        [
            "Command must be a JSON object",
            "Unknown command; use haptic or stop"
        ]
    );
    session.command(json!({"op": "stop", "id": 9}));
    assert_eq!(*session.restored(), true);
}

// ---- configure

#[test]
fn configurations_divert_and_give_back_exactly_their_buttons() {
    let sim = sim();
    let before = state(&sim);
    let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
    let diverted = |sim: &Sim| [82, 83, 416].map(|cid| flags(sim, cid));
    assert_eq!(diverted(&sim), [0x105, 0x104, 0x115]);
    for (id, controls, ring, expected) in [
        (1, &[83, 416][..], Some(416), [0x104, 0x105, 0x115]),
        (2, &[82, 416], Some(416), [0x105, 0x104, 0x115]),
        (3, &[416], None, [0x104, 0x104, 0x105]),
        (4, &[], None, [0x104, 0x104, 0x104]),
        (5, &[83], Some(83), [0x104, 0x115, 0x104]),
        (6, &[416], Some(416), [0x104, 0x104, 0x115]),
    ] {
        session.configure(id, controls, ring, false);
        assert_eq!(diverted(&sim), expected, "configuration {id}");
    }
    session.stop();
    assert_eq!(session.configured(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(*session.restored(), true);
    assert_eq!(state(&sim), before);
}

#[test]
fn a_button_given_back_during_the_session_belongs_to_the_next_program() {
    let request = json!({"controls": [83, 86], "ring_button": null, "raw_xy": false});
    for mapping in [86, 82] {
        let sim = sim();
        let native = flags(&sim, 83);
        set(&sim, 86, 0, 86);
        let mut session = Session::start(&sim, request.clone());
        session.configure(1, &[83], None, false);
        assert_eq!(session.configured(), [1]);
        set(&sim, 86, 1, mapping);
        session.wait(6000);
        session.stop();
        assert_eq!(*session.restored(), true, "{:?}", session.events);
        assert_eq!((flags(&sim, 83), flags(&sim, 86)), (native, 1));
        assert_eq!(session.journal(), None);
    }

    // Selected again it is recorded again, and its new owner is still noticed.
    let sim = sim();
    set(&sim, 86, 0, 86);
    let mut session = Session::start(&sim, request);
    let recorded = |session: &Session| {
        let journal = session.journal().unwrap();
        journal["controls"].as_array().unwrap().len()
    };
    for (id, controls, count) in [(1, &[83][..], 1), (2, &[83, 86], 2), (3, &[83], 1)] {
        session.configure(id, controls, None, false);
        assert_eq!(recorded(&session), count);
    }
    set(&sim, 86, 1, 82);
    session.configure(4, &[83, 86], None, false);
    session.assert_failed("Control 86 mapping changed", true);
    assert_eq!(flags(&sim, 86), 1);
}

#[test]
fn invalid_configurations_end_the_session_and_restore() {
    let command = |change: Json| {
        let mut command = json!({
            "op": "configure", "config_id": 2, "controls": [416], "ring_button": 416, "raw_xy": true,
        });
        for (key, value) in change.as_object().unwrap() {
            command[key] = value.clone();
        }
        command
    };
    for (command, message) in [
        (
            json!({"op": "configure", "config_id": 2}),
            "Invalid configure command",
        ),
        (
            command(json!({"config_id": true})),
            "Invalid configure command",
        ),
        (
            command(json!({"config_id": 1})),
            "Invalid configure command",
        ),
        (
            command(json!({"device_id": "other"})),
            "Invalid configure command",
        ),
        (command(json!({"controls": [80]})), "Only middle, back"),
        (
            command(json!({"raw_xy": 1})),
            "raw_xy must be a JSON boolean",
        ),
        (
            command(json!({"thumb_wheel": 1})),
            "thumb_wheel must be a JSON boolean",
        ),
    ] {
        let sim = sim();
        let before = state(&sim);
        let mut session = Session::start(&sim, json!({}));
        session.configure(1, &[416], Some(416), false);
        session.command(command);
        session.assert_failed(message, true);
        assert_eq!(state(&sim), before);
    }
}

#[test]
fn a_failed_configuration_restores_old_and_new_buttons() {
    for skip in 0..3 {
        let sim = sim();
        let before = state(&sim);
        let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
        sim.lock()
            .fail(REPROG_CONTROLS, 0x30, skip, 1, Fault::Reject(4));
        session.configure(1, &[83], Some(83), false);
        session.assert_failed("hardware error", true);
        assert!(session.configured().is_empty());
        assert_eq!(state(&sim), before);
    }
}

#[test]
fn a_configuration_waits_until_the_buttons_are_released() {
    // Pressed before the command, or while it reads the mouse.
    for early in [true, false] {
        let sim = sim();
        let mut session = Session::start(&sim, json!({"controls": [82, 416], "thumb_wheel": true}));
        let press = |state: &mut State| state.press(82);
        if early {
            session.mouse(press);
        } else {
            sim.lock()
                .fail(REPROG_CONTROLS, 0x20, 0, 1, Fault::Meanwhile(press));
        }
        let written = sim.writes().len();
        session.configure(1, &[416], None, true);
        session.wait(200);
        assert_eq!(sim.writes().len(), written);
        assert!(session.configured().is_empty());
        // The wheel keeps working meanwhile.
        session.mouse(|state| state.turn_thumb_wheel(5, 1, 1, 0));
        assert_eq!(session.of_type("thumb").len(), 1);
        session.mouse(|state| state.release(82));
        assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x104, 0x105));
        assert_eq!(
            session.of_type("button"),
            [&button(82, true), &button(82, false)]
        );
        assert_eq!(session.configured(), [1]);
    }
}

#[test]
fn a_press_during_the_change_is_cancelled_and_the_session_goes_on() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
    sim.lock().fail(
        REPROG_CONTROLS,
        0x30,
        0,
        1,
        Fault::Meanwhile(|state| state.buttons(&[82])),
    );
    session.configure(1, &[83, 416], Some(416), false);
    assert_eq!((flags(&sim, 82), flags(&sim, 83)), (0x104, 0x105));
    assert_eq!(session.events[1..3], [button(82, true), cancelled(82)]);
    assert_eq!(session.configured(), [1]);
    session.mouse(|state| state.press(83));
    assert_eq!(session.events.last(), Some(&button(83, true)));
}

#[test]
fn a_configuration_repairs_a_reset_but_not_a_foreign_change() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    sim.lock().mouse.reset_volatile();
    session.configure(1, &[83, 416], Some(416), false);
    assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x105, 0x115));
    assert_eq!(session.configured(), [1]);

    let written = changes(&sim).len();
    set(&sim, 416, 0x105, 0);
    session.configure(2, &[416], Some(416), false);
    session.assert_failed(
        "Control 416 reporting changed outside this integration",
        true,
    );
    assert_eq!(session.of_type("error")[0]["reason"], "ownership-conflict");
    assert_eq!(session.configured(), [1]);
    // The remaining diversion is given back, but raw XY never enabled again.
    assert!(
        changes(&sim)[written..]
            .iter()
            .all(|(_, change)| change & 0x10 == 0)
    );
}

// ---- sleep and lost replies

#[test]
fn a_reset_without_sleep_is_repaired_by_the_next_heartbeat() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
    session.mouse(|state| state.mouse.thumb[0] = 0);
    session.wait(5100);
    assert_eq!(sim.lock().mouse.thumb, [1, 0x01]);
    session.mouse(|state| state.mouse.control(416).reporting = 0x104);
    session.wait(5000);
    assert_eq!(flags(&sim, 416), 0x115);
    assert_eq!(session.messages("warning"), [RECONNECTED; 2]);
    assert!(session.of_type("error").is_empty());
}

#[test]
fn only_an_established_link_checks_the_mouse_at_once() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    let asked = requests(&sim);
    session.mouse(|state| state.link(false));
    session.wait(1000);
    assert_eq!(requests(&sim), asked);
    session.mouse(|state| state.link(true));
    assert_eq!(requests(&sim), asked + 2); // Ping and reporting.
    assert!(session.of_type("warning").is_empty());
}

#[test]
fn a_configuration_waits_for_a_sleeping_mouse() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    session.mouse(|state| state.sleep(Sleep::Silent));
    session.wait(5000);
    assert_eq!(session.messages("warning"), [ASLEEP]);
    session.configure(1, &[83], Some(83), false);
    assert!(session.configured().is_empty());
    session.mouse(State::wake);
    session.wait(5000);
    assert_eq!(session.messages("warning"), [ASLEEP, RECONNECTED]);
    assert_eq!(session.configured(), [1]);
    assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x115, 0x104));
}

#[test]
fn a_configuration_waits_for_a_mouse_that_has_just_fallen_asleep() {
    for sleep in [Sleep::Refused(9), Sleep::Silent] {
        let sim = sim();
        let mut session = Session::start(&sim, json!({}));
        session.wait(5100);
        session.mouse(|state| state.sleep(sleep));
        session.configure(1, &[83, 416], Some(416), false);
        assert_eq!(session.events.len(), 2, "{:?}", session.events);
        assert_eq!(session.messages("warning"), [ASLEEP]);
        session.mouse(State::wake);
        session.wait(5000);
        assert_eq!(session.configured(), [1]);
        assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x105, 0x115));
    }
}

#[test]
fn a_mapping_lost_by_switching_off_is_no_foreign_owner() {
    // While the button is diverted, and when it is added again later.
    for later in [false, true] {
        let sim = sim();
        let request = json!({"controls": [82, 416], "thumb_wheel": true});
        let mut session = Session::start(&sim, request);
        if later {
            session.configure(1, &[416], Some(416), true);
        }
        sim.lock().forget = |mouse| mouse.control(82).mapping = 0;
        session.mouse(|state| state.sleep(Sleep::Refused(9)));
        session.wait(5100);
        session.mouse(State::wake);
        session.wait(3000);
        if later {
            assert_eq!(flags(&sim, 82), 0x104);
            session.configure(2, &[82, 416], Some(416), true);
            assert_eq!(session.configured(), [1, 2]);
        }
        assert_eq!(session.messages("warning"), [ASLEEP, RECONNECTED]);
        assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x105, 0x115));
        assert_eq!(sim.lock().mouse.thumb[0], 1);
        session.stop();
        assert!(session.of_type("error").is_empty());
        assert_eq!((flags(&sim, 82), flags(&sim, 416)), (0x104, 0x104));
        assert_eq!(sim.lock().mouse.thumb[0], 0);
        assert_eq!(*session.restored(), true);
        assert_eq!(session.journal(), None);
    }
    // A real conflict on another button still ends the session.
    let sim = sim();
    let mut session = Session::start(&sim, json!({"controls": [82, 416]}));
    session.mouse(|state| {
        state.mouse.reset_volatile();
        state.mouse.control(82).mapping = 0;
        state.mouse.control(416).mapping = 83;
        state.link(true);
    });
    session.assert_failed("Control 416 mapping changed", true);
}

#[test]
fn a_foreign_diversion_that_the_mouse_forgot_is_not_restored() {
    for configure in [false, true] {
        let sim = sim();
        set(&sim, 83, 0x105, 0);
        let mut session = Session::start(&sim, json!({"controls": [83, 416]}));
        session.mouse(|state| state.sleep(Sleep::Refused(9)));
        session.wait(5100);
        session.mouse(State::wake);
        session.wait(3000);
        assert_eq!(session.messages("warning"), [ASLEEP, RECONNECTED]);
        assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x105, 0x115));
        if configure {
            session.configure(1, &[416], Some(416), false);
            assert_eq!(session.configured(), [1]);
            assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x104, 0x115));
        }
        session.stop();
        assert!(session.of_type("error").is_empty());
        assert_eq!((flags(&sim, 83), flags(&sim, 416)), (0x104, 0x104));
        assert_eq!(*session.restored(), true);
        assert_eq!(session.journal(), None);
    }
}

#[test]
fn one_lost_reply_waits_for_the_next_ping() {
    let lose = |sim: &Sim, times| {
        sim.lock()
            .fail(REPROG_CONTROLS, 0x20, 0, times, Fault::LoseReply);
    };
    // Lost replies with a good one between them are fine.
    let sim = self::sim();
    let mut session = Session::start(&sim, json!({}));
    for _ in 0..3 {
        lose(&sim, 1);
        session.wait(15_000);
    }
    assert_eq!(session.events.len(), 1);

    // The mouse fell asleep between the ping and the reading.
    lose(&sim, 1);
    session.wait(5000);
    session.mouse(|state| state.sleep(Sleep::Refused(9)));
    session.wait(2000);
    session.mouse(State::wake);
    session.wait(2000);
    assert_eq!(session.messages("warning"), [ASLEEP, RECONNECTED]);

    // An awake mouse that does not answer.
    lose(&sim, 2);
    session.wait(20_000);
    session.assert_failed("No live reporting reply for control 416", true);
}

// ---- haptic pulses

#[test]
fn an_invalid_waveform_does_not_block_the_next_pulse() {
    for invalid in [json!(true), json!(-1), json!(256), json!(20), Json::Null] {
        let sim = sim();
        let mut session = Session::start(&sim, json!({}));
        session.haptic(invalid);
        session.haptic(1);
        assert_eq!(session.of_type("warning").len(), 1);
        assert_eq!(session.events[1]["source"], "haptic");
        assert_eq!(sim.lock().mouse.played, [1]);
    }
}

#[test]
fn a_failed_pulse_warns_once_and_keeps_the_buttons() {
    for (function, fault, message) in [
        (0x00, Fault::Reject(5), "HID++ error 0x05, request 0x1009"),
        (
            0x00,
            Fault::LoseReply,
            "did not report its haptic feedback capability",
        ),
        (
            0x10,
            Fault::LoseReply,
            "did not report its haptic feedback state",
        ),
        (
            0x10,
            Fault::Answer(vec![0, 50, 0]),
            "turned off on the mouse",
        ),
        (0x40, Fault::Reject(5), "HID++ error 0x05, request 0x1049"),
        (
            0x40,
            Fault::LoseRequest,
            "Device did not acknowledge haptic playback.",
        ),
    ] {
        let sim = sim();
        let mut session = Session::start(&sim, json!({}));
        sim.lock().fail(HAPTIC, function, 0, 9, fault);
        for _ in 0..3 {
            session.haptic(0);
        }
        session.mouse(|state| {
            state.press(416);
            state.raw_xy(8, -5);
        });
        assert_eq!(session.events.len(), 4, "{message}");
        let warning = session.events[1]["message"].as_str().unwrap();
        assert!(warning.contains("Mouse integration remains enabled"));
        assert!(warning.contains(message), "{warning}");
        assert_eq!(session.events[2..], [button(416, true), motion(8, -5)]);
        assert!(sim.lock().mouse.played.is_empty());
        session.stop();
        assert_eq!(*session.restored(), true);
    }
}

#[test]
fn a_lost_identity_reply_skips_only_one_pulse() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    sim.lock().fail(0x0003, 0x00, 0, 1, Fault::LoseReply);
    session.haptic(0);
    assert!(sim.lock().mouse.played.is_empty());
    session.wait(3000);
    session.haptic(0);
    assert_eq!(sim.lock().mouse.played, [0]);
    let warnings = session.messages("warning");
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("Mouse identity is unavailable"));
    assert_eq!(warnings[1], "Haptic feedback is available again.");
}

#[test]
fn pulses_return_when_haptics_are_turned_on_again() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    session.haptic(0);
    sim.lock().mouse.haptic[0] = 0;
    // The state is only asked for after a failure.
    sim.lock().fail(HAPTIC, 0x40, 0, 1, Fault::Reject(9));
    for _ in 0..4 {
        session.haptic(0);
        session.wait(2000);
    }
    sim.lock().mouse.haptic[0] = 1;
    session.wait(2000);
    session.haptic(0);
    assert_eq!(sim.lock().mouse.played, [0, 0]);
    assert_eq!(session.of_type("warning").len(), 2);
}

#[test]
fn only_a_confirmed_missing_feature_is_never_asked_for_again() {
    for (lost, lookups) in [(false, 1), (true, 3)] {
        let sim = sim();
        let mut session = Session::start(&sim, json!({}));
        sim.lock().mouse.missing = vec![HAPTIC];
        if lost {
            sim.lock().fail(0x0000, 0x00, 0, 9, Fault::LoseReply);
        }
        let asked = requests(&sim);
        for _ in 0..3 {
            session.haptic(0);
            session.wait(3500);
        }
        let sim = sim.lock();
        let found = sim.requests[asked..]
            .iter()
            .filter(|report| report[2..6] == [0, SOFTWARE_ID, 0x19, 0xB0])
            .count();
        assert_eq!(found, lookups);
        assert_eq!(session.of_type("warning").len(), 1);
    }
}

#[test]
fn waking_up_ends_the_haptic_pause() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({}));
    session.wait(4000);
    sim.lock().fail(HAPTIC, 0x40, 0, 1, Fault::Reject(8));
    session.haptic(0);
    session.mouse(|state| state.sleep(Sleep::Refused(9)));
    session.wait(1000);
    let asked = requests(&sim);
    session.haptic(0); // Never sent to a sleeping mouse.
    assert_eq!(requests(&sim), asked);
    session.mouse(State::wake);
    session.wait(1000);
    session.haptic(0); // 2 s after the failure.
    assert_eq!(sim.lock().mouse.played, [0]);
}

// ---- thumb wheel

#[test]
fn the_thumb_wheel_is_diverted_and_given_back() {
    let sim = sim();
    let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
    let wheel = &session.events[0]["thumb_wheel"];
    assert_eq!(wheel["diverted"], true);
    assert_eq!(wheel["native_resolution"], 18);
    session.configure(1, &[416], Some(416), false);
    session.configure(2, &[416], Some(416), true);
    // Inversion, touch and proximity are not ours and may change at any time.
    session.mouse(|state| state.mouse.thumb = [0x41, 0x06]);
    session.stop();
    let diverted: Vec<_> = session
        .of_type("configured")
        .iter()
        .map(|event| event["thumb_wheel"]["diverted"].clone())
        .collect();
    assert_eq!(diverted, [false, true]);
    assert_eq!(
        thumb_changes(&sim),
        [[1, 0x01], [0, 0x01], [1, 0x01], [0x40, 0x06]]
    );
    assert_eq!(*session.restored(), true);
}

#[test]
fn the_thumb_wheel_is_checked_before_any_button_changes() {
    let sim = sim();
    sim.lock().mouse.thumb_info = [0; 8];
    let session = Session::start(&sim, json!({"thumb_wheel": true}));
    session.assert_failed("Thumb-wheel resolutions or direction are invalid", true);
    assert!(sim.writes().is_empty());

    let sim = self::sim();
    sim.lock().mouse.thumb = [1, 0];
    let session = Session::start(&sim, json!({"thumb_wheel": true}));
    session.assert_failed("already diverted by another owner", true);
    assert!(sim.writes().is_empty());
    assert_eq!(session.events[0]["reason"], "ownership-conflict");

    // Taken over by another program after we gave it back.
    let sim = self::sim();
    let mut session = Session::start(&sim, json!({"thumb_wheel": true}));
    session.configure(1, &[416], Some(416), false);
    sim.lock().mouse.thumb[0] = 1;
    let written = sim.writes().len();
    session.configure(2, &[416], Some(416), true);
    session.assert_failed("Thumb reporting changed outside this integration", true);
    // The journal still lists the wheel, so stopping gives it back.
    assert_eq!(sim.lock().mouse.thumb[0], 0);
    assert_eq!(thumb_changes(&sim).len(), 3);
    assert!(sim.writes().len() > written);
}

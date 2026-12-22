mod support;

use std::{
    cell::RefCell,
    fs,
    io::{self, PipeReader, PipeWriter, Write},
    path::Path,
    rc::Rc,
    time::Duration,
};

use anyhow::{Context, Result};
use mx4_core::reporting::Ownership;
use mx4_device::{
    engine::Engine,
    hidpp::SOFTWARE_ID,
    hidraw::Connection::{Bluetooth, Bolt},
};
use serde_json::{Value as Json, json};
use support::{BLUETOOTH_ID, BOLT_ID, Fault, IDENTITY, Mouse, Sim, Sleep, State};

type Scenarios = serde_json::Map<String, Json>;

fn golden(file: &str) -> Result<Scenarios> {
    Ok(serde_json::from_str(file)?)
}

fn engine(sim: &Sim, journals: &Path) -> Engine {
    Engine::new(sim.hardware(), journals, std::io::sink())
}

fn journal(directory: &Path) -> Result<Option<Json>> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            return Ok(Some(serde_json::from_slice(&fs::read(path)?)?));
        }
    }
    Ok(None)
}

fn write_journal(directory: &Path, record: &Json) -> Result<()> {
    let ownership = Ownership::acquire(IDENTITY, directory)?;
    let word = |value: &Json| {
        value
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .context("number")
    };
    for control in record["controls"].as_array().context("controls")? {
        let [cid, flags, mapping, touched] = [
            word(&control["cid"])?,
            word(&control["flags"])?,
            word(&control["mapping"])?,
            word(&control["touched"])?,
        ];
        ownership.touch(cid, flags, mapping, touched)?;
    }
    if let Some(thumb) = record.get("thumb") {
        ownership.touch_thumb(serde_json::from_value(thumb["original"].clone())?)?;
    }
    Ok(())
}

fn without_time(response: &Json) -> Json {
    let mut response = response.clone();
    let remove = |entry: &mut Json| {
        let time = entry
            .as_object_mut()
            .and_then(|entry| entry.shift_remove("battery_observed_at"));
        if let Some(time) = time {
            assert_eq!(time.is_null(), entry["battery_percent"].is_null());
        }
    };
    remove(&mut response);
    let devices = response.get_mut("devices").and_then(Json::as_array_mut);
    for device in devices.into_iter().flatten() {
        remove(device);
    }
    response
}

fn compare(
    name: &str,
    scenario: &Json,
    expected: Json,
    setup: impl FnOnce(&mut State),
) -> Result<()> {
    let connection = if scenario["transport"] == "bolt" {
        Bolt
    } else {
        Bluetooth
    };
    let sim = Sim::with(connection, Mouse::from_recording(&scenario["mouse_before"]));
    setup(&mut sim.lock());
    let journals = tempfile::tempdir()?;
    if !scenario["journal_before"].is_null() {
        write_journal(journals.path(), &scenario["journal_before"])?;
    }
    let mut request = scenario["request"].clone();
    request["id"] = 5.into();
    let mut response = engine(&sim, journals.path()).handle(&request);
    assert_eq!(
        response
            .as_object_mut()
            .and_then(|reply| reply.shift_remove("id")),
        Some(json!(5)),
        "{name}"
    );
    assert_eq!(without_time(&response), without_time(&expected), "{name}");
    let writes: Vec<String> = sim
        .writes()
        .iter()
        .map(|report| report.iter().map(|byte| format!("{byte:02x}")).collect())
        .collect();
    let recorded: Vec<String> = scenario["trace"]
        .as_array()
        .context("trace")?
        .iter()
        .filter(|item| item[1] == ">" && item[4] == "write")
        .filter_map(|item| {
            let mut report = item[2].as_str()?.to_owned();
            report.replace_range(7..8, &format!("{SOFTWARE_ID:x}"));
            Some(report)
        })
        .collect();
    assert_eq!(writes, recorded, "{name}");
    assert_eq!(
        sim.lock().mouse.to_recording(),
        scenario["mouse_after"],
        "{name}"
    );
    assert_eq!(
        journal(journals.path())?.unwrap_or_default(),
        scenario["journal_after"],
        "{name}"
    );
    Ok(())
}

fn offline(id: &str, path: &str, number: u8) -> Json {
    json!({
        "id": id, "name": "MX Master 4", "online": false, "path": path, "number": number, "battery": null,
        "battery_percent": null, "stable_id": null, "identity_source": null,
        "easy_switch": {"supported": false, "count": 0, "current": null, "hosts": []}, "settings": [],
    })
}

fn diagnostic(message: &str) -> Json {
    json!([{"path": "/dev/hidraw7", "message": message, "permission_denied": false}])
}

#[test]
fn scans_equal_the_recordings() -> Result<()> {
    for (name, scenario) in golden(include_str!("golden/scan.json"))? {
        let mut expected = scenario["response"].clone();
        let lost = |id, path, number| json!({"ok": true, "devices": [offline(id, path, number)], "diagnostics": []});
        match name.as_str() {
            "no_device" => continue,
            "asleep_error_8" => expected = lost(BOLT_ID, "/dev/hidraw7", 2),
            "bluetooth_silent" => expected = lost(BLUETOOTH_ID, "/dev/hidraw9", 255),
            _ => {}
        }
        compare(&name, &scenario, expected, |state| match name.as_str() {
            "access_denied_bolt" | "access_denied_bluetooth" => {
                state.open_error = Some(libc::EACCES)
            }
            "asleep_error_8" => state.asleep = Some(Sleep::Refused(8)),
            "asleep_error_9" => state.asleep = Some(Sleep::Refused(9)),
            "asleep_silent" | "bluetooth_silent" => state.asleep = Some(Sleep::Silent),
            "bluetooth_reply_index_00" => state.reply_number = 0,
            "other_mouse" => state.mouse.name = "MX Master 3S".into(),
            "business_name" => state.mouse.name = "MX Master 4 for Business".into(),
            "features_missing" => state.mouse.missing = vec![0x19B0, 0x19C0, 0x1814, 0x1004],
            "invalid_unit_id" => state.mouse.unit = [0; 4],
            _ => {}
        })?;
    }
    Ok(())
}

#[test]
fn writes_equal_the_recordings() -> Result<()> {
    for (name, scenario) in golden(include_str!("golden/write.json"))? {
        compare(
            &name,
            &scenario,
            scenario["response"].clone(),
            |state| match name.as_str() {
                "refused_unsupported" => state.mouse.missing = vec![0x19B0],
                "refused_offline" => state.asleep = Some(Sleep::Refused(9)),
                _ => {}
            },
        )?;
    }
    Ok(())
}

#[test]
fn targeted_requests_equal_the_recordings() -> Result<()> {
    for (name, scenario) in golden(include_str!("golden/target.json"))? {
        compare(
            &name,
            &scenario,
            scenario["response"].clone(),
            |state| match name.as_str() {
                "battery_lost" => state.fail(0x1004, 0x10, 0, 1, Fault::LoseRequest),
                "battery_offline" => state.asleep = Some(Sleep::Refused(9)),
                "recover_ack_lost" => state.fail(0x1B04, 0x30, 0, 1, Fault::LoseReply),
                "recover_set_lost" => state.fail(0x1B04, 0x30, 0, 2, Fault::LoseRequest),
                _ => {}
            },
        )?;
    }
    Ok(())
}

#[test]
fn failures_equal_the_recordings_with_readable_texts() -> Result<()> {
    const DPI: u16 = 0x2201;
    for (name, scenario) in golden(include_str!("golden/errors.json"))? {
        let mut expected = scenario["response"].clone();
        let readable = match name.as_str() {
            "error20_scan_dpi" => Some(
                "dpi: The mouse rejected this request with a device-specific error. (HID++ error 0x05, request 0x0F29)",
            ),
            "error20_scan_battery" => {
                Some("Battery: The mouse is busy. Try again. (HID++ error 0x08, request 0x0819)")
            }
            "error20_scan_control" => Some(
                "reprogrammable-keys: The mouse rejected a request parameter. (HID++ error 0x02, request 0x0919)",
            ),
            "lost_scan_smart_shift" => Some("smart-shift: smart-shift: no live value received"),
            "lost_scan_lookup" => Some("dpi: No reply from device."),
            _ => None,
        };
        if let Some(message) = readable {
            expected["diagnostics"] = diagnostic(message);
        }
        match name.as_str() {
            "error20_write" => {
                expected["error"] = "The mouse rejected a value outside its supported range. \
                     (HID++ error 0x03, request 0x0F39)"
                    .into();
            }
            "error20_write_force" => {
                expected["error"] =
                    "The mouse rejected this request with a device-specific error. \
                     (HID++ error 0x05, request 0x1139)"
                        .into();
            }
            "receiver_unplugged" => {
                expected["devices"] = json!([offline(BOLT_ID, "/dev/hidraw7", 2)]);
                expected["diagnostics"] = diagnostic(
                    "dpi: The connection to the mouse was lost: Input/output error (os error 5)",
                );
            }
            _ => {}
        }
        compare(&name, &scenario, expected, |state| {
            let foreign = || {
                let long = |start: &[u8]| {
                    let mut report = start.to_vec();
                    report.resize(20, 0);
                    report
                };
                vec![
                    long(&[0x11, 2, 15, 0x2B, 0, 9, 9]),
                    long(&[0x11, 2, 0xFF, 15, 0x3B, 5]),
                    long(&[0x11, 2, 15, 0x10 | SOFTWARE_ID, 9]),
                    long(&[0x11, 2, 9, 0, 1, 0xA0]),
                    long(&[0x11, 3, 15, 0x20 | SOFTWARE_ID, 0, 9, 9]),
                    vec![0x20; 15],
                    vec![0x10, 0xFF, 0x81, 2, 0, 1, 0],
                ]
            };
            let other_unit = [&[3], &[0xA1, 0xB2, 0xC3, 0xD4][..], &[0; 11]].concat();
            match name.as_str() {
                "error20_scan_dpi" => state.fail(DPI, 0x20, 0, 1, Fault::Reject(5)),
                "error20_scan_battery" => state.fail(0x1004, 0x10, 0, 1, Fault::Reject(8)),
                "error10_scan_dpi" => state.fail(DPI, 0x20, 0, 1, Fault::Refuse(9)),
                "lost_scan_dpi" => state.fail(DPI, 0x20, 0, 1, Fault::LoseRequest),
                "lost_scan_smart_shift" => state.fail(0x2111, 0x10, 0, 1, Fault::LoseRequest),
                "lost_scan_lookup" => state.fail(0, 0x00, 5, 1, Fault::LoseRequest),
                "lost_scan_ping" => state.fail(0, 0x10, 0, 1, Fault::LoseRequest),
                "lost_scan_identity" => state.fail(0x0003, 0x00, 0, 1, Fault::LoseRequest),
                "error20_scan_control" => state.fail(0x1B04, 0x10, 3, 1, Fault::Reject(2)),
                "error20_write" => state.fail(DPI, 0x30, 0, 1, Fault::Reject(3)),
                "error20_write_force" => state.fail(0x19C0, 0x30, 0, 1, Fault::Reject(5)),
                "error10_write" => state.fail(DPI, 0x30, 0, 1, Fault::Refuse(9)),
                "lost_write" => state.fail(DPI, 0x30, 0, 1, Fault::LoseRequest),
                "lost_ack" => state.fail(DPI, 0x30, 0, 1, Fault::LoseReply),
                "lost_readback" => state.fail(DPI, 0x20, 1, 1, Fault::LoseRequest),
                "readback_differs" => {
                    state.fail(DPI, 0x30, 0, 1, Fault::Answer(vec![0, 6, 0x40]));
                }
                "lost_related" => state.fail(0x2111, 0x10, 2, 1, Fault::LoseRequest),
                "lost_identity_before_write" => state.fail(3, 0x00, 2, 1, Fault::LoseRequest),
                "slot_reused_before_write" => state.fail(3, 0x00, 2, 1, Fault::Answer(other_unit)),
                "receiver_unplugged" => {
                    let unplug = Fault::Meanwhile(|state| state.unplugged = true);
                    state.fail(DPI, 0x20, 0, 1, unplug);
                }
                "foreign_replies_read" | "foreign_replies_write" | "foreign_replies_ping" => {
                    state.before_reply = foreign();
                }
                _ => panic!("unknown scenario {name}"),
            }
        })
        .with_context(|| name.clone())?;
    }
    Ok(())
}

#[derive(Clone, Default)]
struct Output(Rc<RefCell<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Output {
    fn take(&self) -> Result<Vec<Json>> {
        let bytes = std::mem::take(&mut *self.0.borrow_mut());
        let lines = bytes.split_inclusive(|byte| *byte == b'\n');
        Ok(lines
            .map(serde_json::from_slice)
            .collect::<Result<_, _>>()?)
    }
}

struct Fixture {
    sim: Sim,
    engine: Engine,
    output: Output,
    journals: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let sim = Sim::new(Bolt);
        let output = Output::default();
        let journals = tempfile::tempdir()?;
        let engine = Engine::new(sim.hardware(), journals.path(), output.clone());
        Ok(Self {
            sim,
            engine,
            output,
            journals,
        })
    }

    fn listen(&mut self) -> Result<()> {
        let request = json!({"id": 7, "op": "listen", "device_id": BOLT_ID, "expected_stable_id": IDENTITY,
            "controls": [83, 416], "ring_button": 416, "raw_xy": true, "thumb_wheel": true});
        assert_eq!(self.engine.handle(&request), json!({"id": 7, "ok": true}));
        let events = self.output.take()?;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["type"], "ready");
        assert_eq!(events[0]["session"], 7);
        assert_eq!(events[0]["controls"], json!([83, 416]));
        assert!(self.diverted());
        Ok(())
    }

    fn diverted(&self) -> bool {
        let mouse = &mut self.sim.lock().mouse;
        let thumb = mouse.thumb[0] & 1 != 0;
        let buttons = mouse
            .controls
            .iter()
            .any(|control| control.reporting & 0x11 != 0);
        assert_eq!(buttons, thumb, "half of the reporting is ours");
        buttons
    }

    fn assert_restored(&self) -> Result<()> {
        assert!(!self.diverted());
        assert_eq!(journal(self.journals.path())?, None);
        Ok(())
    }
}

fn write(setting: &str, value: Json) -> Json {
    json!({"id": 8, "op": "write", "device_id": BOLT_ID, "expected_stable_id": IDENTITY, "setting": setting,
        "value": value})
}

fn button(control: u16, pressed: bool) -> Json {
    json!({"type": "button", "control": control, "pressed": pressed, "session": 7})
}

#[test]
fn settings_work_while_the_buttons_report_on_the_same_handle() -> Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.listen()?;
    fixture.sim.lock().press(416);
    let scan = fixture.engine.handle(&json!({"id": 9, "op": "scan"}));
    assert_eq!(
        scan["devices"][0]["settings"].as_array().map(Vec::len),
        Some(11)
    );
    assert_eq!(fixture.output.take()?, [button(416, true)]);

    fixture.sim.lock().release(416);
    let reply = fixture.engine.handle(&write("dpi", json!(1600)));
    assert_eq!(reply, json!({"id": 8, "ok": true, "value": 1600}));
    fixture.engine.tick();
    assert_eq!(fixture.output.take()?, [button(416, false)]);
    let battery =
        json!({"id": 1, "op": "battery", "device_id": BOLT_ID, "expected_stable_id": IDENTITY});
    assert_eq!(fixture.engine.handle(&battery)["battery_percent"], 85);

    let mut remap = write("reprogrammable-keys", json!(86));
    remap["key"] = 83.into();
    let mut switch = battery.clone();
    switch["op"] = "switch_host".into();
    switch["index"] = 1.into();
    let mut recover = battery;
    recover["op"] = "recover".into();
    for request in [remap, switch, recover] {
        let reply = fixture.engine.handle(&request);
        assert_eq!(
            reply["error"],
            "Mouse reporting is already owned by another active listener; stop it first.",
            "{request}"
        );
    }
    assert_eq!(
        fixture.sim.lock().opened.len(),
        1,
        "a second handle was opened"
    );
    assert!(fixture.diverted());

    fixture.engine.stop();
    assert_eq!(
        fixture.output.take()?,
        [json!({"type": "stopped", "restored": true, "session": 7})]
    );
    fixture.assert_restored()?;
    assert_eq!(
        fixture.engine.handle(&write("dpi", json!(800)))["value"],
        800
    );
    assert_eq!(fixture.sim.lock().opened.len(), 2);
    Ok(())
}

#[test]
fn a_session_answers_its_commands_and_refuses_a_second_one() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let configure = json!({"id": 10, "op": "configure", "config_id": 1, "controls": [86], "ring_button": null,
        "raw_xy": false});
    let haptic = json!({"id": 11, "op": "haptic", "waveform": 5});
    for request in [&configure, &haptic] {
        let reply = fixture.engine.handle(request);
        assert_eq!(reply["error"], "Mouse integration is not running.");
    }
    assert_eq!(
        fixture.engine.handle(&json!({"id": 1, "op": "stop"})),
        json!({"id": 1, "ok": true}),
        "stopping twice is no error"
    );
    for (request, error) in [
        (
            json!({"op": "listen", "device_id": BOLT_ID}),
            "An integer request id is required",
        ),
        (
            json!({"id": 2, "op": "listen"}),
            "A valid device_id from discovery is required",
        ),
        (
            json!({"id": 2, "op": "listen", "device_id": BOLT_ID, "controls": [80]}),
            "Only middle, back, forward, gesture, shift, and haptic controls can be diverted",
        ),
    ] {
        assert_eq!(fixture.engine.handle(&request)["error"], error);
    }
    assert_eq!(fixture.output.take()?, Vec::<Json>::new());
    assert!(fixture.sim.lock().opened.is_empty());

    fixture.listen()?;
    let second = json!({"id": 12, "op": "listen", "device_id": BOLT_ID});
    assert_eq!(
        fixture.engine.handle(&second)["error"],
        "Mouse integration is already running."
    );
    assert_eq!(
        fixture.engine.handle(&haptic),
        json!({"id": 11, "ok": true})
    );
    assert_eq!(fixture.sim.lock().mouse.played, [5]);
    assert_eq!(
        fixture.engine.handle(&configure),
        json!({"id": 10, "ok": true})
    );
    let events = fixture.output.take()?;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        (
            &events[0]["type"],
            &events[0]["config_id"],
            &events[0]["session"]
        ),
        (&json!("configured"), &json!(1), &json!(7))
    );
    Ok(())
}

#[test]
fn an_unplugged_receiver_ends_the_session_but_not_the_process() -> Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.listen()?;
    fixture.sim.lock().press(83);
    fixture.engine.tick();
    fixture.sim.lock().unplugged = true;
    fixture.engine.tick();
    let events = fixture.output.take()?;
    let types: Vec<_> = events.iter().map(|event| event["type"].as_str()).collect();
    assert_eq!(
        types,
        [
            Some("button"),
            Some("button"),
            Some("error"),
            Some("stopped")
        ]
    );
    assert_eq!(events[1]["cancelled"], true);
    assert_eq!(events[3]["restored"], false);
    let scan = fixture.engine.handle(&json!({"id": 1, "op": "scan"}));
    assert_eq!(scan["devices"], json!([]));

    fixture.sim.lock().unplugged = false;
    assert!(journal(fixture.journals.path())?.is_some());
    fixture.listen()?;
    fixture.engine.stop();
    fixture.assert_restored()
}

#[test]
fn a_mouse_that_falls_asleep_during_a_scan_costs_one_timeout() -> Result<()> {
    let sim = Sim::new(Bolt);
    let journals = tempfile::tempdir()?;
    let mut engine = engine(&sim, journals.path());
    let scan = json!({"id": 1, "op": "scan"});
    for (feature, function) in [(0x2111, 0x10), (0x0000, 0x10)] {
        let skip = usize::from(feature == 0);
        sim.lock()
            .fail(feature, function, skip, 99, Fault::LoseRequest);
    }
    let reply = engine.handle(&scan);
    assert_eq!(
        without_time(&reply["devices"][0]),
        offline(BOLT_ID, "/dev/hidraw7", 2)
    );
    assert_eq!(
        reply["diagnostics"],
        diagnostic("smart-shift: smart-shift: no live value received")
    );
    assert_eq!(sim.elapsed(), Duration::from_secs(8));
    Ok(())
}

#[test]
fn one_unreadable_setting_hides_nothing_else() -> Result<()> {
    let sim = Sim::new(Bolt);
    let journals = tempfile::tempdir()?;
    let other_control = Fault::Answer(vec![0, 80, 0, 0, 0]);
    sim.lock().fail(0x1B04, 0x20, 1, 1, other_control);
    let reply = engine(&sim, journals.path()).handle(&json!({"id": 1, "op": "scan"}));
    assert_eq!(
        reply["diagnostics"],
        diagnostic("reprogrammable-keys: Reporting reply identifies another control: 80")
    );
    let settings = reply["devices"][0]["settings"].as_array();
    assert_eq!(settings.map(Vec::len), Some(10));
    Ok(())
}

#[test]
fn invalid_requests_change_nothing() -> Result<()> {
    let sim = Sim::new(Bolt);
    let journals = tempfile::tempdir()?;
    let mut engine = engine(&sim, journals.path());
    for request in [
        json!(null),
        json!([]),
        json!("scan"),
        json!({}),
        json!({"op": "shell"}),
        json!({"op": 1}),
    ] {
        let reply = engine.handle(&request);
        assert_eq!(
            reply["error"], "Unknown operation; use scan or write",
            "{request}"
        );
    }
    let without = |field: &str| {
        let mut request = write("dpi", json!(1600));
        request
            .as_object_mut()
            .map(|fields| fields.shift_remove(field));
        request
    };
    for (request, error) in [
        (without("device_id"), "A valid device_id is required"),
        (
            without("setting"),
            "Setting is not supported by this application",
        ),
        (without("value"), "A setting value is required"),
        (
            json!({"op": "battery", "device_id": BOLT_ID}),
            "A verified expected mouse identity is required",
        ),
        (
            json!({"op": "recover", "expected_stable_id": IDENTITY}),
            "A valid device_id is required",
        ),
    ] {
        assert_eq!(engine.handle(&request)["error"], error, "{request}");
    }
    assert!(sim.lock().opened.is_empty());
    let mut unknown = write("dpi", json!(1600));
    unknown["expected_stable_id"] = Json::Null;
    assert_eq!(
        engine.handle(&unknown)["error"],
        "A verified expected mouse identity is required"
    );
    unknown["device_id"] = r#"["/dev/hidraw7",3]"#.into();
    assert_eq!(
        engine.handle(&unknown)["error"],
        "Device is unavailable; scan again"
    );
    for index in [
        json!(true),
        json!(-1),
        json!(2),
        json!(3),
        json!(null),
        json!("1"),
    ] {
        let request = json!({"op": "switch_host", "device_id": BOLT_ID, "expected_stable_id": IDENTITY,
            "index": index});
        assert_eq!(engine.handle(&request)["ok"], false, "{index}");
    }
    assert_eq!(sim.writes(), Vec::<Vec<u8>>::new());
    assert_eq!(engine.handle(&without("expected_stable_id"))["ok"], true);
    Ok(())
}

#[test]
fn a_related_setting_that_cannot_be_discovered_needs_a_refresh() -> Result<()> {
    let sim = Sim::new(Bolt);
    let journals = tempfile::tempdir()?;
    let mut engine = engine(&sim, journals.path());
    sim.lock().fail(0, 0x00, 3, 1, Fault::LoseRequest);
    let reply = engine.handle(&write("scroll-ratchet-torque", json!(60)));
    assert_eq!(
        reply,
        json!({"id": 8, "ok": true, "value": 60, "refresh_required": true})
    );
    Ok(())
}

struct Watch<F>(F);

impl<F: FnMut(&str) -> io::Result<()>> Write for Watch<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (self.0)(&String::from_utf8_lossy(bytes))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn pipes() -> Result<((PipeReader, PipeWriter), (PipeReader, PipeWriter))> {
    Ok((io::pipe()?, io::pipe()?))
}

const LISTEN: &str =
    r#"{"id":7,"op":"listen","device_id":"[\"/dev/hidraw7\",2]","controls":[416]}"#;

fn kinds(output: &[Json]) -> Vec<Json> {
    let kind = |line: &Json| line.get("type").unwrap_or(&line["id"]).clone();
    output.iter().map(kind).collect()
}

#[test]
fn requests_from_the_input_are_answered_in_order_until_it_ends() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let ((input, mut parent), (signals, _keep)) = pipes()?;
    writeln!(
        parent,
        "{LISTEN}\n{{broken\n{}",
        write("haptic-level", json!(30))
    )?;
    writeln!(parent, r#"{{"id":9,"op":"stop"}}"#)?;
    write!(parent, "{LISTEN}")?;
    drop(parent);
    fixture.engine.run(input, signals)?;
    let output = fixture.output.take()?;
    let stopped = json!("stopped");
    assert_eq!(
        kinds(&output),
        [
            json!("ready"),
            json!(7),
            json!(null),
            json!(8),
            stopped.clone(),
            json!(9),
            json!("ready"),
            json!(7),
            stopped
        ]
    );
    assert_eq!(output[8]["restored"], true, "the end of the input restores");
    fixture.assert_restored()
}

#[test]
fn a_scan_lets_waiting_session_commands_through_and_plays_only_the_newest_pulse() -> Result<()> {
    const FIRST_READ: usize = 4096;
    let mut fixture = Fixture::new()?;
    fixture.listen()?;
    let ((input, mut parent), (signals, _keep)) = pipes()?;
    writeln!(parent, "{:<1$}", r#"{"id":1,"op":"scan"}"#, FIRST_READ - 1)?;
    for waveform in 2..5 {
        writeln!(
            parent,
            r#"{{"id":{waveform},"op":"haptic","waveform":{waveform}}}"#
        )?;
    }
    writeln!(
        parent,
        r#"{{"id":5,"op":"configure","config_id":1,"controls":[86],"ring_button":null,"raw_xy":false}}"#
    )?;
    drop(parent);
    fixture.engine.run(input, signals)?;
    assert_eq!(
        kinds(&fixture.output.take()?),
        [
            json!(2),
            json!(3),
            json!(4),
            json!("configured"),
            json!(5),
            json!(1),
            json!("stopped")
        ]
    );
    assert_eq!(fixture.sim.lock().mouse.played, [4]);
    fixture.assert_restored()
}

#[test]
fn a_stop_does_not_overtake_the_listen_request_before_it() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let ((input, mut parent), (signals, _keep)) = pipes()?;
    writeln!(parent, r#"{{"id":1,"op":"scan"}}"#)?;
    writeln!(parent, "{LISTEN}")?;
    writeln!(parent, r#"{{"id":9,"op":"stop"}}"#)?;
    drop(parent);
    fixture.engine.run(input, signals)?;
    assert_eq!(
        kinds(&fixture.output.take()?),
        [
            json!(1),
            json!("ready"),
            json!(7),
            json!("stopped"),
            json!(9)
        ]
    );
    fixture.assert_restored()
}

#[test]
fn a_signal_or_a_vanished_window_restores_the_buttons() -> Result<()> {
    let mut fixture = Fixture::new()?;
    for vanished in [false, true] {
        let ((input, mut parent), (signals, mut signal)) = pipes()?;
        let sim = fixture.sim.clone();
        let seen = Rc::new(RefCell::new(false));
        let ready = seen.clone();
        let output = Watch(move |message: &str| {
            if message.contains("ready") {
                assert!(sim.lock().mouse.control(416).reporting & 1 != 0);
                *ready.borrow_mut() = true;
                if vanished {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                signal.write_all(b"x")?;
            }
            Ok(())
        });
        fixture.engine = Engine::new(fixture.sim.hardware(), fixture.journals.path(), output);
        writeln!(parent, "{LISTEN}")?;
        fixture.engine.run(input, signals)?;
        assert!(*seen.borrow());
        fixture.assert_restored()?;
    }
    Ok(())
}

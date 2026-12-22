//! Finding the mouse, talking to it and changing its settings, against the simulated mouse.

mod support;

use std::time::Duration;

use anyhow::{Context, Result};
use mx4_device::{
    errors::HidppError,
    features::{self, Capability, DIVERTED, RAW_XY, Setting, Value},
    hidpp::{Device, LINK_NOTIFICATION, Notification, ONE_SHOT_SOFTWARE_ID, SOFTWARE_ID},
    hidraw::Connection::{self, Bluetooth, Bolt},
    receiver::{self, Diagnostic},
    thumb_wheel,
};
use serde_json::{Value as Json, json};
use support::{BLUETOOTH_ID, BOLT_ID, Fault, IDENTITY, Mouse, SLOT, Sim, Sleep, State};

const REPROG: u16 = features::REPROG_CONTROLS;
const DPI: u16 = features::ADJUSTABLE_DPI;

fn golden(file: &str) -> Result<serde_json::Map<String, Json>> {
    Ok(serde_json::from_str(file)?)
}

fn connection(scenario: &Json) -> Connection {
    if scenario["transport"] == "bolt" {
        Bolt
    } else {
        Bluetooth
    }
}

fn scan(sim: &Sim) -> (Vec<Device>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    (
        receiver::devices(&sim.hardware(), None, &mut diagnostics),
        diagnostics,
    )
}

/// The device entry of a scan reply, without the time of the battery reading.
fn entry(dev: &mut Device, problems: &mut Vec<String>) -> Result<Json> {
    let mut result = json!({
        "id": dev.id(), "name": dev.name, "online": dev.online(), "path": dev.path, "number": dev.number,
        "battery": null, "battery_percent": null, "stable_id": null, "identity_source": null,
        "easy_switch": features::EasySwitch::default(), "settings": [],
    });
    if !dev.online() {
        return Ok(result);
    }
    match features::battery(dev) {
        Ok(Some(battery)) => {
            result["battery"] = battery.text.into();
            result["battery_percent"] = battery.percent.into();
        }
        Ok(None) => {}
        Err(error) => problems.push(format!("Battery: {error}")),
    }
    if let Some(identity) = dev.stable_identity() {
        result["identity_source"] = "unit".into();
        result["stable_id"] = identity.into();
    }
    result["easy_switch"] = serde_json::to_value(features::easy_switch(dev)?)?;
    let mut settings = Vec::new();
    for setting in Setting::ALL {
        let described = Capability::discover(dev, setting)
            .and_then(|found| found.map(|capability| capability.describe(dev)).transpose());
        match described {
            Ok(Some(descriptor)) => settings.push(serde_json::to_value(descriptor)?),
            Ok(None) => {}
            Err(error) => problems.push(format!("{}: {error}", setting.name())),
        }
    }
    result["settings"] = settings.into();
    Ok(result)
}

#[test]
fn scans_equal_the_recordings_of_the_python_worker() -> Result<()> {
    for (name, scenario) in golden(include_str!("golden/scan.json"))? {
        let sim = Sim::with(
            connection(&scenario),
            Mouse::from_recording(&scenario["mouse_before"]),
        );
        let mut expected = scenario["response"].clone();
        {
            let mut state = sim.lock();
            match name.as_str() {
                "no_device" => continue,
                "access_denied_bolt" | "access_denied_bluetooth" => {
                    state.open_error = Some(libc::EACCES)
                }
                "asleep_error_9" => state.asleep = Some(Sleep::Refused(9)),
                "asleep_silent" => state.asleep = Some(Sleep::Silent),
                // Python lost these two mice; they are listed as offline now.
                "asleep_error_8" | "bluetooth_silent" => {
                    let bolt = name == "asleep_error_8";
                    state.asleep = Some(if bolt {
                        Sleep::Refused(8)
                    } else {
                        Sleep::Silent
                    });
                    let (id, path, number) = if bolt {
                        (BOLT_ID, "/dev/hidraw7", 2)
                    } else {
                        (BLUETOOTH_ID, "/dev/hidraw9", 255)
                    };
                    expected = json!({"diagnostics": [], "devices": [{
                        "id": id, "name": "MX Master 4", "online": false, "path": path, "number": number,
                        "battery": null, "battery_percent": null, "stable_id": null, "identity_source": null,
                        "easy_switch": features::EasySwitch::default(), "settings": [],
                    }]});
                }
                "bluetooth_reply_index_00" => state.reply_number = 0,
                "other_mouse" => state.mouse.name = "MX Master 3S".into(),
                "business_name" => state.mouse.name = "MX Master 4 for Business".into(),
                "features_missing" => state.mouse.missing = vec![0x19B0, 0x19C0, 0x1814, 0x1004],
                "invalid_unit_id" => state.mouse.unit = [0; 4],
                _ => {}
            }
        }
        let (devices, diagnostics) = scan(&sim);
        let mut problems = Vec::new();
        let entries = devices
            .into_iter()
            .map(|mut dev| entry(&mut dev, &mut problems))
            .collect::<Result<Vec<_>>>()?;
        for device in expected["devices"].as_array_mut().context("devices")? {
            device
                .as_object_mut()
                .context("device")?
                .shift_remove("battery_observed_at");
        }
        assert_eq!(Json::from(entries), expected["devices"], "{name}");
        assert_eq!(
            serde_json::to_value(diagnostics)?,
            expected["diagnostics"],
            "{name}"
        );
        assert_eq!(problems, Vec::<String>::new(), "{name}");
        assert_eq!(
            sim.writes(),
            Vec::<Vec<u8>>::new(),
            "{name}: a scan must not change anything"
        );
        assert_eq!(
            sim.lock().mouse.to_recording(),
            scenario["mouse_after"],
            "{name}"
        );
    }
    Ok(())
}

/// The part of the worker's write operation that belongs to the features.
fn change(sim: &Sim, setting: Setting, value: &Json, key: Option<&Json>) -> Result<Json> {
    let mut dev = sim.device();
    let capability = Capability::discover(&mut dev, setting)?.context("unsupported")?;
    let change = capability.check(value, key)?;
    dev.require_identity(Some(IDENTITY))?;
    capability.write(&mut dev, change)?;
    Ok(serde_json::to_value(capability.confirm(&mut dev, change)?)?)
}

#[test]
fn writes_equal_the_recordings_of_the_python_worker() -> Result<()> {
    let mut compared = 0;
    for (name, scenario) in golden(include_str!("golden/write.json"))? {
        // Decided by the engine before or between these functions.
        if [
            "smart_shift_in_free_spin",
            "haptic_play_off",
            "refused_unknown_setting",
            "refused_unsupported",
            "refused_other_identity",
            "refused_offline",
            "refused_remap_while_journal",
        ]
        .contains(&name.as_str())
        {
            continue;
        }
        let sim = Sim::with(
            connection(&scenario),
            Mouse::from_recording(&scenario["mouse_before"]),
        );
        let request = &scenario["request"];
        let setting = Setting::from_name(request["setting"].as_str().context("setting")?)
            .context("known setting")?;
        let result = change(&sim, setting, &request["value"], request.get("key"));
        match (&scenario["response"], result) {
            (expected, Ok(value)) => assert_eq!(value, expected["value"], "{name}"),
            (expected, Err(error)) => assert_eq!(error.to_string(), expected["error"], "{name}"),
        }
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
                report.replace_range(7..8, "9"); // Our software ID.
                Some(report)
            })
            .collect();
        assert_eq!(writes, recorded, "{name}");
        assert_eq!(
            sim.lock().mouse.to_recording(),
            scenario["mouse_after"],
            "{name}"
        );
        compared += 1;
    }
    assert!(compared > 25, "only {compared} recordings compared");
    Ok(())
}

#[test]
fn settings_accept_only_what_this_mouse_reported() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    let mut check = |setting, value: Json, key: Option<Json>| -> Result<bool> {
        let capability = Capability::discover(&mut dev, setting)?.context("supported")?;
        Ok(capability.check(&value, key.as_ref()).is_ok())
    };
    for value in [
        json!(true),
        json!(false),
        json!(-1),
        json!(0),
        json!(51),
        json!(65561),
        json!(40.0),
        json!("40"),
        json!(null),
    ] {
        assert!(!check(Setting::SmartShift, value.clone(), None)?, "{value}");
    }
    assert!(check(Setting::SmartShift, json!(50), None)?);
    assert!(!check(Setting::SmartShift, json!(50), Some(json!(83)))?);
    for (value, valid) in [
        (json!(false), true),
        (json!(true), true),
        (json!(0), false),
        (json!(1), false),
        (json!("true"), false),
    ] {
        assert_eq!(
            check(Setting::HiresInvert, value.clone(), None)?,
            valid,
            "{value}"
        );
    }
    for (value, valid) in [
        (json!(200), true),
        (json!(8000), true),
        (json!(8050), false),
        (json!(true), false),
    ] {
        assert_eq!(check(Setting::Dpi, value.clone(), None)?, valid, "{value}");
    }
    for (key, value) in [
        (Some(json!(true)), json!(86)),
        (Some(json!("83")), json!(86)),
        (Some(json!(99)), json!(86)),
        (None, json!(86)),
        (Some(json!(83)), json!(215)),
        (Some(json!(83)), json!(true)),
    ] {
        assert!(
            !check(Setting::ReprogrammableKeys, value.clone(), key.clone())?,
            "{key:?} {value}"
        );
    }
    assert!(check(
        Setting::ReprogrammableKeys,
        json!(86),
        Some(json!(83))
    )?);
    assert_eq!(sim.writes(), Vec::<Vec<u8>>::new());
    Ok(())
}

#[test]
fn capabilities_follow_the_mouse() -> Result<()> {
    let sim = Sim::new(Bluetooth);
    {
        let mouse = &mut sim.lock().mouse;
        // Two pages: the last item of the first one continues on the second.
        mouse.dpi_pages = vec![
            vec![
                0x01, 0x90, 0x03, 0x20, 0x04, 0x00, 0x00, 0xC8, 0x06, 0x40, 0x0C, 0x80, 0x10, 0x00,
                0x1F,
            ],
            vec![0x40, 0, 0],
        ];
        mouse.haptic[2] = 1;
        mouse.waveforms = 1 << 27 | 1 << 3;
        mouse.internal = vec![features::HIRES_WHEEL];
        mouse.force_limits[0] = 0;
    }
    let mut dev = sim.device();
    let mut describe = |setting| -> Result<Option<Json>> {
        let Some(capability) = Capability::discover(&mut dev, setting)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::to_value(capability.describe(&mut dev)?)?))
    };
    let values = |descriptor: &Json| -> Vec<Json> {
        descriptor["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|choice| choice["value"].clone())
            .collect()
    };
    sim.lock().mouse.dpi = 1600;
    let dpi = describe(Setting::Dpi)?.context("dpi")?;
    assert_eq!(values(&dpi), [200, 400, 800, 1024, 1600, 3200, 4096, 8000]);
    assert_eq!(dpi["value"], 1600);
    let level = describe(Setting::HapticLevel);
    assert!(level.is_err(), "60 is not one of the four levels");
    sim.lock().mouse.haptic[1] = 75;
    let level = describe(Setting::HapticLevel)?.context("haptic level")?;
    assert_eq!(
        (
            level["kind"].as_str(),
            values(&level).len(),
            &level["value"]
        ),
        (Some("choice"), 5, &json!(75))
    );
    let play = describe(Setting::HapticPlay)?.context("haptic play")?;
    assert_eq!(play["value"], Json::Null);
    assert_eq!(
        play["choices"][1],
        json!({"value": 27, "label": "WHISPER COLLISION"})
    );
    assert_eq!(values(&play), [3, 27]);
    assert!(
        describe(Setting::HiresInvert)?.is_none(),
        "internal features are not offered"
    );
    assert!(
        describe(Setting::ForceSensing)?.is_none(),
        "the force cannot be changed"
    );
    sim.lock().mouse.force_limits = [1, 9000, 7507, 4515];
    let force = describe(Setting::ForceSensing)?.context("force")?;
    assert_eq!(
        force.get("default"),
        None,
        "a default outside the range is no default"
    );
    sim.lock().mouse.force_buttons = 2;
    assert!(describe(Setting::ForceSensing)?.is_none());
    sim.lock().mouse.dpi_pages = vec![vec![0xE0, 0x32, 0x1F, 0x40, 0, 0]];
    assert!(describe(Setting::Dpi).is_err(), "a range needs a start");
    Ok(())
}

#[test]
fn lost_and_refused_replies_never_confirm_a_change() -> Result<()> {
    let request = (Setting::Dpi, json!(1600), None);
    let result = |setup: &dyn Fn(&mut support::State),
                  (setting, value, key): &(Setting, Json, Option<Json>)| {
        let sim = Sim::new(Bolt);
        setup(&mut sim.lock());
        change(&sim, *setting, value, key.as_ref()).map_err(|error| error.to_string())
    };
    let error = |setup: &dyn Fn(&mut support::State)| {
        result(setup, &request).expect_err("change must fail")
    };
    let unacknowledged = "Device did not acknowledge the setting write";
    assert_eq!(
        error(&|s| s.fail(DPI, 0x30, 0, 1, Fault::LoseRequest)),
        unacknowledged
    );
    assert_eq!(
        error(&|s| s.fail(DPI, 0x30, 0, 1, Fault::LoseReply)),
        unacknowledged
    );
    assert_eq!(
        error(&|s| s.fail(DPI, 0x30, 0, 1, Fault::Refuse(9))),
        unacknowledged
    );
    assert_eq!(
        error(&|s| s.fail(DPI, 0x30, 0, 1, Fault::Reject(3))),
        "The mouse rejected a value outside its supported range. (HID++ error 0x03, request 0x0F39)"
    );
    assert_eq!(
        error(&|s| s.fail(DPI, 0x20, 0, 1, Fault::LoseRequest)),
        "Device readback did not confirm the change (received None)"
    );
    assert_eq!(
        error(&|s| s.fail(DPI, 0x30, 0, 1, Fault::Answer(vec![0, 6, 64]))),
        "Device readback did not confirm the change (received 1000)"
    );
    let identity =
        "Mouse identity is unavailable or changed; wake and refresh this mouse before continuing.";
    assert_eq!(
        error(&|s| s.fail(0x0003, 0x00, 1, 1, Fault::LoseRequest)),
        identity
    );
    let other = [&[3], &[0xA1, 0xB2, 0xC3, 0xD4][..], &[0; 11]].concat();
    assert_eq!(
        error(&|s| s.fail(0x0003, 0x00, 1, 1, Fault::Answer(other.clone()))),
        identity
    );
    // The readback decides about these two.
    let remap = (Setting::ReprogrammableKeys, json!(86), Some(json!(83)));
    let force = (Setting::ForceSensing, json!(6000), None);
    assert_eq!(
        result(&|s| s.fail(REPROG, 0x30, 0, 1, Fault::LoseReply), &remap),
        Ok(json!(86))
    );
    assert_eq!(
        result(&|s| s.fail(0x19C0, 0x30, 0, 1, Fault::LoseReply), &force),
        Ok(json!(6000))
    );
    let lost = "Device readback did not confirm the change (received 83)";
    assert_eq!(
        result(&|s| s.fail(REPROG, 0x30, 0, 1, Fault::LoseRequest), &remap),
        Err(lost.into())
    );
    Ok(())
}

#[test]
fn scan_problems_are_readable_and_hide_nothing_else() -> Result<()> {
    for (feature, function, skip, fault, message) in [
        (
            DPI,
            0x20,
            0,
            Fault::LoseRequest,
            "dpi: dpi: no live value received",
        ),
        (
            DPI,
            0x20,
            0,
            Fault::Reject(5),
            "dpi: The mouse rejected this request with a device-specific error. (HID++ error 0x05, request 0x0F29)",
        ),
        (
            0x2111,
            0x10,
            0,
            Fault::LoseRequest,
            "smart-shift: smart-shift: no live value received",
        ),
        (
            REPROG,
            0x20,
            1,
            Fault::Answer(vec![0, 80, 0, 0, 0]),
            "Reporting reply identifies another control: 80",
        ),
        (
            0x1004,
            0x10,
            0,
            Fault::Reject(8),
            "Battery: The mouse is busy. Try again.",
        ),
    ] {
        let sim = Sim::new(Bolt);
        sim.lock().fail(feature, function, skip, 1, fault);
        let mut problems = Vec::new();
        let result = entry(&mut sim.device(), &mut problems)?;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(message), "{}", problems[0]);
        let expected = if feature == 0x1004 { 11 } else { 10 };
        assert_eq!(
            result["settings"].as_array().map(Vec::len),
            Some(expected),
            "{message}"
        );
    }
    Ok(())
}

#[test]
fn a_lost_feature_lookup_is_repeated_but_an_absent_feature_is_remembered() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    sim.lock().fail(0x0000, 0x00, 0, 1, Fault::LoseRequest);
    assert!(matches!(dev.feature(DPI), Err(HidppError::NoReply)));
    assert_eq!(dev.feature(DPI)?.index, 15);
    sim.lock().mouse.missing = vec![0x19B0];
    assert!(matches!(
        dev.feature(0x19B0),
        Err(HidppError::Unsupported { feature: 0x19B0 })
    ));
    let before = sim.lock().requests.len();
    assert!(dev.feature(0x19B0).is_err());
    assert_eq!(dev.feature(DPI)?.index, 15);
    assert_eq!(sim.lock().requests.len(), before);
    Ok(())
}

#[test]
fn a_target_opens_only_its_own_enumerated_node_and_slot() {
    for target in [
        r#"["/dev/arbitrary",255]"#,
        r#"["/dev/hidraw3",255]"#,
        r#""ab""#,
        "null",
        "{}",
        "",
        r#"["/dev/hidraw7",true]"#,
        r#"["/dev/hidraw7",2,3]"#,
        "untrusted:/dev/hidraw7",
    ] {
        let sim = Sim::new(Bolt);
        assert!(
            receiver::devices(&sim.hardware(), Some(target), &mut Vec::new()).is_empty(),
            "{target}"
        );
        assert!(sim.lock().opened.is_empty(), "{target}");
    }
    let sim = Sim::new(Bolt);
    let found = |target| receiver::devices(&sim.hardware(), Some(target), &mut Vec::new());
    assert!(found(r#"["/dev/hidraw7",1]"#).is_empty());
    assert!(found(r#"["/dev/hidraw7",9]"#).is_empty());
    assert_eq!(
        found(BOLT_ID).iter().map(Device::id).collect::<Vec<_>>(),
        [BOLT_ID]
    );
    assert_eq!(Sim::new(Bluetooth).device().id(), BLUETOOTH_ID);
}

#[test]
fn only_paired_mice_are_contacted() {
    let sim = Sim::new(Bolt);
    sim.lock().neighbours = vec![(1, 1, "MX Keys".into()), (4, 2, "MX Anywhere 3S".into())];
    let (devices, diagnostics) = scan(&sim);
    assert_eq!(diagnostics, []);
    assert_eq!(
        devices
            .iter()
            .map(|dev| (dev.number, dev.name.as_str()))
            .collect::<Vec<_>>(),
        [(2, "MX Master 4")]
    );
    assert_eq!(devices[0].serial.as_deref(), Some("5E1F0D3C"));
    let state = sim.lock();
    assert!(
        !state.requests.iter().any(|report| report[1] == 1),
        "the keyboard was contacted"
    );
    let slots = state
        .requests
        .iter()
        .filter(|report| report[1..4] == [0xFF, 0x83, 0xB5] && report[4] & 0xF0 == 0x50);
    assert_eq!(
        slots.count(),
        5, // The empty slot 3 is asked twice.
        "slots after the last paired device were read"
    );
    assert!(
        state
            .requests
            .iter()
            .all(|report| report[1] != 0xFF || report[2] & 1 != 0),
        "receiver register written"
    );
}

#[test]
fn one_wrong_or_lost_pairing_reply_does_not_hide_the_mouse() {
    let foreign = |state: &mut State| state.push(vec![0x10, 0xFF, 0x8F, 0x83, 0xB5, 3, 0]);
    for fault in [Fault::Meanwhile(foreign), Fault::LoseRequest] {
        let sim = Sim::new(Bolt);
        sim.lock().fail(0x83B5, 0x50 + SLOT, 0, 1, fault);
        let (devices, diagnostics) = scan(&sim);
        assert_eq!((devices.len(), diagnostics), (1, vec![]));
    }
    // While it sleeps, the receiver's record is the only source of its name.
    for fault in [Fault::Meanwhile(foreign), Fault::LoseRequest] {
        let sim = Sim::new(Bolt);
        sim.lock().asleep = Some(Sleep::Refused(9));
        sim.lock().fail(0x83B5, 0x60 + SLOT, 0, 1, fault);
        let (devices, diagnostics) = scan(&sim);
        assert_eq!((devices.len(), diagnostics), (1, vec![]));
        assert!(!devices[0].online());
    }
    // Unless the product ID already tells what it is.
    let sim = Sim::new(Bolt);
    sim.lock().asleep = Some(Sleep::Refused(9));
    sim.lock().mouse.product = [0x99, 0xB0];
    sim.lock()
        .fail(0x83B5, 0x60 + SLOT, 0, 2, Fault::LoseRequest);
    let (devices, diagnostics) = scan(&sim);
    assert!(devices.is_empty());
    assert_eq!(
        diagnostics[0].message,
        "The mouse in slot 2 did not report its name; wake it and scan again"
    );
}

#[test]
fn a_variant_with_a_shortened_name_is_found_while_it_does_not_tell_its_own() {
    for asleep in [true, false] {
        let sim = Sim::new(Bolt);
        {
            let mut state = sim.lock();
            state.mouse.name = "MX Master 4 B".into();
            state.mouse.product = [0x48, 0xB0];
            state.asleep = asleep.then_some(Sleep::Refused(9));
            state.fail(0x0005, 0x00, 0, 1, Fault::LoseReply);
        }
        let (devices, diagnostics) = scan(&sim);
        assert_eq!((devices.len(), diagnostics), (1, vec![]));
        assert_eq!(devices[0].online(), !asleep);
        assert_eq!(devices[0].name, "MX Master 4");
    }
    // The name from the mouse itself decides.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.name = "MX Anywhere 3S".into();
    let (devices, diagnostics) = scan(&sim);
    assert_eq!((devices.len(), diagnostics), (0, vec![]));
}

#[test]
fn a_program_with_another_software_id_cannot_answer_a_feature_lookup() -> Result<()> {
    for (own, foreign) in [
        (SOFTWARE_ID, ONE_SHOT_SOFTWARE_ID),
        (ONE_SHOT_SOFTWARE_ID, SOFTWARE_ID),
    ] {
        let sim = Sim::new(Bolt);
        let hardware = sim.hardware().with_software_id(own);
        let mut dev = receiver::devices(&hardware, None, &mut Vec::new())
            .pop()
            .context("mouse")?;
        // The other program has just looked up the feature that switches to another computer.
        let mut report = vec![0x11, SLOT, 0, foreign, sim.lock().mouse.index(0x1814)];
        report.resize(20, 0);
        sim.lock().before_reply = vec![report];
        assert_eq!(dev.feature(DPI)?.index, sim.lock().mouse.index(DPI));
        features::switch_host(&mut dev, 1)?;
        let state = sim.lock();
        let marked = |report: &&Vec<u8>| report[1] == SLOT && report[3] & 0x0F != own;
        assert_eq!(state.requests.iter().find(marked), None);
    }
    // LGSTrayEx, Solaar, MX4 Linux 0.2 (two, one shared with G HUB) and the firmware.
    for own in [SOFTWARE_ID, ONE_SHOT_SOFTWARE_ID] {
        assert!(![0x0A, 0x0B, 0x0C, 0x0D, 0x0F].contains(&own));
    }
    Ok(())
}

#[test]
fn firmware_and_name_are_read_in_parts() -> Result<()> {
    let sim = Sim::new(Bolt);
    sim.lock().mouse.name = "Logitech MX Master 4 for Business".into();
    let mut dev = sim.device();
    assert_eq!(dev.name, "Logitech MX Master 4 for Business");
    let firmware = dev.firmware()?;
    let parts: Vec<_> = firmware
        .iter()
        .map(|part| (part.kind, part.name.as_str(), part.version.as_str()))
        .collect();
    assert_eq!(
        parts,
        [
            ("firmware", "RBM", "27.01.B0015"),
            ("bootloader", "BL2", "10.00"),
            ("hardware", "", "7")
        ]
    );
    Ok(())
}

#[test]
fn identity_is_the_unit_and_is_asked_again_every_time() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    assert_eq!(dev.require_identity(None)?, IDENTITY);
    assert_eq!(dev.require_identity(Some(IDENTITY))?, IDENTITY);
    assert!(dev.require_identity(Some("unit:d1e2f3a4")).is_err());
    // Another mouse took over the receiver slot.
    sim.lock().mouse.unit = [0xD1, 0xE2, 0xF3, 0xA4];
    assert!(dev.require_identity(Some(IDENTITY)).is_err());
    assert!(dev.require_identity(None).is_err());
    for unit in [[0; 4], [0xFF; 4]] {
        let sim = Sim::new(Bluetooth);
        sim.lock().mouse.unit = unit;
        let mut dev = sim.device();
        assert_eq!(dev.stable_identity(), None);
        assert!(dev.require_identity(None).is_err());
    }
    Ok(())
}

#[test]
fn foreign_traffic_neither_answers_nor_delays_a_request() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    let other_mouse = |number: u8, address: u8| {
        let mut report = vec![0x11, number, 15, address, 0, 0x12, 0x34];
        report.resize(20, 0);
        report
    };
    let dpi = Capability::discover(&mut dev, Setting::Dpi)?.context("dpi")?;
    // Another program's reply, another device's reply, another function, junk.
    sim.lock().before_reply = vec![
        other_mouse(2, 0x2B),
        other_mouse(3, 0x20 | SOFTWARE_ID),
        other_mouse(2, 0x30 | SOFTWARE_ID),
        vec![0x02, 1, 2, 3],
        vec![0x10, 2, 0x8F, 15, 0x2B, 9, 0],
    ];
    assert_eq!(dpi.read(&mut dev)?, Some(Value::Number(1000)));
    // A stale reply that was already waiting is not the answer either.
    sim.lock().push(other_mouse(2, 0x20 | SOFTWARE_ID));
    assert_eq!(dpi.read(&mut dev)?, Some(Value::Number(1000)));
    // Endless traffic of another device must not extend the deadline.
    for step in 1..100 {
        let report = other_mouse(3, 0x00);
        sim.after(Duration::from_millis(100 * step), move |state| {
            state.push(report)
        });
    }
    sim.lock().fail(DPI, 0x20, 0, 1, Fault::LoseRequest);
    let started = sim.elapsed();
    assert!(dpi.read(&mut dev).is_err());
    assert_eq!(sim.elapsed() - started, Duration::from_secs(4));
    Ok(())
}

#[test]
fn notifications_during_requests_are_kept_in_order_only_while_listening() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    for control in features::controls(&mut dev)?
        .iter()
        .filter(|control| control.cid == 416)
    {
        features::set_reporting(&mut dev, control, DIVERTED, true)?;
    }
    sim.lock().press(416);
    assert!(dev.ping()?);
    assert_eq!(dev.poll(Duration::ZERO)?, None, "nobody was listening");
    dev.set_listening(true);
    sim.lock().release(416);
    sim.lock().press(83); // not diverted
    let held = [0x11, 2, 9, 0, 1, 0xA0]
        .into_iter()
        .chain([0; 14])
        .collect();
    sim.lock().before_reply = vec![held];
    assert!(dev.ping()?);
    sim.lock().link(true);
    let mut events = Vec::new();
    while let Some(Notification {
        number,
        sub_id,
        address,
        data,
    }) = dev.poll(Duration::from_millis(50))?
    {
        assert_eq!((number, address & 0x0F), (2, 0));
        events.push((sub_id, data[..2].to_vec()));
    }
    assert_eq!(
        events,
        [
            (9, vec![0, 0]),
            (9, vec![1, 0xA0]),
            (LINK_NOTIFICATION, vec![0x02, 0x42])
        ]
    );
    dev.set_listening(false);
    // A direct mouse may use device number 0 in what it sends.
    let sim = Sim::new(Bluetooth);
    let mut dev = sim.device();
    sim.lock().reply_number = 0;
    sim.lock().turn_thumb_wheel(-3, 7, 1, 0);
    let event = dev.poll(Duration::ZERO)?.context("thumb event")?;
    assert_eq!(
        (event.number, &event.data[..6]),
        (255, &[0xFF, 0xFD, 0, 7, 1, 0][..])
    );
    Ok(())
}

#[test]
fn a_sleeping_mouse_is_offline_and_an_unplugged_receiver_is_an_error() -> Result<()> {
    for (connection, sleep, wait) in [
        (Bolt, Sleep::Refused(8), Duration::ZERO),
        (Bolt, Sleep::Refused(9), Duration::ZERO),
        (Bolt, Sleep::Silent, Duration::from_secs(4)),
        (Bluetooth, Sleep::Silent, Duration::from_secs(4)),
    ] {
        let sim = Sim::new(connection);
        let mut dev = sim.device();
        sim.lock().sleep(sleep);
        let started = sim.elapsed();
        assert!(!dev.ping()?);
        assert_eq!(sim.elapsed() - started, wait);
        assert!(matches!(
            dev.call::<1>(DPI, 0x20, &[]),
            Err(HidppError::NoReply)
        ));
        sim.lock().wake();
        assert!(dev.ping()? && dev.online());
        sim.lock().unplugged = true;
        assert!(matches!(dev.ping(), Err(HidppError::Disconnected(_))));
        assert!(!dev.online());
        assert!(matches!(
            dev.poll(Duration::ZERO),
            Err(HidppError::Disconnected(_))
        ));
    }
    Ok(())
}

#[test]
fn reporting_changes_one_flag_and_keeps_the_rest() -> Result<()> {
    let sim = Sim::new(Bolt);
    sim.lock().mouse.control(416).reporting = 0x104;
    sim.lock().mouse.control(416).mapping = 82;
    let mut dev = sim.device();
    let controls = features::controls(&mut dev)?;
    let find = |cid| {
        controls
            .iter()
            .find(|control| control.cid == cid)
            .context("control")
    };
    let panel = find(416)?;
    assert!(panel.is_divertable() && panel.has_raw_xy() && !panel.is_virtual());
    features::set_reporting(&mut dev, panel, DIVERTED, true)?;
    features::set_reporting(&mut dev, panel, RAW_XY, true)?;
    let live = features::reporting(&mut dev, 416)?;
    assert_eq!((live.flags, live.mapping), (0x115, 82));
    // The acknowledgement is lost; the change is still made and visible.
    sim.lock().fail(REPROG, 0x30, 0, 1, Fault::LoseReply);
    features::set_reporting(&mut dev, panel, DIVERTED, false)?;
    assert_eq!(features::reporting(&mut dev, 416)?.flags, 0x114);
    features::set_reporting(&mut dev, panel, RAW_XY, false)?;
    assert_eq!(features::reporting(&mut dev, 416)?.flags, 0x104);
    let parameters: Vec<_> = sim
        .writes()
        .iter()
        .map(|report| report[4..9].to_vec())
        .collect();
    assert_eq!(
        parameters,
        [3, 0x30, 2, 0x20].map(|flags| vec![1, 0xA0, flags, 0, 0])
    );
    assert_eq!(
        features::reporting(&mut dev, 83)?.mapping,
        83,
        "mapping 0 means itself"
    );

    assert!(features::set_reporting(&mut dev, find(80)?, DIVERTED, true).is_err());
    sim.lock().fail(REPROG, 0x20, 0, 1, Fault::LoseRequest);
    let error = features::reporting(&mut dev, 83).expect_err("no reply");
    assert_eq!(error.to_string(), "No live reporting reply for control 83");
    Ok(())
}

#[test]
fn thumb_wheel_changes_only_its_diversion() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    let info = thumb_wheel::read_info(&mut dev)?;
    assert_eq!(
        serde_json::to_value(&info)?,
        json!({"feature_index": 14, "native_resolution": 18, "diverted_resolution": 120, "default_direction": 1,
               "capabilities": 11, "time_unit": 1000})
    );
    assert!(thumb_wheel::write_owned(&mut dev, true, IDENTITY)?.is_diverted());
    // Meanwhile another program changed something else and a finger touches the wheel.
    sim.lock().mouse.thumb = [0x41, 0x07];
    sim.lock().fail(0x2150, 0x20, 0, 1, Fault::LoseReply);
    assert_eq!(
        thumb_wheel::write_owned(&mut dev, false, IDENTITY)?.0,
        [0x40, 0x07]
    );
    assert!(!thumb_wheel::write_owned(&mut dev, false, IDENTITY)?.is_diverted());
    assert_eq!(
        sim.writes().len(),
        2,
        "nothing is sent when nothing has to change"
    );
    sim.lock().fail(0x2150, 0x20, 0, 1, Fault::LoseRequest);
    let error = thumb_wheel::write_owned(&mut dev, true, IDENTITY).expect_err("not confirmed");
    assert!(error.to_string().contains("was not confirmed"), "{error}");
    let before = sim.writes().len();
    assert!(thumb_wheel::write_owned(&mut dev, true, "unit:d1e2f3a4").is_err());
    assert_eq!(sim.writes().len(), before);

    for broken in [[0; 8], [0, 18, 0, 120, 2, 0, 0, 0]] {
        sim.lock().mouse.thumb_info = broken;
        assert!(thumb_wheel::read_info(&mut dev).is_err());
    }
    let sim = Sim::new(Bolt);
    sim.lock().mouse.missing = vec![features::THUMB_WHEEL];
    let error = thumb_wheel::read_info(&mut sim.device()).expect_err("no thumb wheel");
    assert_eq!(
        error.to_string(),
        "This mouse does not expose thumb-wheel notifications."
    );
    Ok(())
}

#[test]
fn battery_is_a_percentage_only_when_it_is_exact() -> Result<()> {
    for (raw, text, percent) in [
        ([85, 8, 0, 0], "Battery: 85% (discharging)", Some(85)),
        ([40, 4, 1, 1], "Battery: 40% (recharging)", Some(40)),
        ([100, 8, 3, 1], "Battery: 100% (full)", Some(100)),
        ([101, 8, 0, 0], "Battery: 101% (discharging)", None),
        ([0, 8, 2, 0], "Battery: full (almost full)", None),
        ([0, 4, 0, 0], "Battery: good (discharging)", None),
        ([0, 2, 4, 0], "Battery: low (slow recharge)", None),
        ([0, 1, 6, 0], "Battery: critical (thermal error)", None),
        ([0, 0, 5, 0], "Battery: empty (invalid battery)", None),
        ([70, 8, 9, 0], "Battery: 70% (Unknown)", Some(70)),
    ] {
        let sim = Sim::new(Bolt);
        sim.lock().mouse.battery = raw;
        let battery = features::battery(&mut sim.device())?.context("battery")?;
        assert_eq!((battery.text.as_str(), battery.percent), (text, percent));
    }
    Ok(())
}

#[test]
fn easy_switch_reads_names_and_never_writes_them() -> Result<()> {
    let sim = Sim::new(Bolt);
    let long_name = format!("{}é", "a".repeat(13)); // the last letter is split between two parts
    sim.lock().mouse.hosts = vec![
        (1, long_name.clone()),
        (1, "evil\u{202E}name".into()),
        (0, "   ".into()),
    ];
    let mut dev = sim.device();
    // Invisible tag characters.
    let tagged = std::mem::replace(&mut sim.lock().mouse.hosts[0].1, "PC\u{E0041}".into());
    assert_eq!(features::easy_switch(&mut dev)?.hosts[0].name, "Computer 1");
    sim.lock().mouse.hosts[0].1 = tagged;
    let channels = features::easy_switch(&mut dev)?;
    assert_eq!(
        (channels.supported, channels.count, channels.current),
        (true, 3, Some(0))
    );
    let hosts: Vec<_> = channels
        .hosts
        .iter()
        .map(|host| (host.name.as_str(), host.paired))
        .collect();
    assert_eq!(
        hosts,
        [
            (long_name.as_str(), Some(true)),
            ("Computer 2", Some(true)),
            ("Computer 3", Some(false))
        ]
    );
    assert_eq!(sim.writes(), Vec::<Vec<u8>>::new());

    // One host without an answer keeps its place and is not known to be paired.
    sim.lock().fail(0x1815, 0x10, 1, 1, Fault::LoseRequest);
    assert_eq!(features::easy_switch(&mut dev)?.hosts[1].paired, None);
    sim.lock()
        .fail(0x1815, 0x00, 0, 1, Fault::Answer(vec![15, 0, 3, 1]));
    let error = features::easy_switch(&mut dev).expect_err("inconsistent channels");
    assert_eq!(
        error.to_string(),
        "Easy-Switch host information changed; refresh before switching"
    );
    for answer in [vec![0, 0], vec![4, 0], vec![3, 3]] {
        sim.lock().fail(0x1814, 0x00, 0, 1, Fault::Answer(answer));
        assert!(features::easy_switch(&mut dev).is_err());
    }

    let before = sim.elapsed();
    features::switch_host(&mut dev, 1)?;
    assert_eq!(
        sim.elapsed(),
        before,
        "the mouse leaves without an answer, so nothing may wait for one"
    );
    assert_eq!(sim.writes().len(), 1);
    assert_eq!(sim.lock().mouse.host, 1);
    Ok(())
}

#[test]
fn haptics_play_only_known_waveforms() -> Result<()> {
    let sim = Sim::new(Bolt);
    let mut dev = sim.device();
    assert!(features::haptics_enabled(&mut dev)?);
    let play = Capability::discover(&mut dev, Setting::HapticPlay)?.context("haptic play")?;
    assert!(play.check(&json!(15), None).is_err());
    let click = play.check(&json!(27), None)?;
    play.write(&mut dev, click)?;
    assert_eq!(play.confirm(&mut dev, click)?, Value::Number(27));
    assert_eq!(sim.lock().mouse.played, [27]);
    sim.lock().mouse.haptic[0] = 0;
    assert!(!features::haptics_enabled(&mut dev)?);
    Ok(())
}

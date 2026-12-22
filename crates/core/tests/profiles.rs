//! Profiles and remembered settings compared with 0.2.1 (tests/golden/profiles.json), and their
//! stores on disk.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::Barrier;
use std::thread;

use anyhow::{Result, bail};
use mx4_core::profiles::*;
use mx4_core::reporting::{Ownership, configuration_lock};
use serde_json::{Value, json};

const UNIT: &str = "unit:a1b2c3d4";
const DEMO: &str = "demo:mx-master-4";

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/profiles.json")).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

/// The mouse of the preview, with some other current values.
fn demo_device(values: Value) -> Device {
    let mut device: Device = serde_json::from_value(golden()["device"].take()).unwrap();
    for (name, value) in values.as_object().unwrap() {
        set(&mut device, name, value.clone());
    }
    device
}

fn real_device() -> Device {
    let mut device = demo_device(json!({}));
    device.stable_id = Some(UNIT.to_owned());
    device
}

fn set(device: &mut Device, name: &str, value: Value) {
    let setting = device.settings.iter_mut().find(|item| item.name == name);
    setting.unwrap().value = value;
}

fn get<'a>(device: &'a Device, name: &str) -> &'a Value {
    let setting = device.settings.iter().find(|item| item.name == name);
    &setting.unwrap().value
}

fn profile(device: &Device, settings: Value) -> Profile {
    let demo = device.stable_id.as_deref() == Some(DEMO);
    serde_json::from_value(json!({"model": "MX Master 4", "demo": demo, "settings": settings}))
        .unwrap()
}

fn object(value: Value) -> Settings {
    serde_json::from_value(value).unwrap()
}

fn never() -> bool {
    false
}

/// Accepts every write to `device`, except for the setting `fails`.
struct Mouse {
    device: Device,
    log: Vec<Value>,
    fails: &'static str,
}

impl Mouse {
    fn new(device: Device) -> Self {
        Self {
            device,
            log: Vec::new(),
            fails: "",
        }
    }

    fn apply(&mut self, profile: &Profile) -> Result<usize> {
        let device = self.device.clone();
        apply_profile(
            self,
            &device,
            profile,
            None,
            Path::new("/nonexistent"),
            &never,
        )
    }
}

impl Backend for Mouse {
    fn scan(&mut self) -> Result<Vec<Device>> {
        Ok(vec![self.device.clone()])
    }

    fn write(
        &mut self,
        device: &Device,
        setting: &str,
        value: &Value,
        key: Option<u16>,
    ) -> Result<WriteReply> {
        assert_eq!(
            (&device.id, &device.stable_id),
            (&self.device.id, &self.device.stable_id)
        );
        if setting == self.fails {
            bail!("asleep");
        }
        self.log.push(json!([setting, value, key]));
        match key {
            Some(key) => {
                let mut mappings = get(&self.device, setting).clone();
                mappings[key.to_string()] = value.clone();
                set(&mut self.device, setting, mappings);
            }
            None => set(&mut self.device, setting, value.clone()),
        }
        Ok(WriteReply {
            value: value.clone(),
            values: Settings::new(),
            refresh_required: false,
        })
    }
}

#[test]
fn plans_and_their_errors_match_python() {
    for case in list(&golden()["plans"]) {
        let device = demo_device(case["live"].clone());
        let profile = profile(&device, case["settings"].clone());
        let mut mouse = Mouse::new(device);
        let result = mouse.apply(&profile);
        match case.get("error") {
            Some(error) => assert_eq!(result.unwrap_err().to_string(), *error, "{case}"),
            None => assert_eq!(result.unwrap(), mouse.log.len(), "{case}"),
        }
        let writes = case.get("writes").cloned().unwrap_or(json!([]));
        assert_eq!(Value::from(mouse.log), writes, "{case}");
    }
}

#[test]
fn snapshots_and_lost_settings_match_python() {
    let golden = golden();
    for case in list(&golden["snapshots"]) {
        let device = demo_device(case[0].clone());
        assert_eq!(Value::from(settings_snapshot(&device.settings)), case[1]);
    }
    for case in list(&golden["lost"]) {
        let live = case[0].as_object().unwrap();
        let mut device = demo_device(case[0].clone());
        device.settings.retain(|item| live.contains_key(&item.name));
        let saved = profile(&device, case[1].clone());
        assert_eq!(
            json!(lost_settings(&device.settings, &saved)),
            case[2],
            "{case}"
        );
    }
}

/// Copies the mouse: SmartShift reads 1 and cannot be confirmed while the wheel free-spins.
struct Wheel {
    mouse: Mouse,
    threshold: i64,
}

impl Wheel {
    fn new(mode: i64) -> Self {
        let mut wheel = Self {
            mouse: Mouse::new(demo_device(json!({}))),
            threshold: 30,
        };
        wheel.set_mode(mode);
        wheel
    }

    fn set_mode(&mut self, mode: i64) {
        set(&mut self.mouse.device, "scroll-ratchet", mode.into());
        let shown = if mode == 1 { 1 } else { self.threshold };
        set(&mut self.mouse.device, "smart-shift", shown.into());
    }
}

impl Backend for Wheel {
    fn scan(&mut self) -> Result<Vec<Device>> {
        self.mouse.scan()
    }

    fn write(
        &mut self,
        device: &Device,
        setting: &str,
        value: &Value,
        key: Option<u16>,
    ) -> Result<WriteReply> {
        if setting == "smart-shift" {
            if *get(&self.mouse.device, "scroll-ratchet") == 1 {
                bail!("free spin");
            }
            self.threshold = value.as_i64().unwrap();
        }
        let reply = self.mouse.write(device, setting, value, key)?;
        if setting == "scroll-ratchet" {
            self.set_mode(value.as_i64().unwrap());
        }
        Ok(reply)
    }
}

#[test]
fn a_profile_restores_every_setting_in_each_wheel_mode() {
    for (current, stored, saved, threshold) in [
        (2, Some(2), 20, 20),
        (1, Some(2), 20, 20), // Ends in ratchet mode: the saved threshold is restored.
        (2, Some(1), 20, 20),
        (1, Some(1), 20, 30), // Ends in free spin: restored only while still in ratchet mode.
        (2, Some(1), 1, 30),
        (1, Some(1), 1, 30), // Saved in free spin by 0.2.0: 1 is only a placeholder.
        (2, None, 20, 20),
        (1, None, 20, 30), // No stored mode: the current mode decides.
    ] {
        for ratchet_first in [false, true] {
            let mut settings = object(json!({"dpi": 1600, "haptic-level": 35}));
            settings.insert("smart-shift".to_owned(), saved.into());
            if let Some(mode) = stored {
                let position = if ratchet_first { 0 } else { settings.len() };
                settings.shift_insert(position, "scroll-ratchet".to_owned(), mode.into());
            }
            let mut wheel = Wheel::new(current);
            let profile = profile(&wheel.mouse.device, settings.into());
            let mut apply = || {
                let device = wheel.mouse.device.clone();
                let count =
                    apply_profile(&mut wheel, &device, &profile, None, Path::new("/"), &never);
                (count.unwrap(), wheel.threshold)
            };
            assert_eq!(apply().1, threshold, "{current} {stored:?} {saved}");
            // The restored state counts as equal, so the next replay writes nothing.
            assert_eq!(apply(), (0, threshold));
            let device = &wheel.mouse.device;
            assert_eq!(*get(device, "dpi"), 1600);
            assert_eq!(*get(device, "haptic-level"), 35);
            assert_eq!(*get(device, "scroll-ratchet"), stored.unwrap_or(current));
        }
    }
}

#[test]
fn failure_and_cancellation_report_the_finished_part() {
    let device = demo_device(json!({}));
    let desired = profile(&device, json!({"dpi": 1600, "haptic-level": 35}));
    let mut mouse = Mouse::new(device.clone());
    mouse.fails = "haptic-level";
    assert_eq!(
        mouse.apply(&desired).unwrap_err().to_string(),
        "Applied 1/2 changes; haptic-level failed: asleep. Refresh to see current values."
    );
    assert_eq!(*get(&mouse.device, "dpi"), 1600);

    let mut mouse = Mouse::new(device.clone());
    let calls = Cell::new(0);
    let second = || calls.replace(calls.get() + 1) == 1;
    let result = apply_profile(&mut mouse, &device, &desired, None, Path::new("/"), &second);
    assert_eq!(
        result.unwrap_err().to_string(),
        "Profile cancelled after 1/2 changes."
    );
    assert_eq!(mouse.log.len(), 1);
}

#[test]
fn a_profile_is_only_for_its_model_and_mode() {
    let (demo, real) = (demo_device(json!({})), real_device());
    let mut other = profile(&real, json!({"dpi": 1600}));
    other.model = "MX Master 3S".to_owned();
    for (device, profile) in [
        (&real, profile(&demo, json!({"dpi": 1600}))),
        (&demo, profile(&real, json!({"dpi": 1600}))),
        (&real, other),
    ] {
        let mut mouse = Mouse::new(device.clone());
        assert_eq!(
            mouse.apply(&profile).unwrap_err().to_string(),
            "This profile is for a different model or preview mode."
        );
        assert!(mouse.log.is_empty());
    }
}

#[test]
fn a_real_profile_refreshes_the_mouse_and_excludes_the_listener() {
    struct Real<'a>(Mouse, &'a Path);
    impl Backend for Real<'_> {
        fn scan(&mut self) -> Result<Vec<Device>> {
            self.0.scan()
        }
        fn write(
            &mut self,
            device: &Device,
            setting: &str,
            value: &Value,
            key: Option<u16>,
        ) -> Result<WriteReply> {
            assert!(configuration_lock(UNIT, self.1).is_err());
            // The device process locks the journal for a mapping.
            Ownership::acquire(UNIT, self.1).unwrap();
            self.0.write(device, setting, value, key)
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let reporting = directory.path().join("reporting");
    let mut device = real_device();
    let mut backend = Real(Mouse::new(device.clone()), &reporting);
    device.id = "old-path".to_owned();
    let mut apply = |change: &dyn Fn(&mut Device), device: &Device, settings, cancelled| {
        change(&mut backend.0.device);
        backend.0.log.clear();
        let profile = profile(device, settings);
        let result = apply_profile(&mut backend, device, &profile, None, &reporting, &|| {
            cancelled
        });
        let result = result.map_err(|error| error.to_string());
        assert_eq!(result.is_ok(), !backend.0.log.is_empty());
        result
    };
    let keep = |_: &mut Device| {};
    let dpi = json!({"dpi": 1600});
    let invalid = json!({"dpi": 1600, "haptic-level": 101});
    assert_eq!(
        apply(&keep, &device, invalid, false),
        Err("Invalid value 101 for Haptic strength.".to_owned())
    );
    assert_eq!(apply(&keep, &device, dpi.clone(), false), Ok(1));
    assert_eq!(
        apply(&keep, &device, dpi.clone(), true),
        Err("Profile cancelled before discovery".to_owned())
    );

    let owner = Ownership::acquire(UNIT, &reporting).unwrap();
    owner.touch(416, 0x104, 416, 17).unwrap();
    let error = apply(&keep, &device, dpi.clone(), false).unwrap_err();
    assert!(error.contains("already owned"));
    drop(owner);
    let error = apply(&keep, &device, dpi.clone(), false).unwrap_err();
    assert!(error.starts_with("Recover previous button reporting"));
    Ownership::acquire(UNIT, &reporting)
        .unwrap()
        .clear()
        .unwrap();

    let listener = configuration_lock(UNIT, &reporting).unwrap();
    assert!(apply(&keep, &device, dpi.clone(), false).is_err());
    drop(listener);

    let asleep = |fresh: &mut Device| fresh.online = false;
    let error = apply(&asleep, &device, dpi.clone(), false).unwrap_err();
    assert!(error.starts_with("The same mouse is unavailable"));
    let other = |fresh: &mut Device| {
        fresh.online = true;
        fresh.stable_id = Some("unit:d1e2f3a4".to_owned());
    };
    let error = apply(&other, &device, dpi.clone(), false).unwrap_err();
    assert!(error.starts_with("The same mouse is unavailable"));
    device.stable_id = None;
    let error = apply(&keep, &device, dpi, false).unwrap_err();
    assert!(error.starts_with("A verified mouse identity is required"));
}

#[test]
fn confirmed_changes_are_remembered_but_a_replay_is_not() {
    let directory = tempfile::tempdir().unwrap();
    let reporting = directory.path().join("reporting");
    let store = RememberedSettingsStore::new(directory.path().join("state/remembered.json"));
    let device = real_device();
    let mut mouse = Mouse::new(device.clone());
    let desired = profile(
        &device,
        json!({"dpi": 1600, "reprogrammable-keys": {"83": 86}}),
    );
    let remembered = || store.get(Some(UNIT)).unwrap();

    let replayed = replay_remembered(&mut mouse, &device, &store, &reporting, &never);
    assert_eq!(replayed.unwrap(), 0);
    store.set_enabled(&device, true).unwrap();
    let count = apply_profile(
        &mut mouse,
        &device,
        &desired,
        Some(&store),
        &reporting,
        &never,
    );
    assert_eq!(count.unwrap(), 2);
    let saved = remembered().unwrap().settings;
    assert_eq!(saved["dpi"], 1600);
    assert_eq!(saved["reprogrammable-keys"]["83"], 86);
    assert_eq!(saved["reprogrammable-keys"]["82"], 82);

    // The mouse lost its settings; the replay restores them.
    mouse.device = device.clone();
    let lost = remembered().unwrap();
    assert_eq!(
        lost_settings(&mouse.device.settings, &lost),
        ["dpi", "reprogrammable-keys"]
    );
    let replayed = replay_remembered(&mut mouse, &device, &store, &reporting, &never);
    assert_eq!(replayed.unwrap(), 15);
    assert!(lost_settings(&mouse.device.settings, &lost).is_empty());

    // A failing store does not stop the changes, but is reported.
    fs::write(&store.path, "broken").unwrap();
    let desired = profile(&device, json!({"dpi": 800, "haptic-level": 35}));
    let error = apply_profile(
        &mut mouse,
        &device,
        &desired,
        Some(&store),
        &reporting,
        &never,
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with(
        "Applied 2/2 changes, but remembered settings were not updated: Cannot save "
    ));
    assert_eq!(*get(&mouse.device, "haptic-level"), 35);
    assert_eq!(fs::read_to_string(&store.path).unwrap(), "broken");
}

/// `[error or null, document]` cases for one store.
fn check_documents(cases: &Value, path: &Path, read: impl Fn() -> Result<()>) {
    for case in list(cases) {
        fs::write(path, case[1].to_string()).unwrap();
        let error = read().err().map(|error| error.to_string());
        let expected = case[0]
            .as_str()
            .map(|message| format!("Cannot read {}: {message}", path.display()));
        assert_eq!(error, expected, "{}", case[1]);
    }
}

#[test]
fn documents_are_accepted_and_refused_like_in_python() {
    let golden = golden();
    let directory = tempfile::tempdir().unwrap();
    let remembered = RememberedSettingsStore::new(directory.path().join("remembered.json"));
    check_documents(&golden["remembered"], &remembered.path, || {
        remembered.read().map(drop)
    });
    let profiles = ProfileStore::new(directory.path().join("profiles.json"));
    check_documents(&golden["profiles"], &profiles.path, || {
        profiles.read().map(drop)
    });
    let intent = directory.path().join("integration.json");
    assert_eq!(read_integration_intent(&intent), None);
    for case in list(&golden["intents"]) {
        fs::write(&intent, case[0].to_string()).unwrap();
        assert_eq!(json!(read_integration_intent(&intent)), case[1], "{case}");
    }
    fs::write(&intent, "{not json").unwrap();
    assert_eq!(read_integration_intent(&intent), None);

    fs::write(&profiles.path, " ".repeat(1024 * 1024 + 1)).unwrap();
    let error = profiles.read().unwrap_err().to_string();
    assert!(error.ends_with("Profile file is too large."));
    fs::write(&remembered.path, " ".repeat(262_145)).unwrap();
    assert!(remembered.read().is_err());
    fs::remove_file(&remembered.path).unwrap();
    symlink(&profiles.path, &remembered.path).unwrap();
    assert!(remembered.read().is_err());
}

#[test]
fn files_are_those_of_python() {
    let files = golden()["files"].take();
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("a/state");
    let check = |path: &Path, name: &str| {
        let metadata = fs::metadata(path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            files[name].as_str().unwrap()
        );
    };
    let device = demo_device(json!({}));
    let store = RememberedSettingsStore::new(state.join("remembered.json"));
    let update = |values, key| store.update_confirmed(DEMO, object(values), key).unwrap();
    update(json!({"dpi": 1600}), None);
    assert!(!state.exists());
    store.set_enabled(&device, true).unwrap();
    update(json!({"dpi": 1600}), None);
    update(json!({"reprogrammable-keys": 86}), Some(83));
    update(json!({"scroll-ratchet": 1, "smart-shift": 1}), None);
    check(&store.path, "remembered.json");
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let store = ProfileStore::new(state.join("profiles.json"));
    store.save(" Work ", &device).unwrap();
    let free = demo_device(json!({"scroll-ratchet": 1, "smart-shift": 1}));
    store.save("Free spin", &free).unwrap();
    check(&store.path, "profiles.json");

    let intent = state.join("integration.json");
    save_integration_intent(&intent, true, Some(UNIT)).unwrap();
    check(&intent, "intent_on");
    save_integration_intent(&intent, false, None).unwrap();
    check(&intent, "intent_off");
}

#[test]
fn a_symlinked_integration_intent_is_replaced_so_that_it_can_be_read() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("elsewhere.json");
    fs::write(&target, "{}").unwrap();
    let intent = directory.path().join("state/integration.json");
    fs::create_dir(intent.parent().unwrap()).unwrap();
    symlink(&target, &intent).unwrap();
    save_integration_intent(&intent, true, Some(UNIT)).unwrap();
    assert_eq!(read_integration_intent(&intent).as_deref(), Some(UNIT));
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
}

#[test]
fn remembering_is_opt_in_and_only_follows_confirmed_settings() {
    let directory = tempfile::tempdir().unwrap();
    let store = RememberedSettingsStore::new(directory.path().join("remembered.json"));
    let mut device = demo_device(json!({}));
    let settings = || store.get(Some(DEMO)).unwrap().unwrap().settings;
    store.set_enabled(&device, true).unwrap();
    set(&mut device, "dpi", 1600.into());
    assert_eq!(settings()["dpi"], 1000);
    for command in ["haptic-play", "change-host", "unknown"] {
        let error = store.update_confirmed(DEMO, object(json!({command: 0})), None);
        assert!(error.unwrap_err().to_string().contains("commands"));
    }
    assert!(
        store
            .update_confirmed("unit:00000000", Settings::new(), None)
            .is_err()
    );
    // Another mouse is not remembered by accident.
    store
        .update_confirmed(UNIT, object(json!({"dpi": 1600})), None)
        .unwrap();
    assert_eq!(store.read().unwrap().len(), 1);
    // The free-spin placeholder never replaces the threshold.
    let update = |values| store.update_confirmed(DEMO, object(values), None).unwrap();
    update(json!({"scroll-ratchet": 1, "smart-shift": 1}));
    assert_eq!(settings()["smart-shift"], 20);
    update(json!({"scroll-ratchet": 2, "smart-shift": 25}));
    assert_eq!(settings()["smart-shift"], 25);
    // An invalid value is not saved.
    let before = store.read().unwrap();
    assert!(
        store
            .update_confirmed(DEMO, object(json!({"dpi": 65536})), None)
            .is_err()
    );
    assert_eq!(store.read().unwrap(), before);

    store.set_enabled(&device, false).unwrap();
    assert_eq!(store.get(Some(DEMO)).unwrap(), None);
    assert_eq!(store.get(None).unwrap(), None);
    device.stable_id = None;
    assert!(store.set_enabled(&device, true).is_err());
}

#[test]
fn profile_names_are_checked_and_other_profiles_are_kept() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("dotfiles/profiles.json");
    fs::create_dir(target.parent().unwrap()).unwrap();
    let store = ProfileStore::new(directory.path().join("profiles.json"));
    let device = demo_device(json!({}));
    for name in ["", "  ", "a\nb", &"é".repeat(65)] {
        assert!(store.save(name, &device).is_err(), "{name:?}");
    }
    assert!(!store.path.exists());

    let old = json!({"model": "MX Master 4", "settings": {}, "note": "mine"});
    fs::write(
        &target,
        json!({"version": 1, "profiles": {"Old": old}}).to_string(),
    )
    .unwrap();
    symlink(&target, &store.path).unwrap();
    let lock = directory.path().join("profiles.json.lock");
    symlink("dotfiles/profiles.json.lock", &lock).unwrap();
    store.save(&"é".repeat(64), &device).unwrap();
    assert!(store.path.is_symlink() && lock.is_symlink());
    let saved: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(saved["profiles"]["Old"], old);
    assert_eq!(store.read().unwrap().len(), 2);
    // The document and its lock, but no temporary file.
    assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 2);

    // One more profile would make the file larger than the limit of `read`.
    let full =
        json!({"model": "MX Master 4", "settings": {}, "note": "a".repeat(1024 * 1024 - 150)});
    let full = json!({"version": 1, "profiles": {"Old": full}}).to_string();
    fs::write(&target, &full).unwrap();
    let error = store.save("Work", &device).unwrap_err().to_string();
    assert!(error.ends_with("Profile file is too large."), "{error}");
    assert_eq!(fs::read_to_string(&target).unwrap(), full);
    assert_eq!(store.read().unwrap().len(), 1);

    fs::write(&target, "broken").unwrap();
    let error = store.save("Work", &device).unwrap_err().to_string();
    assert!(error.starts_with("Cannot read "));
    assert_eq!(fs::read_to_string(&target).unwrap(), "broken");
}

#[test]
fn concurrent_saves_keep_every_profile() {
    let directory = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(directory.path().join("profiles.json"));
    let device = demo_device(json!({}));
    let start = Barrier::new(8);
    thread::scope(|scope| {
        for index in 0..8 {
            let (store, device, start) = (&store, &device, &start);
            scope.spawn(move || {
                start.wait();
                store.save(&index.to_string(), device).unwrap();
            });
        }
    });
    assert_eq!(store.read().unwrap().len(), 8);
}

#[test]
fn a_reply_lists_every_confirmed_value() {
    let reply: WriteReply = serde_json::from_value(
        json!({"id": 3, "ok": true, "value": 2, "values": {"smart-shift": 20}}),
    )
    .unwrap();
    assert!(!reply.refresh_required);
    assert_eq!(
        Value::from(reply.confirmed("scroll-ratchet")),
        json!({"scroll-ratchet": 2, "smart-shift": 20})
    );
}

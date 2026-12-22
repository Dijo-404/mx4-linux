//! Requests to the mouse, from a worker thread: the device process or the preview's mouse.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use mx4_core::profiles::{self, Profile, RememberedSettingsStore, WriteReply};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::device_process::DeviceProcess;

/// A mouse as the last scan or change confirmed it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Device {
    /// The connection, the stable ID and the settings.
    #[serde(flatten)]
    pub unit: profiles::Device,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(flatten)]
    pub battery: Battery,
    #[serde(default)]
    pub identity_source: Option<String>,
    #[serde(default)]
    pub easy_switch: EasySwitch,
}

impl Device {
    /// The stable ID, if it is one that settings may be bound to.
    pub fn identity(&self) -> Option<&str> {
        let identity = self.unit.stable_id.as_deref();
        identity.filter(|identity| mx4_core::reporting::valid_identity(identity))
    }

    pub fn setting(&self, name: &str) -> Option<&profiles::Setting> {
        self.unit
            .settings
            .iter()
            .find(|setting| setting.name == name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Battery {
    /// The text to show, for example `80%`.
    #[serde(default)]
    pub battery: Option<String>,
    #[serde(default)]
    pub battery_percent: Option<f64>,
    /// Unix time.
    #[serde(default)]
    pub battery_observed_at: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct EasySwitch {
    pub supported: bool,
    #[serde(default)]
    pub current: Option<u8>,
    #[serde(default)]
    pub hosts: Vec<Computer>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Computer {
    pub index: u8,
    pub name: String,
    /// `None` if the mouse did not say.
    pub paired: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Scan {
    pub devices: Vec<Device>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

impl Scan {
    /// The awake mouse with this stable ID.
    pub fn online(&self, identity: &str) -> Option<&Device> {
        let mut devices = self.devices.iter();
        devices
            .find(|device| device.unit.online && device.unit.stable_id.as_deref() == Some(identity))
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Diagnostic {
    #[serde(default)]
    pub path: Option<String>,
    pub message: String,
    #[serde(default)]
    pub permission_denied: bool,
}

/// A confirmed change.
#[derive(Clone, Debug)]
pub struct Written {
    pub reply: WriteReply,
    /// Why the remembered settings could not follow. The mouse did change, so it is a side note.
    pub remember_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HostSwitch {
    /// false if this computer was selected already.
    pub requested: bool,
    pub message: String,
}

#[cfg(test)]
type Script = Arc<dyn Fn(&Value) -> Result<Value> + Send + Sync>;

#[derive(Clone)]
enum Mouse {
    Process(Arc<DeviceProcess>),
    Demo(Arc<Mutex<DemoMouse>>),
    #[cfg(test)]
    Scripted(Script),
}

/// Clone it into every job. All functions block, so never call them on the main thread.
#[derive(Clone)]
pub struct Backend {
    mouse: Mouse,
    pub remembered: RememberedSettingsStore,
    /// Where the ownership journals and their locks are.
    reporting: PathBuf,
}

impl Backend {
    pub fn new(
        process: Arc<DeviceProcess>,
        remembered: RememberedSettingsStore,
        reporting: PathBuf,
    ) -> Self {
        Self {
            mouse: Mouse::Process(process),
            remembered,
            reporting,
        }
    }

    /// The preview's simulated mouse. It never touches a device.
    pub fn demo(remembered: RememberedSettingsStore, reporting: PathBuf) -> Self {
        Self {
            mouse: Mouse::Demo(Arc::default()),
            remembered,
            reporting,
        }
    }

    /// Answer every request with a function of the test.
    #[cfg(test)]
    pub fn scripted(
        self,
        answer: impl Fn(&Value) -> Result<Value> + Send + Sync + 'static,
    ) -> Self {
        Self {
            mouse: Mouse::Scripted(Arc::new(answer)),
            ..self
        }
    }

    /// Send one request of the device protocol and wait for its reply.
    pub fn request(&self, request: Value) -> Result<Value> {
        match &self.mouse {
            Mouse::Process(process) => process.request(request),
            Mouse::Demo(mouse) => {
                let mut mouse = mouse.lock().unwrap_or_else(PoisonError::into_inner);
                mouse.answer(&request)
            }
            #[cfg(test)]
            Mouse::Scripted(answer) => answer(&request),
        }
    }

    pub fn scan(&self) -> Result<Scan> {
        reply(self.request(json!({"op": "scan"}))?)
    }

    /// Change one setting of exactly this mouse, and let the remembered settings follow.
    pub fn write(
        &self,
        device: &profiles::Device,
        setting: &str,
        value: &Value,
        key: Option<u16>,
    ) -> Result<Written> {
        let reply = profiles::Backend::write(&mut self.clone(), device, setting, value, key)?;
        let remember_error = match &device.stable_id {
            Some(identity) if setting != "haptic-play" => self
                .remembered
                .update_confirmed(identity, reply.confirmed(setting), key)
                .err()
                .map(|error| error.to_string()),
            _ => None,
        };
        Ok(Written {
            reply,
            remember_error,
        })
    }

    pub fn battery(&self, device: &profiles::Device) -> Result<Battery> {
        reply(self.request(about("battery", device))?)
    }

    /// Restore button reporting that an earlier run left diverted.
    pub fn recover(&self, device: &profiles::Device) -> Result<()> {
        self.request(about("recover", device)).map(drop)
    }

    pub fn switch_host(&self, device: &profiles::Device, index: u8) -> Result<HostSwitch> {
        let mut request = about("switch_host", device);
        request["index"] = index.into();
        reply(self.request(request)?)
    }

    /// Apply a saved profile and return the number of changes.
    pub fn apply_profile(
        &self,
        device: &profiles::Device,
        profile: &Profile,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<usize> {
        let remember = Some(&self.remembered);
        profiles::apply_profile(
            &mut self.clone(),
            device,
            profile,
            remember,
            &self.reporting,
            cancelled,
        )
    }

    /// Reapply the remembered settings of this mouse, if there are any.
    pub fn replay_remembered(
        &self,
        device: &profiles::Device,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<usize> {
        let store = &self.remembered;
        profiles::replay_remembered(&mut self.clone(), device, store, &self.reporting, cancelled)
    }
}

/// The access of profiles, which remember their changes themselves.
impl profiles::Backend for Backend {
    fn scan(&mut self) -> Result<Vec<profiles::Device>> {
        let scan = Backend::scan(self)?;
        Ok(scan.devices.into_iter().map(|device| device.unit).collect())
    }

    fn write(
        &mut self,
        device: &profiles::Device,
        setting: &str,
        value: &Value,
        key: Option<u16>,
    ) -> Result<WriteReply> {
        let mut request = about("write", device);
        request["setting"] = setting.into();
        request["value"] = value.clone();
        if let Some(key) = key {
            request["key"] = key.into();
        }
        reply(self.request(request)?)
    }
}

/// A request that names the mouse by its connection and by its identity.
fn about(op: &str, device: &profiles::Device) -> Value {
    let mut request = json!({"op": op, "device_id": device.id});
    if let Some(identity) = &device.stable_id {
        request["expected_stable_id"] = identity.as_str().into();
    }
    request
}

fn reply<T: serde::de::DeserializeOwned>(reply: Value) -> Result<T> {
    serde_json::from_value(reply).context("Invalid device response.")
}

/// An explicitly selected preview, with no physical device access.
struct DemoMouse {
    device: Value,
}

impl Default for DemoMouse {
    fn default() -> Self {
        let choices = |values: &[(i64, &str)]| -> Value {
            values
                .iter()
                .map(|(value, label)| json!({"value": value, "label": label}))
                .collect()
        };
        let numbers = |values: &[i64]| -> Value {
            values
                .iter()
                .map(|value| json!({"value": value, "label": value.to_string()}))
                .collect()
        };
        let waveforms: Value = (0..15)
            .chain([27])
            .map(|value| json!({"value": value, "label": format!("Waveform {value}")}))
            .collect();
        let buttons = [82, 83, 86, 195, 196, 416];
        let keys: Value = buttons
            .iter()
            .zip([
                "Middle button",
                "Back button",
                "Forward button",
                "Gesture button",
                "Wheel mode button",
                "Haptic panel",
            ])
            .map(|(value, label)| {
                json!({"value": value, "label": label, "choices": numbers(&buttons)})
            })
            .collect();
        let mappings: serde_json::Map<_, _> = buttons
            .iter()
            .map(|cid| (cid.to_string(), json!(cid)))
            .collect();
        let hosts: Value = (0..3)
            .map(|index| {
                json!({"index": index, "name": format!("Computer {} (demo)", index + 1), "paired": index < 2})
            })
            .collect();
        let device = json!({
            "id": "demo",
            "name": "MX Master 4 · Demo",
            "online": true,
            "path": "simulated",
            "number": 1,
            "battery": "80% (simulated)",
            "stable_id": "demo:mx-master-4",
            "identity_source": "demo",
            "battery_percent": 80,
            "battery_observed_at": unix_time(),
            "easy_switch": {"supported": true, "count": 3, "current": 0, "hosts": hosts},
            "settings": [
                {
                    "name": "dpi",
                    "label": "Pointer resolution",
                    "description": "Dots per inch.",
                    "kind": "choice",
                    "value": 1000,
                    "choices": numbers(&[400, 800, 1000, 1600, 3200, 8000]),
                },
                {
                    "name": "smart-shift",
                    "label": "SmartShift threshold",
                    "description": "Wheel speed that switches to free spin.",
                    "kind": "range",
                    "value": 20,
                    "minimum": 1,
                    "maximum": 50,
                },
                {
                    "name": "scroll-ratchet",
                    "label": "Wheel mode",
                    "description": "Ratchet or free spin.",
                    "kind": "choice",
                    "value": 2,
                    "choices": choices(&[(1, "Free spin"), (2, "Ratchet")]),
                },
                {
                    "name": "hires-smooth-invert",
                    "label": "Reverse vertical scrolling",
                    "description": "Reverse the wheel direction.",
                    "kind": "toggle",
                    "value": false,
                },
                {
                    "name": "thumb-scroll-invert",
                    "label": "Reverse thumb wheel",
                    "description": "Reverse horizontal scrolling.",
                    "kind": "toggle",
                    "value": false,
                },
                {
                    "name": "haptic-level",
                    "label": "Haptic strength",
                    "description": "Set to zero to turn haptics off.",
                    "kind": "range",
                    "value": 50,
                    "minimum": 0,
                    "maximum": 100,
                },
                {
                    "name": "haptic-play",
                    "label": "Play a haptic waveform",
                    "description": "Send a single haptic effect to the mouse.",
                    "kind": "choice",
                    "value": null,
                    "choices": waveforms,
                },
                {
                    "name": "scroll-ratchet-torque",
                    "label": "Wheel ratchet strength",
                    "description": "Resistance of the wheel detents.",
                    "kind": "range",
                    "value": 50,
                    "minimum": 1,
                    "maximum": 100,
                },
                {
                    "name": "hires-smooth-resolution",
                    "label": "High-resolution scrolling",
                    "description": "Report finer vertical scroll steps.",
                    "kind": "toggle",
                    "value": true,
                },
                {
                    "name": "force-sensing",
                    "label": "Haptic panel force",
                    "description": "Raw supported pressure threshold.",
                    "kind": "range",
                    "value": 4515,
                    "minimum": 4515,
                    "default": 5644,
                    "maximum": 7507,
                },
                {
                    "name": "reprogrammable-keys",
                    "label": "Button assignments",
                    "description": "Choose a built-in mouse function.",
                    "kind": "map_choice",
                    "value": mappings,
                    "keys": keys,
                },
            ],
        });
        Self { device }
    }
}

impl DemoMouse {
    /// The same requests and replies as the device process.
    fn answer(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().unwrap_or_default();
        if op == "scan" {
            return Ok(json!({"ok": true, "devices": [self.device], "diagnostics": []}));
        }
        ensure!(request["device_id"] == "demo", "Unknown demo device.");
        ensure!(
            request["expected_stable_id"] == self.device["stable_id"],
            "Demo mouse identity changed."
        );
        match op {
            "write" => {
                let settings = self.device["settings"].as_array_mut();
                let setting = settings
                    .into_iter()
                    .flatten()
                    .find(|setting| setting["name"] == request["setting"])
                    .context("Setting is not supported by this application")?;
                let value = request["value"].clone();
                match request["key"].as_u64() {
                    Some(key) => setting["value"][key.to_string()] = value.clone(),
                    None => setting["value"] = value.clone(),
                }
                Ok(json!({"ok": true, "value": value}))
            }
            "battery" => Ok(json!({
                "ok": true,
                "stable_id": self.device["stable_id"],
                "battery": "80% (simulated)",
                "battery_percent": 80,
                "battery_observed_at": unix_time(),
            })),
            "recover" => Ok(json!({"ok": true, "restored": true})),
            "switch_host" => {
                let index = &request["index"];
                ensure!(
                    *index == 0 || *index == 1,
                    "Unknown or unpaired demo channel"
                );
                Ok(json!({
                    "ok": true,
                    "requested": *index != self.device["easy_switch"]["current"],
                    "message": "Simulated switch requested; no physical mouse was changed.",
                }))
            }
            _ => bail!("Unknown operation; use scan or write"),
        }
    }
}

fn unix_time() -> f64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::support::{IDENTITY, Sim};
    use mx4_core::profiles::Domain;
    use mx4_device::engine::Engine;
    use mx4_device::hidraw::Connection::Bolt;
    use std::sync::mpsc;

    /// A backend whose requests the real device engine answers, with a simulated mouse.
    fn simulated(directory: &std::path::Path, sim: &Sim) -> Backend {
        let (requests, received) = mpsc::channel::<(Value, mpsc::Sender<Value>)>();
        let (sim, journals) = (sim.clone(), directory.join("reporting"));
        // It ends with the backend.
        std::thread::spawn(move || {
            let mut engine = Engine::new(sim.hardware(), journals, std::io::sink());
            for (request, reply) in received {
                reply.send(engine.handle(&request)).unwrap();
            }
        });
        let requests = Mutex::new(requests);
        let store = RememberedSettingsStore::new(directory.join("state/remembered.json"));
        Backend::demo(store, directory.join("reporting")).scripted(move |request| {
            let (sender, reply) = mpsc::channel();
            requests
                .lock()
                .unwrap()
                .send((request.clone(), sender))
                .unwrap();
            let reply = reply.recv().unwrap();
            match reply["error"].as_str() {
                Some(error) => bail!("{error}"),
                None => Ok(reply),
            }
        })
    }

    #[test]
    fn every_request_and_reply_is_that_of_the_device() {
        let directory = tempfile::tempdir().unwrap();
        let sim = Sim::new(Bolt);
        let backend = simulated(directory.path(), &sim);
        let scan = backend.scan().unwrap();
        let mouse = scan.online(IDENTITY).unwrap();
        assert_eq!(mouse.identity(), Some(IDENTITY));
        assert_eq!(mouse.battery.battery_percent, Some(85.0));
        assert_eq!(mouse.easy_switch.current, Some(0));
        let unit = &mouse.unit;
        backend.remembered.set_enabled(unit, true).unwrap();

        // The mouse reports the related setting as well, and both are remembered.
        let written = backend
            .write(unit, "smart-shift", &json!(25), None)
            .unwrap();
        assert_eq!(written.reply.value, 25);
        assert_eq!(written.remember_error, None);
        backend
            .write(unit, "reprogrammable-keys", &json!(86), Some(83))
            .unwrap();
        backend.write(unit, "haptic-play", &json!(1), None).unwrap();
        let remembered = backend.remembered.get(Some(IDENTITY)).unwrap().unwrap();
        assert_eq!(remembered.settings["smart-shift"], 25);
        assert_eq!(remembered.settings["reprogrammable-keys"]["83"], 86);
        assert_eq!(sim.lock().mouse.played, [1]);

        let battery = backend.battery(unit).unwrap();
        assert!(battery.battery_percent == Some(85.0) && battery.battery_observed_at.is_some());
        backend.recover(unit).unwrap();
        assert!(!backend.switch_host(unit, 0).unwrap().requested);
        assert!(backend.switch_host(unit, 2).is_err());
        assert!(backend.switch_host(unit, 1).unwrap().requested);

        // Another mouse on the same connection is never touched.
        let mut other = unit.clone();
        other.stable_id = Some("unit:00000000".to_owned());
        assert!(backend.write(&other, "dpi", &json!(1600), None).is_err());
        assert!(backend.battery(&other).is_err() && backend.recover(&other).is_err());
        assert_eq!(sim.lock().mouse.dpi, 1000);
    }

    #[test]
    fn a_damaged_store_never_fails_a_confirmed_change() {
        for elsewhere in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let sim = Sim::new(Bolt);
            let backend = simulated(directory.path(), &sim);
            let path = &backend.remembered.path;
            let state = directory.path().join("state");
            if elsewhere {
                let target = directory.path().join("elsewhere");
                std::fs::create_dir(&target).unwrap();
                std::os::unix::fs::symlink(target, state).unwrap();
            } else {
                std::fs::create_dir(state).unwrap();
            }
            std::fs::write(path, r#"{"version": 2, "units": {}}"#).unwrap();
            let device = backend.scan().unwrap().devices.remove(0).unit;
            let written = backend.write(&device, "dpi", &json!(1600), None).unwrap();
            assert_eq!(written.reply.value, 1600);
            let note = written.remember_error.unwrap();
            assert!(note.contains(path.to_str().unwrap()), "{note}");

            let profile = Profile {
                model: "MX Master 4".to_owned(),
                demo: false,
                settings: serde_json::from_value(json!({"dpi": 800, "haptic-level": 35})).unwrap(),
            };
            let error = backend.apply_profile(&device, &profile, &|| false);
            let error = error.unwrap_err().to_string();
            assert!(
                error.contains("Applied 2/2 changes, but remembered settings were not updated"),
                "{error}"
            );
            let mouse = &sim.lock().mouse;
            assert_eq!((mouse.dpi, mouse.haptic[1]), (800, 35));
        }
    }

    #[test]
    fn the_preview_offers_every_setting_and_keeps_changes() {
        let directory = tempfile::tempdir().unwrap();
        let store = RememberedSettingsStore::new(directory.path().join("remembered.json"));
        let backend = Backend::demo(store, directory.path().to_owned());
        let scan = backend.scan().unwrap();
        let device = &scan.devices[0];
        assert_eq!(scan.online("demo:mx-master-4"), Some(device));
        assert_eq!(device.identity(), Some("demo:mx-master-4"));
        assert_eq!(device.unit.settings.len(), 11);
        assert_eq!(device.battery.battery_percent, Some(80.0));
        assert_eq!(device.easy_switch.hosts[2].paired, Some(false));
        // SmartShift has the range of the real mouse.
        let Domain::Range {
            minimum, maximum, ..
        } = device.setting("smart-shift").unwrap().domain
        else {
            panic!("a range");
        };
        assert_eq!((minimum, maximum), (1, 50));
        let request = json!({"op": "write", "device_id": "demo", "expected_stable_id": "demo:mx-master-4",
            "setting": "reprogrammable-keys", "key": 83, "value": 86});
        backend.request(request).unwrap();
        let scan = backend.scan().unwrap();
        assert_eq!(
            scan.devices[0]
                .setting("reprogrammable-keys")
                .unwrap()
                .value["83"],
            86
        );
        assert!(
            backend
                .request(json!({"op": "battery", "device_id": "other"}))
                .is_err()
        );
    }
}

//! Saved mouse settings: profiles that the user applies, and the settings remembered for each
//! mouse. Commands such as haptic playback are never stored or replayed.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::quoted;
use crate::reporting::{Ownership, configuration_lock, valid_identity};
use crate::storage;

const MODEL: &str = "MX Master 4";
const MAPPINGS: &str = "reprogrammable-keys";
const MAX_PROFILE_BYTES: u64 = 1024 * 1024;
const MAX_REMEMBERED_BYTES: u64 = 262_144;
const MAX_INTENT_BYTES: u64 = 4096;
const MAX_UNITS: usize = 64;
const MAX_MAPPINGS: usize = 64;

const COMMAND_SETTINGS: [&str; 6] = [
    "haptic-play",
    "change-host",
    "switch_host",
    "recover",
    "pair",
    "unpair",
];
/// Every setting of the device process, except the command `haptic-play`.
const REMEMBERED_SETTINGS: [&str; 10] = [
    "dpi",
    "smart-shift",
    "scroll-ratchet",
    "scroll-ratchet-torque",
    "hires-smooth-invert",
    "hires-smooth-resolution",
    "thumb-scroll-invert",
    MAPPINGS,
    "haptic-level",
    "force-sensing",
];

/// Setting name to value. Button mappings are an object from control ID to control ID.
pub type Settings = Map<String, Value>;

/// The part of a scanned mouse that settings need.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// The connection, which changes when the mouse reconnects.
    pub id: String,
    pub online: bool,
    pub stable_id: Option<String>,
    pub settings: Vec<Setting>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub name: String,
    pub label: String,
    pub description: String,
    /// Null if it is unknown, and for a command.
    #[serde(default)]
    pub value: Value,
    #[serde(flatten)]
    pub domain: Domain,
}

/// What a setting accepts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Domain {
    Toggle,
    Choice {
        choices: Vec<Choice>,
    },
    Range {
        minimum: i64,
        maximum: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        default: Option<i64>,
    },
    MapChoice {
        keys: Vec<KeyChoices>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub value: i64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyChoices {
    pub value: u16,
    pub label: String,
    pub choices: Vec<Choice>,
}

/// Access to the mouse: the device process, or the preview.
pub trait Backend {
    fn scan(&mut self) -> Result<Vec<Device>>;

    /// Change one setting, or the button `key` of the button mappings.
    ///
    /// The implementation verifies the stable ID of `device` again and reads the value back.
    fn write(
        &mut self,
        device: &Device,
        setting: &str,
        value: &Value,
        key: Option<u16>,
    ) -> Result<WriteReply>;
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WriteReply {
    /// The value that the mouse confirmed.
    pub value: Value,
    /// Other settings that this change can affect, as far as they could be read.
    #[serde(default)]
    pub values: Settings,
    #[serde(default)]
    pub refresh_required: bool,
}

impl WriteReply {
    /// All confirmed values, for [`RememberedSettingsStore::update_confirmed`].
    pub fn confirmed(&self, setting: &str) -> Settings {
        let mut confirmed = Settings::from_iter([(setting.to_owned(), self.value.clone())]);
        confirmed.extend(self.values.clone());
        confirmed
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub model: String,
    /// Saved in the preview, and only usable there.
    #[serde(default)]
    pub demo: bool,
    pub settings: Settings,
}

impl Profile {
    fn of(device: &Device) -> Self {
        Self {
            model: MODEL.to_owned(),
            demo: device.is_demo(),
            settings: settings_snapshot(&device.settings),
        }
    }
}

impl Device {
    fn is_demo(&self) -> bool {
        self.stable_id.as_deref().is_some_and(is_demo)
    }
}

fn is_demo(identity: &str) -> bool {
    identity.starts_with("demo:")
}

/// In free spin the mouse reports SmartShift as 1, which is not the user's threshold.
fn without_free_spin_threshold(mut settings: Settings) -> Settings {
    if settings
        .get("scroll-ratchet")
        .is_some_and(|mode| *mode == 1)
    {
        settings.shift_remove("smart-shift");
    }
    settings
}

/// The current values that a profile can restore.
pub fn settings_snapshot(settings: &[Setting]) -> Settings {
    without_free_spin_threshold(
        settings
            .iter()
            .filter(|item| !COMMAND_SETTINGS.contains(&item.name.as_str()) && !item.value.is_null())
            .map(|item| (item.name.clone(), item.value.clone()))
            .collect(),
    )
}

/// `profiles.json`: the profiles that the user saved, by name.
#[derive(Clone, Debug)]
pub struct ProfileStore {
    pub path: PathBuf,
}

impl Default for ProfileStore {
    fn default() -> Self {
        Self::new(storage::config_dir().join("profiles.json"))
    }
}

impl ProfileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn read(&self) -> Result<IndexMap<String, Profile>> {
        self.read_entries()?
            .into_iter()
            .map(|(name, entry)| Ok((name, serde_json::from_value(entry)?)))
            .collect::<Result<_>>()
            .map_err(|_| self.cannot_read("Invalid profile entry."))
    }

    /// The entries as they are in the file, so that saving one keeps everything in the others.
    fn read_entries(&self) -> Result<Map<String, Value>> {
        let read = || {
            let file = match File::open(&self.path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
                Err(error) => return Err(error.into()),
            };
            let raw = storage::read_bounded(file, MAX_PROFILE_BYTES)?
                .context("Profile file is too large.")?;
            let mut data: Value = serde_json::from_slice(&raw)?;
            let profiles = match data.get_mut("profiles").map(Value::take) {
                Some(Value::Object(profiles)) if data["version"] == 1 => profiles,
                _ => bail!("Unsupported profile format."),
            };
            ensure!(
                profiles.values().all(|entry| entry["settings"].is_object()),
                "Invalid profile entry."
            );
            Ok(profiles)
        };
        read().map_err(|error: anyhow::Error| self.cannot_read(error))
    }

    fn cannot_read(&self, error: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("Cannot read {}: {error}", self.path.display())
    }

    /// Save the current settings of `device`, replacing a profile with the same name.
    pub fn save(&self, name: &str, device: &Device) -> Result<()> {
        let name = name.trim();
        ensure!(
            (1..=64).contains(&name.chars().count()) && !name.chars().any(|c| c < ' '),
            "Choose a profile name of 1–64 characters."
        );
        let entry = serde_json::to_value(Profile::of(device))?;
        let cannot_save =
            |error: anyhow::Error| anyhow!("Cannot save {}: {error}", self.path.display());
        let _lock = self.lock().map_err(cannot_save)?;
        let mut profiles = self.read_entries()?;
        profiles.insert(name.to_owned(), entry);
        let text = serde_json::to_string_pretty(&json!({"version": 1, "profiles": profiles}))?;
        // `read` limits the file with its final newline.
        if text.len() as u64 >= MAX_PROFILE_BYTES {
            return Err(cannot_save(anyhow!("Profile file is too large.")));
        }
        storage::atomic_write(&storage::link_target(&self.path), &text)
            .map_err(|error| cannot_save(error.into()))
    }

    fn lock(&self) -> Result<storage::FileLock> {
        if let Some(directory) = self.path.parent() {
            storage::create_dir(directory)?;
        }
        let mut path = self.path.clone().into_os_string();
        path.push(".lock");
        storage::file_lock(&storage::link_target(Path::new(&path)), true)
    }
}

/// Write a profile to the mouse and return the number of changes, 0 if it has these settings.
///
/// The whole profile is checked before the first change. Changes that the mouse confirmed are
/// passed on to `remember`. The caller must have stopped the listener: `reporting` is the
/// [`reporting_dir`](crate::reporting::reporting_dir), whose locks exclude it.
pub fn apply_profile(
    backend: &mut impl Backend,
    device: &Device,
    profile: &Profile,
    remember: Option<&RememberedSettingsStore>,
    reporting: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize> {
    let demo = device.is_demo();
    ensure!(
        profile.model == MODEL && profile.demo == demo,
        "This profile is for a different model or preview mode."
    );
    if demo {
        return apply_settings(backend, device, &profile.settings, remember, cancelled);
    }
    let identity = device
        .stable_id
        .as_deref()
        .filter(|identity| valid_identity(identity))
        .context("A verified mouse identity is required before applying settings")?;
    ensure!(!cancelled(), "Profile cancelled before discovery");
    let device = backend
        .scan()?
        .into_iter()
        .find(|item| item.online && item.stable_id.as_deref() == Some(identity))
        .context("The same mouse is unavailable; wake and refresh it before applying settings")?;
    let _lock = configuration_lock(identity, reporting)?;
    // The journal is released again, because the device process locks it to write a mapping.
    let unfinished = Ownership::acquire(identity, reporting)?.read()?;
    ensure!(
        unfinished.is_none(),
        "Recover previous button reporting before applying a hardware profile"
    );
    apply_settings(backend, &device, &profile.settings, remember, cancelled)
}

struct Change<'a> {
    setting: &'a Setting,
    value: &'a Value,
    key: Option<u16>,
}

impl Change<'_> {
    fn is_threshold(&self) -> bool {
        self.setting.name == "smart-shift"
    }

    fn is_current(&self) -> bool {
        match self.key {
            Some(key) => self.setting.value.get(key.to_string()) == Some(self.value),
            None => self.setting.value == *self.value,
        }
    }
}

fn plan<'a>(settings: &'a [Setting], desired: &'a Settings) -> Result<Vec<Change<'a>>> {
    let mut plan = Vec::new();
    for (name, value) in desired {
        let setting = settings
            .iter()
            .find(|item| item.name == *name && !COMMAND_SETTINGS.contains(&name.as_str()))
            .with_context(|| {
                format!(
                    "Profile setting {} is unavailable on this mouse.",
                    quoted(name)
                )
            })?;
        let Domain::MapChoice { keys } = &setting.domain else {
            check_value(&setting.domain, value, &setting.label)?;
            plan.push(Change {
                setting,
                value,
                key: None,
            });
            continue;
        };
        let mappings = value
            .as_object()
            .with_context(|| format!("Invalid button assignments in {name}."))?;
        for (key, value) in mappings {
            let button = keys
                .iter()
                .find(|button| button.value.to_string() == *key)
                .with_context(|| format!("Unknown button {key} in {name}."))?;
            check_choice(&button.choices, value, "choice")?;
            plan.push(Change {
                setting,
                value,
                key: Some(button.value),
            });
        }
    }
    // The threshold can only be confirmed in ratchet mode: write it after entering that mode, or
    // before leaving it.
    let current_mode = settings
        .iter()
        .find(|item| item.name == "scroll-ratchet")
        .map_or(&Value::Null, |item| &item.value);
    let ends_free = *desired.get("scroll-ratchet").unwrap_or(current_mode) == 1;
    if ends_free {
        // A stored 1 is the free-spin placeholder, not a threshold.
        plan.retain(|change| !change.is_threshold() || *current_mode != 1 && *change.value != 1);
    }
    plan.sort_by_key(|change| change.is_threshold() != ends_free);
    Ok(plan)
}

fn apply_settings(
    backend: &mut impl Backend,
    device: &Device,
    desired: &Settings,
    remember: Option<&RememberedSettingsStore>,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize> {
    let plan = plan(&device.settings, desired)?;
    // The wheel settings affect each other, so a plan is written completely or not at all.
    if plan.iter().all(Change::is_current) {
        return Ok(0);
    }
    let total = plan.len();
    let mut remember_error = None;
    for (completed, change) in plan.iter().enumerate() {
        ensure!(
            !cancelled(),
            "Profile cancelled after {completed}/{total} changes."
        );
        let name = &change.setting.name;
        let reply = backend
            .write(device, name, change.value, change.key)
            .map_err(|error| {
                anyhow!(
                    "Applied {completed}/{total} changes; {name} failed: {error}. Refresh to see current values."
                )
            })?;
        if let (Some(store), Some(identity)) = (remember, &device.stable_id)
            && let Err(error) = store.update_confirmed(identity, reply.confirmed(name), change.key)
        {
            remember_error = Some(error); // The mouse did change, so continue and report it last.
        }
    }
    if let Some(error) = remember_error {
        bail!("Applied {total}/{total} changes, but remembered settings were not updated: {error}");
    }
    Ok(total)
}

fn check_value(domain: &Domain, value: &Value, label: &str) -> Result<()> {
    let valid = match domain {
        Domain::Toggle => value.is_boolean(),
        Domain::Range {
            minimum, maximum, ..
        } => value
            .as_i64()
            .is_some_and(|value| (*minimum..=*maximum).contains(&value)),
        Domain::Choice { choices } => return check_choice(choices, value, label),
        Domain::MapChoice { .. } => false,
    };
    ensure!(valid, "Invalid value {} for {label}.", shown(value));
    Ok(())
}

fn check_choice(choices: &[Choice], value: &Value, label: &str) -> Result<()> {
    ensure!(
        choices.iter().any(|choice| *value == choice.value),
        "Invalid value {} for {label}.",
        shown(value)
    );
    Ok(())
}

/// A value the way 0.2 wrote it in messages.
fn shown(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::String(text) => quoted(text),
        other => other.to_string(),
    }
}

/// `remembered.json`: the confirmed settings of each mouse whose user asked for it, by stable ID.
///
/// They are what the user wants, so an ordinary scan never changes them.
#[derive(Clone, Debug)]
pub struct RememberedSettingsStore {
    pub path: PathBuf,
}

impl Default for RememberedSettingsStore {
    fn default() -> Self {
        Self::new(storage::state_dir().join("remembered.json"))
    }
}

impl RememberedSettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn read(&self) -> Result<IndexMap<String, Profile>> {
        let read = || match storage::read_json(&self.path, MAX_REMEMBERED_BYTES)? {
            Some(data) => remembered_units(data),
            None => Ok(IndexMap::new()),
        };
        read().map_err(|error| anyhow!("Cannot read {}: {error}", self.path.display()))
    }

    /// The settings to restore on this mouse, or `None` if they are not remembered.
    pub fn get(&self, identity: Option<&str>) -> Result<Option<Profile>> {
        match identity.filter(|identity| valid_identity(identity)) {
            Some(identity) => Ok(self.read()?.swap_remove(identity)),
            None => Ok(None),
        }
    }

    /// Start with the current settings of this mouse, or forget them.
    pub fn set_enabled(&self, device: &Device, enabled: bool) -> Result<()> {
        let identity = device
            .stable_id
            .as_deref()
            .filter(|identity| valid_identity(identity))
            .context("A verified mouse identity is required before remembering settings")?;
        self.mutate(|units| {
            if enabled {
                units.insert(identity.to_owned(), Profile::of(device));
            } else {
                units.shift_remove(identity);
            }
            true
        })
    }

    /// Follow a change that the mouse confirmed. Does nothing for a mouse that is not remembered.
    ///
    /// With `key`, the value of `reprogrammable-keys` is the new mapping of that button only.
    pub fn update_confirmed(
        &self,
        identity: &str,
        values: Settings,
        key: Option<u16>,
    ) -> Result<()> {
        ensure!(
            valid_identity(identity),
            "Mouse identity changed before settings could be remembered"
        );
        ensure!(
            values
                .keys()
                .all(|name| REMEMBERED_SETTINGS.contains(&name.as_str())),
            "Playback and host commands cannot be remembered"
        );
        // Without a remembered mouse, no file or directory is created.
        if !self.path.exists() {
            return Ok(());
        }
        self.mutate(|units| {
            let Some(entry) = units.get_mut(identity) else {
                return false;
            };
            for (name, value) in without_free_spin_threshold(values) {
                match key {
                    Some(key) if name == MAPPINGS => {
                        // Reading the store checked that this is an object.
                        if let Value::Object(mappings) = entry
                            .settings
                            .entry(name)
                            .or_insert_with(|| Map::new().into())
                        {
                            mappings.insert(key.to_string(), value);
                        }
                    }
                    _ => {
                        entry.settings.insert(name, value);
                    }
                }
            }
            true
        })
    }

    /// Change the latest entries under the file lock; `update` returns whether to save them.
    fn mutate(&self, update: impl FnOnce(&mut IndexMap<String, Profile>) -> bool) -> Result<()> {
        let change = || {
            if let Some(directory) = self.path.parent() {
                storage::private_dir(directory)?;
            }
            let _lock = storage::file_lock(&self.path.with_extension("lock"), true)?;
            let mut units = self.read()?;
            if !update(&mut units) {
                return Ok(());
            }
            let document = json!({"version": 1, "units": units});
            // The file also has a final newline.
            ensure!(
                (document.to_string().len() as u64) < MAX_REMEMBERED_BYTES,
                "Remembered settings exceed the private store limit"
            );
            remembered_units(document.clone())?;
            storage::atomic_json(&self.path, &document)
        };
        change().map_err(|error| anyhow!("Cannot save {}: {error}", self.path.display()))
    }
}

fn remembered_units(mut data: Value) -> Result<IndexMap<String, Profile>> {
    let units = match data.get_mut("units").map(Value::take) {
        Some(Value::Object(units))
            if data["version"] == 1
                && data.as_object().is_some_and(|data| data.len() == 2)
                && units.len() <= MAX_UNITS =>
        {
            units
        }
        _ => bail!("Invalid remembered settings format"),
    };
    units
        .into_iter()
        .map(|(identity, entry)| {
            let complete = entry.as_object().is_some_and(|entry| {
                entry.len() == 3 && entry.contains_key("model") && entry.contains_key("demo")
            });
            let entry = serde_json::from_value::<Profile>(entry)
                .ok()
                .filter(|entry| {
                    complete
                        && valid_identity(&identity)
                        && entry.model == MODEL
                        && entry.demo == is_demo(&identity)
                })
                .context("Invalid remembered mouse entry")?;
            for (name, value) in &entry.settings {
                check_remembered(name, value)?;
            }
            Ok((identity, entry))
        })
        .collect()
}

fn check_remembered(name: &str, value: &Value) -> Result<()> {
    ensure!(
        REMEMBERED_SETTINGS.contains(&name),
        "Playback/host commands cannot be remembered"
    );
    let positive = |id: &u64| (1..=65535).contains(id);
    if name == MAPPINGS {
        let valid = value.as_object().is_some_and(|mappings| {
            mappings.len() <= MAX_MAPPINGS
                && mappings.iter().all(|(key, value)| {
                    key.bytes().all(|byte| byte.is_ascii_digit())
                        && key.parse().is_ok_and(|key| positive(&key))
                        && value.as_u64().is_some_and(|value| positive(&value))
                })
        });
        ensure!(valid, "Invalid remembered button mapping");
    } else {
        ensure!(
            value.is_boolean() || value.as_u64().is_some_and(|value| value <= 65535),
            "Invalid remembered setting"
        );
    }
    Ok(())
}

/// Restore the remembered settings of this mouse, if there are any. See [`apply_profile`].
pub fn replay_remembered(
    backend: &mut impl Backend,
    device: &Device,
    store: &RememberedSettingsStore,
    reporting: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize> {
    match store.get(device.stable_id.as_deref())? {
        Some(desired) => apply_profile(backend, device, &desired, None, reporting, cancelled),
        None => Ok(0),
    }
}

/// The remembered settings that this readback no longer shows.
pub fn lost_settings<'a>(settings: &[Setting], remembered: &'a Profile) -> Vec<&'a str> {
    let live = |name: &str| {
        settings
            .iter()
            .find(|item| item.name == name)
            .map(|item| &item.value)
    };
    let saved = &remembered.settings;
    let is_one = |value: Option<&Value>| value.is_some_and(|value| *value == 1);
    // Free spin reports SmartShift as 1. Version 0.2.0 also remembered that 1 with free spin.
    let threshold_unknown = is_one(live("scroll-ratchet"))
        || is_one(saved.get("scroll-ratchet")) && is_one(saved.get("smart-shift"));
    saved
        .iter()
        .filter(|(name, value)| {
            let Some(live) = live(name) else {
                return false;
            };
            match (name.as_str(), value) {
                // The mouse's own wheel-mode button toggles the ratchet.
                ("scroll-ratchet", _) => false,
                ("smart-shift", _) if threshold_unknown => false,
                (_, Value::Object(mappings)) => mappings
                    .iter()
                    .any(|(key, mapped)| live.get(key) != Some(mapped)),
                _ => live != *value,
            }
        })
        .map(|(name, _)| name.as_str())
        .collect()
}

/// `integration.json`: whether the user enabled mouse integration, for the next login.
pub fn integration_intent_path() -> PathBuf {
    storage::state_dir().join("integration.json")
}

/// The stable ID for which the user last explicitly enabled integration, or `None`.
pub fn read_integration_intent(path: &Path) -> Option<String> {
    let data = storage::read_json(path, MAX_INTENT_BYTES).ok()??;
    let identity = data.get("stable_id")?.as_str()?;
    (data["enabled"] == true && valid_identity(identity) && !is_demo(identity))
        .then(|| identity.to_owned())
}

/// Store an explicit Enable or Disable. It names only the unit: a device ID contains a hidraw
/// path, which changes.
pub fn save_integration_intent(path: &Path, enabled: bool, stable_id: Option<&str>) -> Result<()> {
    if let Some(directory) = path.parent() {
        storage::private_dir(directory)?;
    }
    storage::atomic_json(
        path,
        &json!({"enabled": enabled, "stable_id": stable_id.unwrap_or_default()}),
    )
}

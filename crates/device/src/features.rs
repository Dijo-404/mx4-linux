//! The settings, buttons, battery and computer channels of the MX Master 4 as typed functions.
//!
//! Feature layouts, labels and descriptions follow Solaar 1.1.20 (GPL-2.0-or-later),
//! `logitech_receiver/{settings_templates,special_keys,hidpp20}.py`.

use std::{iter, rc::Rc};

use anyhow::{Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value as Json;

use crate::{errors::HidppError, hidpp::Device};

pub const UNIFIED_BATTERY: u16 = 0x1004;
pub const CHANGE_HOST: u16 = 0x1814;
pub const HOSTS_INFO: u16 = 0x1815;
pub const HAPTIC: u16 = 0x19B0;
pub const FORCE_SENSING: u16 = 0x19C0;
pub const REPROG_CONTROLS: u16 = 0x1B04;
pub const SMART_SHIFT: u16 = 0x2110;
pub const SMART_SHIFT_ENHANCED: u16 = 0x2111;
pub const HIRES_WHEEL: u16 = 0x2121;
pub const THUMB_WHEEL: u16 = 0x2150;
pub const ADJUSTABLE_DPI: u16 = 0x2201;

/// Features with this flag are for Logitech's own use.
const INTERNAL: u8 = 0x20;
const FREE_SPIN: u8 = 1;
const RATCHET: u8 = 2;
/// The highest SmartShift threshold; the mouse stores it as 255, "always ratcheted".
const MAX_THRESHOLD: u8 = 50;

const WAVEFORMS: [(u8, &str); 16] = [
    (0x00, "SHARP STATE CHANGE"),
    (0x01, "DAMP STATE CHANGE"),
    (0x02, "SHARP COLLISION"),
    (0x03, "DAMP COLLISION"),
    (0x04, "SUBTLE COLLISION"),
    (0x05, "HAPPY ALERT"),
    (0x06, "ANGRY ALERT"),
    (0x07, "COMPLETED"),
    (0x08, "SQUARE"),
    (0x09, "WAVE"),
    (0x0A, "FIREWORK"),
    (0x0B, "MAD"),
    (0x0C, "KNOCK"),
    (0x0D, "JINGLE"),
    (0x0E, "RINGING"),
    (0x1B, "WHISPER COLLISION"),
];

/// Everything the application can change. Wheel and button diversion is absent on purpose: it needs
/// the listener, which owns and restores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    Dpi,
    SmartShift,
    ScrollRatchet,
    ScrollRatchetTorque,
    HiresInvert,
    HiresResolution,
    ThumbInvert,
    ReprogrammableKeys,
    HapticLevel,
    HapticPlay,
    ForceSensing,
}

impl Setting {
    pub const ALL: [Self; 11] = [
        Self::Dpi,
        Self::SmartShift,
        Self::ScrollRatchet,
        Self::ScrollRatchetTorque,
        Self::HiresInvert,
        Self::HiresResolution,
        Self::ThumbInvert,
        Self::ReprogrammableKeys,
        Self::HapticLevel,
        Self::HapticPlay,
        Self::ForceSensing,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setting| setting.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dpi => "dpi",
            Self::SmartShift => "smart-shift",
            Self::ScrollRatchet => "scroll-ratchet",
            Self::ScrollRatchetTorque => "scroll-ratchet-torque",
            Self::HiresInvert => "hires-smooth-invert",
            Self::HiresResolution => "hires-smooth-resolution",
            Self::ThumbInvert => "thumb-scroll-invert",
            Self::ReprogrammableKeys => "reprogrammable-keys",
            Self::HapticLevel => "haptic-level",
            Self::HapticPlay => "haptic-play",
            Self::ForceSensing => "force-sensing",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Dpi => "Sensitivity (DPI)",
            Self::SmartShift => "Scroll Wheel Ratchet Speed",
            Self::ScrollRatchet => "Scroll Wheel Ratcheted",
            Self::ScrollRatchetTorque => "Scroll Wheel Ratchet Torque",
            Self::HiresInvert => "Scroll Wheel Direction",
            Self::HiresResolution => "Scroll Wheel Resolution",
            Self::ThumbInvert => "Thumb Wheel Direction",
            Self::ReprogrammableKeys => "Key/Button Actions",
            Self::HapticLevel => "Haptic Feedback Level",
            Self::HapticPlay => "Play Haptic Waveform",
            Self::ForceSensing => "Force Sensing Button",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Dpi => {
                "Mouse movement sensitivity\nMay need Onboard Profiles set to Disable to be effective."
            }
            Self::SmartShift => {
                "Use the mouse wheel speed to switch between ratcheted and freespinning.\n\
                 The mouse wheel is always ratcheted at 50."
            }
            Self::ScrollRatchet => {
                "Switch the mouse wheel between speed-controlled ratcheting and always freespin."
            }
            Self::ScrollRatchetTorque => "Change the torque needed to overcome the ratchet.",
            Self::HiresInvert => "Invert direction for vertical scroll with wheel.",
            Self::HiresResolution => {
                "High-sensitivity mode for vertical scroll with the wheel.\n\
                 Set to ignore if scrolling is abnormally fast or slow"
            }
            Self::ThumbInvert => "Invert thumb wheel scroll direction.",
            Self::ReprogrammableKeys => {
                "Change the action for the key or button.  Overridden by diversion.\n\
                 Changing important actions (such as for the left mouse button) can result in an unusable system."
            }
            Self::HapticLevel => "Change power of haptic feedback.  (Zero to turn off.)",
            Self::HapticPlay => "Tell device to play a haptic waveform.",
            Self::ForceSensing => "Change the force required to activate button.",
        }
    }
}

/// A value read from the mouse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Toggle(bool),
    Number(u16),
    /// Control ID to the control ID whose function it has.
    Map(IndexMap<u16, u16>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub value: u16,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KeyChoices {
    pub value: u16,
    pub label: String,
    pub choices: Vec<Choice>,
}

/// What a setting accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Domain {
    Toggle,
    Choice {
        choices: Vec<Choice>,
    },
    Range {
        minimum: u16,
        maximum: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        default: Option<u16>,
    },
    MapChoice {
        keys: Vec<KeyChoices>,
    },
}

/// One setting as the window receives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Descriptor {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Absent for `haptic-play`, which is a command.
    pub value: Option<Value>,
    #[serde(flatten)]
    pub domain: Domain,
}

/// A new value that `Capability::check` accepted for this mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change(New);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum New {
    Toggle(bool),
    Number(u16),
    Mapping { key: u16, value: u16 },
}

/// A setting this particular mouse supports, with the limits it reported.
#[derive(Clone, Debug)]
pub struct Capability {
    pub setting: Setting,
    pub domain: Domain,
    feature: u16,
}

impl Capability {
    /// Ask the mouse whether and how it supports a setting. Never changes anything.
    pub fn discover(dev: &mut Device, setting: Setting) -> Result<Option<Self>> {
        let features: &[u16] = match setting {
            Setting::Dpi => &[ADJUSTABLE_DPI],
            Setting::SmartShift | Setting::ScrollRatchet => &[SMART_SHIFT, SMART_SHIFT_ENHANCED],
            Setting::ScrollRatchetTorque => &[SMART_SHIFT_ENHANCED],
            Setting::HiresInvert | Setting::HiresResolution => &[HIRES_WHEEL],
            Setting::ThumbInvert => &[THUMB_WHEEL],
            Setting::ReprogrammableKeys => &[REPROG_CONTROLS],
            Setting::HapticLevel | Setting::HapticPlay => &[HAPTIC],
            Setting::ForceSensing => &[FORCE_SENSING],
        };
        for &feature in features {
            match dev.feature(feature) {
                Ok(found) if found.flags & INTERNAL == 0 => {
                    let domain = domain(dev, setting)?;
                    return Ok(domain.map(|domain| Self {
                        setting,
                        domain,
                        feature,
                    }));
                }
                Ok(_) | Err(HidppError::Unsupported { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    pub fn describe(&self, dev: &mut Device) -> Result<Descriptor> {
        let name = self.setting.name();
        let value = match self.read(dev) {
            Err(error) if is_no_reply(&error) => bail!("{name}: no live value received"),
            value => value?,
        };
        Ok(Descriptor {
            name,
            label: self.setting.label(),
            description: self.setting.description(),
            value,
            domain: self.domain.clone(),
        })
    }

    /// The live value; `None` only for `haptic-play`.
    pub fn read(&self, dev: &mut Device) -> Result<Option<Value>> {
        let value = match self.setting {
            Setting::Dpi => {
                let [_, current @ .., default_high, default_low] =
                    dev.call::<5>(self.feature, 0x20, &[0])?;
                match u16::from_be_bytes(current) {
                    // No resolution was ever set.
                    0 => u16::from_be_bytes([default_high, default_low]),
                    current => current,
                }
            }
            Setting::SmartShift => {
                let [mode, threshold] = self.wheel(dev)?;
                // In free spin the stored threshold has no effect.
                u16::from(if mode == FREE_SPIN {
                    1
                } else {
                    threshold.min(MAX_THRESHOLD)
                })
            }
            Setting::ScrollRatchet => {
                let [mode] = self.wheel(dev)?;
                mode.into()
            }
            Setting::ScrollRatchetTorque => {
                let [_, _, torque] = self.wheel(dev)?;
                torque.into()
            }
            Setting::HiresInvert | Setting::HiresResolution | Setting::ThumbInvert => {
                let (byte, mask) = self.toggle_bit();
                let status: [u8; 2] = dev.call(self.feature, 0x10, &[])?;
                return Ok(Some(Value::Toggle(status[byte] & mask != 0)));
            }
            Setting::ReprogrammableKeys => {
                let Domain::MapChoice { keys } = &self.domain else {
                    return Ok(None);
                };
                let mut map = IndexMap::new();
                for key in keys {
                    let mapping = reporting(dev, key.value)?.mapping;
                    if !key.choices.iter().any(|choice| choice.value == mapping) {
                        bail!(
                            "Control {} is mapped to the unknown control {mapping}",
                            key.value
                        );
                    }
                    map.insert(key.value, mapping);
                }
                return Ok(Some(Value::Map(map)));
            }
            Setting::HapticLevel => {
                let [enabled, level] = dev.call(self.feature, 0x10, &[])?;
                u16::from(if enabled & 1 == 0 { 0 } else { level })
            }
            Setting::HapticPlay => return Ok(None),
            Setting::ForceSensing => {
                let current = u16::from_be_bytes(dev.call(self.feature, 0x20, &[0])?);
                return Ok(Some(Value::Number(current)));
            }
        };
        ensure!(
            self.accepts(value),
            "The mouse reported the unexpected value {value}"
        );
        Ok(Some(Value::Number(value)))
    }

    /// Accept a JSON value (and the control ID, for button assignments) only if this mouse supports it.
    pub fn check(&self, value: &Json, key: Option<&Json>) -> Result<Change> {
        let number = || {
            value
                .as_i64()
                .ok_or_else(|| anyhow!("Setting value must be a JSON integer"))
        };
        let contains = |choices: &[Choice], number| {
            choices
                .iter()
                .map(|choice| choice.value)
                .find(|value| i64::from(*value) == number)
        };
        let change = match &self.domain {
            Domain::Toggle => New::Toggle(
                value
                    .as_bool()
                    .ok_or_else(|| anyhow!("Toggle value must be a JSON boolean"))?,
            ),
            Domain::Range {
                minimum, maximum, ..
            } => New::Number(
                u16::try_from(number()?)
                    .ok()
                    .filter(|value| (minimum..=maximum).contains(&value))
                    .ok_or_else(|| anyhow!("Value must be between {minimum} and {maximum}"))?,
            ),
            Domain::Choice { choices } => New::Number(
                contains(choices, number()?)
                    .ok_or_else(|| anyhow!("Value is not one of the device's supported choices"))?,
            ),
            Domain::MapChoice { keys } => {
                let value = number()?;
                let key = key
                    .and_then(Json::as_i64)
                    .ok_or_else(|| anyhow!("Mapping key must be a JSON integer"))?;
                let key = keys
                    .iter()
                    .find(|item| i64::from(item.value) == key)
                    .ok_or_else(|| anyhow!("Mapping key is not supported by this device"))?;
                let value = contains(&key.choices, value)
                    .ok_or_else(|| anyhow!("Value is not supported for this mapping key"))?;
                return Ok(Change(New::Mapping {
                    key: key.value,
                    value,
                }));
            }
        };
        ensure!(key.is_none(), "This setting does not accept a mapping key");
        Ok(Change(change))
    }

    /// Send a change. Call `Device::require_identity` right before and `confirm` right after.
    pub fn write(&self, dev: &mut Device, change: Change) -> Result<()> {
        let sent = self.send(dev, change);
        match (self.setting, sent) {
            // The mouse may have applied it although the acknowledgement was lost; `confirm` decides.
            (Setting::ReprogrammableKeys | Setting::ForceSensing, Err(HidppError::NoReply)) => {
                Ok(())
            }
            (_, Err(HidppError::NoReply)) => bail!("Device did not acknowledge the setting write"),
            (_, sent) => Ok(sent?),
        }
    }

    fn send(&self, dev: &mut Device, change: Change) -> Result<(), HidppError> {
        let write = if self.feature == SMART_SHIFT {
            0x10
        } else {
            0x20
        };
        let [] = match change.0 {
            New::Mapping { key, value } => {
                let [key_high, key_low] = key.to_be_bytes();
                let [high, low] = value.to_be_bytes();
                // No valid bits: diversion and its owner stay untouched.
                dev.call(self.feature, 0x30, &[key_high, key_low, 0, high, low])?
            }
            New::Toggle(on) => {
                let (byte, mask) = self.toggle_bit();
                let current: [u8; 2] = dev.call(self.feature, 0x10, &[])?;
                let mut new = current;
                new[byte] = current[byte] & !mask | if on { mask } else { 0 };
                if new == current {
                    return Ok(());
                }
                // The wheel mode is a single byte; the thumb wheel takes both.
                let length = if self.feature == THUMB_WHEEL { 2 } else { 1 };
                dev.call(self.feature, write, &new[..length])?
            }
            New::Number(value) => {
                if matches!(
                    self.setting,
                    Setting::SmartShift | Setting::ScrollRatchetTorque | Setting::HapticLevel
                ) && matches!(self.read(dev), Ok(Some(Value::Number(current))) if current == value)
                {
                    return Ok(());
                }
                let [high, low] = value.to_be_bytes();
                match self.setting {
                    Setting::Dpi => dev.call(self.feature, 0x30, &[0, high, low])?,
                    Setting::ForceSensing => dev.call(self.feature, 0x30, &[0, high, low])?,
                    Setting::HapticPlay => dev.call(self.feature, 0x40, &[low])?,
                    // "Off" keeps a sensible level for the next time it is turned on.
                    Setting::HapticLevel if low == 0 => dev.call(self.feature, write, &[0, 50])?,
                    Setting::HapticLevel => dev.call(self.feature, write, &[1, low])?,
                    // Zero in any other field means "do not change".
                    Setting::SmartShift => {
                        let threshold = if low >= MAX_THRESHOLD { 255 } else { low };
                        dev.call(self.feature, write, &[0, threshold])?
                    }
                    Setting::ScrollRatchetTorque => {
                        // The MX Master 4 applies a new torque only when the wheel mode is written with it.
                        let [mode] = self.wheel(dev)?;
                        dev.call(self.feature, write, &[mode, 0, low])?
                    }
                    _ => dev.call(self.feature, write, &[low])?,
                }
            }
        };
        Ok(())
    }

    /// Read the setting back and return the value if the mouse really has it now.
    pub fn confirm(&self, dev: &mut Device, change: Change) -> Result<Value> {
        let wanted = match change.0 {
            New::Toggle(value) => Value::Toggle(value),
            New::Number(value) | New::Mapping { value, .. } => Value::Number(value),
        };
        if self.setting == Setting::HapticPlay {
            // A waveform leaves nothing to read back.
            return Ok(wanted);
        }
        let actual = match (change.0, self.read(dev)) {
            (New::Mapping { key, .. }, Ok(Some(Value::Map(map)))) => {
                map.get(&key).map(|value| Value::Number(*value))
            }
            (_, Err(error)) if is_no_reply(&error) => None,
            (_, actual) => actual?,
        };
        if actual.as_ref() == Some(&wanted) {
            return Ok(wanted);
        }
        let received = match actual {
            Some(Value::Toggle(true)) => "True".to_owned(),
            Some(Value::Toggle(false)) => "False".to_owned(),
            Some(Value::Number(number)) => number.to_string(),
            _ => "None".to_owned(),
        };
        bail!("Device readback did not confirm the change (received {received})")
    }

    /// `[mode, SmartShift threshold, torque]`, as far as the caller needs it.
    fn wheel<const N: usize>(&self, dev: &mut Device) -> Result<[u8; N], HidppError> {
        dev.call(
            self.feature,
            if self.feature == SMART_SHIFT {
                0x00
            } else {
                0x10
            },
            &[],
        )
    }

    fn toggle_bit(&self) -> (usize, u8) {
        match self.setting {
            Setting::ThumbInvert => (1, 0x01),
            Setting::HiresResolution => (0, 0x02),
            _ => (0, 0x04),
        }
    }

    fn accepts(&self, value: u16) -> bool {
        match &self.domain {
            Domain::Range {
                minimum, maximum, ..
            } => (minimum..=maximum).contains(&&value),
            Domain::Choice { choices } => choices.iter().any(|choice| choice.value == value),
            Domain::Toggle | Domain::MapChoice { .. } => false,
        }
    }
}

fn is_no_reply(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref(), Some(HidppError::NoReply))
}

fn domain(dev: &mut Device, setting: Setting) -> Result<Option<Domain>> {
    let range = |minimum, maximum| Domain::Range {
        minimum,
        maximum,
        default: None,
    };
    let named = |choices: &[(u16, &str)]| Domain::Choice {
        choices: choices
            .iter()
            .map(|(value, label)| Choice {
                value: *value,
                label: (*label).to_owned(),
            })
            .collect(),
    };
    Ok(Some(match setting {
        Setting::HiresInvert | Setting::HiresResolution | Setting::ThumbInvert => Domain::Toggle,
        Setting::SmartShift => range(1, MAX_THRESHOLD.into()),
        Setting::ScrollRatchet => named(&[
            (FREE_SPIN.into(), "Freespinning"),
            (RATCHET.into(), "Ratcheted"),
        ]),
        Setting::ScrollRatchetTorque => {
            let [capabilities] = dev.call(SMART_SHIFT_ENHANCED, 0x00, &[])?;
            if capabilities & 1 == 0 {
                return Ok(None);
            }
            range(1, 100)
        }
        Setting::Dpi => {
            let mut list = Vec::new();
            for page in 0..=u8::MAX {
                let [_, part @ ..]: [u8; 16] = dev.call(ADJUSTABLE_DPI, 0x10, &[0, 0, page])?;
                list.extend(part);
                // A page holds 15 bytes, so only a whole zero item ends the list, not any two zero bytes.
                if list.as_chunks().0.contains(&[0, 0]) {
                    break;
                }
            }
            let choices = dpi_list(&list)?;
            Domain::Choice {
                choices: choices
                    .into_iter()
                    .map(|value| Choice {
                        value,
                        label: value.to_string(),
                    })
                    .collect(),
            }
        }
        Setting::HapticLevel => {
            let [_, _, steps] = dev.call(HAPTIC, 0x10, &[])?;
            if steps & 1 != 0 {
                named(&[
                    (0, "Off"),
                    (25, "Low"),
                    (50, "Medium"),
                    (75, "High"),
                    (100, "Maximum"),
                ])
            } else {
                range(0, 100)
            }
        }
        Setting::HapticPlay => {
            let [_, _, _, _, supported @ ..] = dev.call::<8>(HAPTIC, 0x00, &[])?;
            let supported = u32::from_be_bytes(supported);
            let waveforms: Vec<_> = WAVEFORMS
                .iter()
                .filter(|(waveform, _)| supported >> waveform & 1 != 0)
                .map(|(waveform, label)| (u16::from(*waveform), *label))
                .collect();
            if waveforms.is_empty() {
                return Ok(None);
            }
            named(&waveforms)
        }
        Setting::ForceSensing => {
            let [buttons] = dev.call(FORCE_SENSING, 0x00, &[])?;
            if buttons != 1 {
                return Ok(None);
            }
            let [_, flags, limits @ ..] = dev.call::<8>(FORCE_SENSING, 0x10, &[0])?;
            if flags & 1 == 0 {
                return Ok(None);
            }
            let [default, maximum, minimum] =
                [0, 2, 4].map(|at| u16::from_be_bytes([limits[at], limits[at + 1]]));
            let default = Some(default).filter(|default| (minimum..=maximum).contains(default));
            Domain::Range {
                minimum,
                maximum,
                default,
            }
        }
        Setting::ReprogrammableKeys => {
            let controls = controls(dev)?;
            let keys: Vec<_> = controls
                .iter()
                .filter_map(|control| key_choices(control, &controls))
                .collect();
            if keys.is_empty() {
                return Ok(None);
            }
            Domain::MapChoice { keys }
        }
    }))
}

/// Expand the resolutions a sensor reports: single values, or `from, 0xE000 | step, to`.
fn dpi_list(bytes: &[u8]) -> Result<Vec<u16>> {
    let mut list: Vec<u16> = Vec::new();
    let mut items = bytes
        .as_chunks()
        .0
        .iter()
        .map(|item| u16::from_be_bytes(*item));
    while let Some(item @ 1..) = items.next() {
        if item >> 13 == 0b111 {
            let step = item & 0x1FFF;
            let (Some(&from), Some(to)) = (list.last(), items.next()) else {
                bail!("Invalid DPI list")
            };
            ensure!(step > 0 && to > from, "Invalid DPI list");
            list.extend((from..=to).step_by(step.into()).skip(1));
        } else {
            list.push(item);
        }
    }
    list.sort_unstable();
    list.dedup();
    ensure!(!list.is_empty(), "The mouse reported no DPI values");
    Ok(list)
}

/// A physical or virtual button from the mouse's control table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub cid: u16,
    task: u16,
    flags: u16,
    group: u8,
    /// Bit `n` allows a mapping to the controls of group `n + 1`.
    targets: u8,
}

impl Control {
    pub fn is_divertable(&self) -> bool {
        self.flags & 0x20 != 0
    }

    pub fn is_virtual(&self) -> bool {
        self.flags & 0x80 != 0
    }

    pub fn has_raw_xy(&self) -> bool {
        self.flags & 0x100 != 0
    }
}

/// Every control of the mouse; read once and then kept, because the table is fixed.
pub fn controls(dev: &mut Device) -> Result<Rc<[Control]>, HidppError> {
    if let Some(controls) = &dev.controls {
        return Ok(controls.clone());
    }
    let [count] = dev.call(REPROG_CONTROLS, 0x00, &[])?;
    let controls = (0..count)
        .map(|index| {
            let [
                cid_high,
                cid_low,
                task_high,
                task_low,
                flags,
                _position,
                group,
                targets,
                more_flags,
            ] = dev.call(REPROG_CONTROLS, 0x10, &[index])?;
            Ok(Control {
                cid: u16::from_be_bytes([cid_high, cid_low]),
                task: u16::from_be_bytes([task_high, task_low]),
                flags: u16::from_be_bytes([more_flags, flags]),
                group,
                targets,
            })
        })
        .collect::<Result<Rc<[_]>, HidppError>>()?;
    dev.controls = Some(controls.clone());
    Ok(controls)
}

fn key_choices(control: &Control, all: &[Control]) -> Option<KeyChoices> {
    let choice = |target: &Control| Choice {
        value: target.cid,
        label: task_name(target.task),
    };
    // A mapping gives a button the native function of another one; its own always comes first.
    let others = (1..=8)
        .filter(|group| control.targets >> (group - 1) & 1 != 0)
        .flat_map(|group| all.iter().filter(move |target| target.group == group))
        .filter(|target| target.cid != control.cid);
    let choices: Vec<_> = iter::once(control).chain(others).map(choice).collect();
    (choices.len() > 1).then(|| KeyChoices {
        value: control.cid,
        label: control_name(control.cid),
        choices,
    })
}

fn control_name(cid: u16) -> String {
    let name = match cid {
        0x50 => "Left Button",
        0x51 => "Right Button",
        0x52 => "Middle Button",
        0x53 => "Back Button",
        0x56 => "Forward Button",
        0xC3 => "Mouse Gesture Button",
        0xC4 => "Smart Shift",
        0xD0 => "MultiPlatform Gesture Button",
        0xD7 => "Virtual Gesture Button",
        0x1A0 => "Haptic",
        _ => return format!("unknown:{cid:04X}"),
    };
    name.to_owned()
}

fn task_name(task: u16) -> String {
    let name = match task {
        0x38 => "Left Click",
        0x39 => "Right Click",
        0x3A => "Mouse Middle Button",
        0x3B => "Back",
        0x3C => "Mouse Back Button",
        0x3D => "Browser Forward",
        0x3E => "Mouse Forward Button",
        0x3F => "Mouse Scroll Left Button",
        0x40 => "Mouse Scroll Right Button",
        0x48 => "Generic Mouse Button",
        0x9C => "Gesture Button",
        0x9D => "Smart Shift",
        0xA9 => "Gesture Button Navigation",
        0xAD => "Multi Platform Gesture Button",
        0xB4 => "Virtual Gesture Button",
        _ => return format!("unknown:{task:04X}"),
    };
    name.to_owned()
}

/// Send presses of a control to us as notifications instead of clicks. Lost when the mouse sleeps.
pub const DIVERTED: u16 = 0x01;
/// Send movement to us while the control is held. Lost when the mouse sleeps.
pub const RAW_XY: u16 = 0x10;

/// How a control reports at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reporting {
    pub flags: u16,
    /// The control whose function it has; itself when nothing was assigned.
    pub mapping: u16,
}

pub fn reporting(dev: &mut Device, cid: u16) -> Result<Reporting> {
    let [cid_high, cid_low, flags, high, low, more_flags] = dev
        .call(REPROG_CONTROLS, 0x20, &cid.to_be_bytes())
        .or_else(|error| match error {
            HidppError::NoReply | HidppError::Incomplete => {
                bail!("No live reporting reply for control {cid}")
            }
            error => Err(error.into()),
        })?;
    let returned = u16::from_be_bytes([cid_high, cid_low]);
    ensure!(
        returned == cid,
        "Reporting reply identifies another control: {returned}"
    );
    let mapping = match u16::from_be_bytes([high, low]) {
        0 => cid,
        mapping => mapping,
    };
    Ok(Reporting {
        flags: u16::from_be_bytes([more_flags, flags]),
        mapping,
    })
}

/// Turn `DIVERTED` or `RAW_XY` on or off, leaving every other flag and the mapping alone.
///
/// A lost acknowledgement is not an error: the mouse may have applied it, so read `reporting` afterwards.
pub fn set_reporting(dev: &mut Device, control: &Control, bit: u16, on: bool) -> Result<()> {
    let supported = match bit {
        DIVERTED => control.is_divertable(),
        RAW_XY => control.has_raw_xy(),
        _ => false,
    };
    ensure!(
        supported || !on,
        "Control {} does not support this kind of reporting",
        control.cid
    );
    let [cid_high, cid_low] = control.cid.to_be_bytes();
    // The next higher bit marks a flag as valid in this request.
    let flags = (bit << 1 | if on { bit } else { 0 }) as u8;
    match dev.call::<0>(REPROG_CONTROLS, 0x30, &[cid_high, cid_low, flags, 0, 0]) {
        Ok([]) | Err(HidppError::NoReply) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Whether haptic feedback is turned on; no waveform plays otherwise.
pub fn haptics_enabled(dev: &mut Device) -> Result<bool, HidppError> {
    let [enabled, _level] = dev.call(HAPTIC, 0x10, &[])?;
    Ok(enabled & 1 != 0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Battery {
    /// For people: "Battery: 82% (discharging)".
    pub text: String,
    /// Only an exact charge; an approximate level is not a percentage.
    pub percent: Option<u8>,
}

/// The battery, or `None` if the mouse has no battery feature.
pub fn battery(dev: &mut Device) -> Result<Option<Battery>, HidppError> {
    match dev.call(UNIFIED_BATTERY, 0x10, &[]) {
        Ok([charge, level, status]) => Ok(Some(decode_battery(charge, level, status))),
        Err(HidppError::Unsupported { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn decode_battery(charge: u8, level: u8, status: u8) -> Battery {
    let status = match status {
        0 => "discharging",
        1 => "recharging",
        2 => "almost full",
        3 => "full",
        4 => "slow recharge",
        5 => "invalid battery",
        6 => "thermal error",
        _ => "Unknown",
    };
    let level = match level {
        _ if charge > 0 => format!("{charge}%"),
        8 => "full".to_owned(),
        4 => "good".to_owned(),
        2 => "low".to_owned(),
        1 => "critical".to_owned(),
        _ => "empty".to_owned(),
    };
    Battery {
        text: format!("Battery: {level} ({status})"),
        percent: Some(charge).filter(|c| (1..=100).contains(c)),
    }
}

/// The computers this mouse can switch between.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct EasySwitch {
    pub supported: bool,
    pub count: u8,
    pub current: Option<u8>,
    pub hosts: Vec<Host>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Host {
    pub index: u8,
    pub name: String,
    /// `None` when the mouse did not say.
    pub paired: Option<bool>,
}

/// Read the channels. Unlike Solaar this never writes this computer's name to the mouse.
pub fn easy_switch(dev: &mut Device) -> Result<EasySwitch> {
    let [count, current] = match dev.call(CHANGE_HOST, 0x00, &[]) {
        Err(HidppError::Unsupported { .. }) => return Ok(EasySwitch::default()),
        Err(HidppError::NoReply | HidppError::Incomplete) => {
            bail!("Easy-Switch channel information is unavailable")
        }
        reply => reply?,
    };
    ensure!(
        (1..=3).contains(&count) && current < count,
        "Easy-Switch channel information is invalid"
    );
    let mut hosts: Vec<_> = (0..count)
        .map(|index| Host {
            index,
            name: format!("Computer {}", index + 1),
            paired: None,
        })
        .collect();
    match dev.call(HOSTS_INFO, 0x00, &[]) {
        Ok([capabilities, _, known, active]) => {
            ensure!(
                known == count && active == current,
                "Easy-Switch host information changed; refresh before switching"
            );
            for host in &mut hosts {
                // Names are optional; a failed read must not hide the mouse.
                if let Err(error @ HidppError::Disconnected(_)) =
                    read_host(dev, host, capabilities & 1 != 0)
                {
                    return Err(error.into());
                }
            }
        }
        Err(HidppError::Unsupported { .. } | HidppError::NoReply | HidppError::Incomplete) => {}
        Err(error) => return Err(error.into()),
    }
    Ok(EasySwitch {
        supported: true,
        count,
        current: Some(current),
        hosts,
    })
}

fn read_host(dev: &mut Device, host: &mut Host, has_names: bool) -> Result<(), HidppError> {
    let [index, status, _, _, length, maximum] = dev.call(HOSTS_INFO, 0x10, &[host.index])?;
    if index != host.index || status > 1 || length > maximum || length > 96 {
        return Ok(());
    }
    host.paired = Some(status == 1);
    if !has_names {
        return Ok(());
    }
    let mut name = Vec::new();
    for offset in (0..length).step_by(14) {
        let [index, at, part @ ..]: [u8; 16] = dev.call(HOSTS_INFO, 0x30, &[host.index, offset])?;
        if (index, at) != (host.index, offset) {
            return Ok(());
        }
        name.extend(&part[..usize::from(length - offset).min(14)]);
    }
    if let Ok(name) = String::from_utf8(name)
        && !name.trim().is_empty()
        && name.chars().all(is_printable)
    {
        host.name = name;
    }
    Ok(())
}

/// Names come from other computers: no control characters and nothing invisible that reorders text.
fn is_printable(c: char) -> bool {
    c == ' '
        || !(c.is_control()
            || c.is_whitespace()
            || matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}')
            || matches!(c, '\u{2060}'..='\u{206F}' | '\u{E000}'..='\u{F8FF}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'))
}

/// Move the mouse to another computer. It disconnects without an answer.
pub fn switch_host(dev: &mut Device, index: u8) -> Result<(), HidppError> {
    dev.call_without_reply(CHANGE_HOST, 0x10, &[index])
}

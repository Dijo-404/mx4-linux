// Layouts, labels and descriptions follow Solaar 1.1.20 (GPL-2.0-or-later), logitech_receiver.
// Copyright (C) 2012-2013 Daniel Pavel, 2014-2024 Solaar Contributors.

use std::{iter, rc::Rc};

use anyhow::{Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value as Json;

use crate::{errors::HidppError, hidpp::Device};

const UNIFIED_BATTERY: u16 = 0x1004;
const CHANGE_HOST: u16 = 0x1814;
const HOSTS_INFO: u16 = 0x1815;
pub const HAPTIC: u16 = 0x19B0;
const FORCE_SENSING: u16 = 0x19C0;
pub const REPROG_CONTROLS: u16 = 0x1B04;
const SMART_SHIFT: u16 = 0x2110;
pub const SMART_SHIFT_ENHANCED: u16 = 0x2111;
pub const HIRES_WHEEL: u16 = 0x2121;
pub const THUMB_WHEEL: u16 = 0x2150;
pub const ADJUSTABLE_DPI: u16 = 0x2201;

const INTERNAL: u8 = 0x20;
const FREE_SPIN: u8 = 1;
const RATCHET: u8 = 2;
const MAX_THRESHOLD: u8 = 50;
const ALWAYS_RATCHETED: u8 = 255;
const LEVEL_WHILE_OFF: u8 = 50;
const UNCHANGED: u8 = 0;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Toggle(bool),
    Number(u16),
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Descriptor {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub value: Option<Value>,
    #[serde(flatten)]
    pub domain: Domain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change(New);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum New {
    Toggle(bool),
    Number(u16),
    Mapping { key: u16, value: u16 },
}

#[derive(Clone, Debug)]
pub struct Capability {
    pub(crate) setting: Setting,
    domain: Domain,
    feature: u16,
}

impl Capability {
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

    pub fn read(&self, dev: &mut Device) -> Result<Option<Value>> {
        let value = match self.setting {
            Setting::Dpi => {
                let [_, current @ .., default_high, default_low] =
                    dev.call::<5>(self.feature, 0x20, &[0])?;
                match u16::from_be_bytes(current) {
                    0 => u16::from_be_bytes([default_high, default_low]),
                    current => current,
                }
            }
            Setting::SmartShift => {
                let [mode, threshold] = self.wheel(dev)?;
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

    pub fn write(&self, dev: &mut Device, change: Change) -> Result<()> {
        let sent = self.send(dev, change);
        match (self.setting, sent) {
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
                dev.call(
                    self.feature,
                    0x30,
                    &[key_high, key_low, UNCHANGED, high, low],
                )?
            }
            New::Toggle(on) => {
                let (byte, mask) = self.toggle_bit();
                let current: [u8; 2] = dev.call(self.feature, 0x10, &[])?;
                let mut new = current;
                new[byte] = current[byte] & !mask | if on { mask } else { 0 };
                if new == current {
                    return Ok(());
                }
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
                    Setting::Dpi | Setting::ForceSensing => {
                        dev.call(self.feature, 0x30, &[0, high, low])?
                    }
                    Setting::HapticPlay => dev.call(self.feature, 0x40, &[low])?,
                    Setting::HapticLevel if low == 0 => {
                        dev.call(self.feature, write, &[0, LEVEL_WHILE_OFF])?
                    }
                    Setting::HapticLevel => dev.call(self.feature, write, &[1, low])?,
                    Setting::SmartShift => {
                        let threshold = if low >= MAX_THRESHOLD {
                            ALWAYS_RATCHETED
                        } else {
                            low
                        };
                        dev.call(self.feature, write, &[UNCHANGED, threshold])?
                    }
                    Setting::ScrollRatchetTorque => {
                        // The MX Master 4 applies a new torque only when the wheel mode is written with it.
                        let [mode] = self.wheel(dev)?;
                        dev.call(self.feature, write, &[mode, UNCHANGED, low])?
                    }
                    _ => dev.call(self.feature, write, &[low])?,
                }
            }
        };
        Ok(())
    }

    pub fn confirm(&self, dev: &mut Device, change: Change) -> Result<Value> {
        let wanted = match change.0 {
            New::Toggle(value) => Value::Toggle(value),
            New::Number(value) | New::Mapping { value, .. } => Value::Number(value),
        };
        if self.setting == Setting::HapticPlay {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub cid: u16,
    task: u16,
    flags: u16,
    group: u8,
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

pub const DIVERTED: u16 = 0x01;
pub const RAW_XY: u16 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reporting {
    pub flags: u16,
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
    let valid = bit << 1;
    let flags = (valid | if on { bit } else { 0 }) as u8;
    match dev.call::<0>(REPROG_CONTROLS, 0x30, &[cid_high, cid_low, flags, 0, 0]) {
        Ok([]) | Err(HidppError::NoReply) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn haptics_enabled(dev: &mut Device) -> Result<bool, HidppError> {
    let [enabled, _level] = dev.call(HAPTIC, 0x10, &[])?;
    Ok(enabled & 1 != 0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Battery {
    pub text: String,
    pub percent: Option<u8>,
}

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
    pub paired: Option<bool>,
}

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
        && mx4_core::config::plain_string(&name, 96)
    {
        host.name = name;
    }
    Ok(())
}

pub fn switch_host(dev: &mut Device, index: u8) -> Result<(), HidppError> {
    dev.call_without_reply(CHANGE_HOST, 0x10, &[index])
}

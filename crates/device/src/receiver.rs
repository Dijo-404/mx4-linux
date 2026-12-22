// Register layouts follow Solaar 1.1.20 (GPL-2.0-or-later), logitech_receiver/receiver.py.
// Copyright (C) 2012-2013 Daniel Pavel, 2014-2024 Solaar Contributors.

use std::{cell::RefCell, io, path::Path, rc::Rc};

use anyhow::{Result, bail};
use serde::Serialize;

use crate::{
    errors::HidppError,
    hidpp::{Channel, DIRECT, Device},
    hidraw::{Connection, Hardware, MX_MASTER_4_PRODUCTS, Node},
};

const FIRMWARE: u16 = 0x0003;
const DEVICE_NAME: u16 = 0x0005;

// Bolt receivers have six slots; Solaar also found devices one past the documented maximum.
const SLOTS: std::ops::RangeInclusive<u8> = 1..=7;
const CONNECTIONS: u16 = 0x8102;
const PAIRING: u16 = 0x83B5;
const MOUSE: u8 = 2;
const UNPROGRAMMED_UNITS: [[u8; 4]; 2] = [[0; 4], [0xFF; 4]];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub path: String,
    pub message: String,
    pub permission_denied: bool,
}

impl Diagnostic {
    pub(crate) fn new(path: &Path, message: impl ToString) -> Self {
        Self {
            path: path.display().to_string(),
            message: message.to_string(),
            permission_denied: false,
        }
    }

    fn open(path: &Path, error: &io::Error) -> Self {
        let denied = error.kind() == io::ErrorKind::PermissionDenied;
        let message = match error.raw_os_error() {
            Some(code) if denied => {
                format!(
                    "[Errno {code}] Read/write access to HID device is required: '{}'",
                    path.display()
                )
            }
            _ => format!("Unable to open HID device: {error}"),
        };
        Self {
            permission_denied: denied,
            ..Self::new(path, message)
        }
    }
}

pub(crate) fn details(diagnostics: &[Diagnostic]) -> String {
    if diagnostics.is_empty() {
        return String::new();
    }
    let messages: Vec<_> = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.as_str())
        .collect();
    format!(": {}", messages.join("; "))
}

pub fn devices(
    hardware: &Hardware,
    target: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Device> {
    let target = match target.map(serde_json::from_str::<(String, u8)>) {
        Some(Err(_)) => return Vec::new(),
        Some(Ok(target)) => Some(target),
        None => None,
    };
    let mut found = Vec::new();
    for node in hardware.nodes() {
        let number = match &target {
            Some((path, _)) if Path::new(path) != node.path => continue,
            Some((_, number)) => Some(*number),
            None => None,
        };
        let channel = match hardware.channel(&node) {
            Ok(channel) => channel,
            Err(error) => {
                diagnostics.push(Diagnostic::open(&node.path, &error));
                continue;
            }
        };
        let candidates = match node.connection {
            Connection::Bolt => paired(&channel, &node, number, diagnostics),
            Connection::Bluetooth if number.is_none_or(|number| number == DIRECT) => {
                let mut device = Device::new(channel, node.path.clone(), DIRECT);
                device.name = "MX Master 4".to_owned();
                vec![device]
            }
            Connection::Bluetooth => Vec::new(),
        };
        for mut device in candidates {
            match device.identify() {
                Ok(true) => found.push(device),
                Ok(false) if device.name.is_empty() => diagnostics.push(Diagnostic::new(
                    &node.path,
                    format!(
                        "The mouse in slot {} did not report its name; wake it and scan again",
                        device.number
                    ),
                )),
                Ok(false) => {}
                Err(error) => diagnostics.push(Diagnostic::new(&node.path, error)),
            }
        }
    }
    found
}

fn paired(
    channel: &Rc<RefCell<Channel>>,
    node: &Node,
    slot: Option<u8>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Device> {
    let mut receiver = channel.borrow_mut();
    let count = match (slot, receiver.register(CONNECTIONS, &[])) {
        (None, Ok([_, count])) => usize::from(count),
        (_, Err(error @ HidppError::Disconnected(_))) => {
            diagnostics.push(Diagnostic::new(&node.path, error));
            return Vec::new();
        }
        _ => usize::MAX,
    };
    let mut occupied = 0;
    let mut mice = Vec::new();
    for number in SLOTS.filter(|number| slot.is_none_or(|slot| slot == *number)) {
        if occupied >= count {
            break;
        }
        let mut record = || receiver.register::<8>(PAIRING, &[0x50 + number]);
        let Ok([_, kind, low, high, ..]) = record().or_else(|_| record()) else {
            continue;
        };
        occupied += 1;
        if kind & 0x0F != MOUSE {
            continue;
        }
        let mut device = Device::new(channel.clone(), node.path.clone(), number);
        let mut record = || receiver.register::<16>(PAIRING, &[0x60 + number, 1]);
        if let Ok([_, _, length, name @ ..]) = record().or_else(|_| record()) {
            let length = usize::from(length).min(name.len());
            device.name = String::from_utf8_lossy(&name[..length]).into_owned();
        }
        let product = u16::from_le_bytes([low, high]);
        if !is_mx4(&device.name) && MX_MASTER_4_PRODUCTS.contains(&product.into()) {
            device.name = "MX Master 4".to_owned();
        }
        mice.push(device);
    }
    mice
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_mx4(name: &str) -> bool {
    let words = name.to_lowercase();
    let words: Vec<&str> = words
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .filter(|word| !word.is_empty())
        .collect();
    let words = match words.as_slice() {
        ["logitech" | "logi", rest @ ..] => rest,
        words => words,
    };
    matches!(
        words,
        ["mx", "master", "4"] | ["mx", "master", "4", "for", "mac" | "business"]
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Firmware {
    pub kind: &'static str,
    pub name: String,
    pub version: String,
}

impl Device {
    pub fn id(&self) -> String {
        serde_json::json!([self.path.to_string_lossy(), self.number]).to_string()
    }

    fn identify(&mut self) -> Result<bool, HidppError> {
        if self.ping()?
            && let Ok(name) = self.read_name()
        {
            self.name = name;
        }
        Ok(is_mx4(&self.name))
    }

    fn read_name(&mut self) -> Result<String, HidppError> {
        let [length] = self.call(DEVICE_NAME, 0x00, &[])?;
        let mut name = Vec::new();
        while let Some(left @ 1..) = usize::from(length).checked_sub(name.len()) {
            let part: [u8; 16] = self.call(DEVICE_NAME, 0x10, &[name.len() as u8])?;
            name.extend(&part[..left.min(16)]);
        }
        Ok(String::from_utf8_lossy(&name).into_owned())
    }

    pub fn firmware(&mut self) -> Result<Vec<Firmware>, HidppError> {
        let [count] = self.call(FIRMWARE, 0x00, &[])?;
        (0..count)
            .map(|part| {
                let [kind, name @ .., major, minor, build_high, build_low] =
                    self.call::<8>(FIRMWARE, 0x10, &[part])?;
                let hardware = name[0].to_string();
                let mut version = format!("{major:02X}.{minor:02X}");
                if (build_high, build_low) != (0, 0) {
                    version += &format!(".B{build_high:02X}{build_low:02X}");
                }
                let name = String::from_utf8_lossy(&name).into_owned();
                Ok(match kind & 0x0F {
                    0 => Firmware {
                        kind: "firmware",
                        name,
                        version,
                    },
                    1 => Firmware {
                        kind: "bootloader",
                        name,
                        version,
                    },
                    2 => Firmware {
                        kind: "hardware",
                        name: String::new(),
                        version: hardware,
                    },
                    _ => Firmware {
                        kind: "other",
                        name: String::new(),
                        version: String::new(),
                    },
                })
            })
            .collect()
    }

    fn read_unit(&mut self) -> Result<[u8; 4], HidppError> {
        // All 13 bytes are required, so that a truncated reply cannot pass for another unit.
        let [_, a, b, c, d, ..] = self.call::<13>(FIRMWARE, 0x00, &[])?;
        Ok([a, b, c, d])
    }

    pub fn stable_identity(&mut self) -> Option<String> {
        if self.unit.is_none() && self.online() {
            self.unit = self.read_unit().ok();
        }
        self.unit
            .filter(|unit| !UNPROGRAMMED_UNITS.contains(unit))
            .map(|unit| format!("unit:{}", hex(&unit)))
    }

    // Call this immediately before every change: a receiver slot can be taken over by another mouse.
    pub fn require_identity(&mut self, expected: Option<&str>) -> Result<String> {
        let known = self.stable_identity();
        let fresh = self.read_unit().ok();
        match known {
            Some(identity)
                if fresh == self.unit && expected.is_none_or(|expected| expected == identity) =>
            {
                Ok(identity)
            }
            _ => bail!(
                "Mouse identity is unavailable or changed; wake and refresh this mouse before continuing."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mx_master_4_model_names_are_accepted() {
        for name in [
            "MX Master 4",
            "mx master 4",
            "MX_Master-4",
            " Logi MX Master 4 ",
            "MX Master 4 for Mac",
            "Logitech MX Master 4 for Business",
        ] {
            assert!(is_mx4(name), "{name}");
        }
        for name in [
            "",
            "MX Master 3S",
            "MX Master 40",
            "MX4",
            "MX Master 4 Evil",
            "MX Anywhere 4",
            "MX Master 4 for",
        ] {
            assert!(!is_mx4(name), "{name}");
        }
    }

    #[test]
    fn access_problems_are_marked() {
        let path = Path::new("/dev/hidraw3");
        let denied = Diagnostic::open(path, &io::Error::from_raw_os_error(libc::EACCES));
        assert!(denied.permission_denied);
        assert_eq!(
            denied.message,
            "[Errno 13] Read/write access to HID device is required: '/dev/hidraw3'"
        );
        assert!(
            Diagnostic::open(path, &io::Error::from_raw_os_error(libc::EPERM)).permission_denied
        );
        assert!(
            !Diagnostic::open(path, &io::Error::from_raw_os_error(libc::ENOENT)).permission_denied
        );
    }
}

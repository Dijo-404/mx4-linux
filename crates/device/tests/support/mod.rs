//! A simulated MX Master 4 at the level of HID reports, behind a Bolt receiver or on Bluetooth.
//!
//! It behaves like the simulator behind the recordings in `tests/golden`, with the same invented
//! feature indexes and control groups. Time is virtual: a wait for input that never comes returns
//! at once and moves the clock that `Device::now` shows, so timeouts and heartbeats cost nothing.
#![allow(dead_code)] // Each test program uses another part.

use std::{
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use mx4_device::{
    hidpp::Device,
    hidraw::{Connection, Hardware, Transport},
    receiver,
};
use serde_json::{Value as Json, json};

pub const IDENTITY: &str = "unit:5e1f0d3c";
pub const BOLT_ID: &str = r#"["/dev/hidraw7",2]"#;
pub const BLUETOOTH_ID: &str = r#"["/dev/hidraw9",255]"#;
/// Receiver slot of the mouse.
pub const SLOT: u8 = 2;
/// Position is the feature index.
pub const FEATURES: [u16; 19] = [
    0x0000, 0x0001, 0x0003, 0x0005, 0x1D4B, 0x0020, 0x0021, 0x0007, 0x1004, 0x1B04, 0x1814, 0x1815,
    0x2111, 0x2121, 0x2150, 0x2201, 0x19B0, 0x19C0, 0x00C3,
];
/// Requests that change the mouse, as (feature, function).
const WRITES: [(u16, u8); 9] = [
    (0x1814, 0x10),
    (0x19B0, 0x20),
    (0x19B0, 0x40),
    (0x19C0, 0x30),
    (0x1B04, 0x30),
    (0x2111, 0x20),
    (0x2121, 0x20),
    (0x2150, 0x20),
    (0x2201, 0x30),
];
/// Diversion, raw XY, forced raw XY: forgotten while the mouse sleeps.
const VOLATILE: u16 = 0x51;

#[derive(Clone, Debug)]
pub struct SimControl {
    pub cid: u16,
    pub task: u16,
    pub flags: u16,
    pub group: u8,
    pub targets: u8,
    /// Current reporting flags.
    pub reporting: u16,
    /// Current mapping; 0 means itself.
    pub mapping: u16,
}

/// What the firmware remembers. Change it directly to set up a test.
#[derive(Clone, Debug)]
pub struct Mouse {
    pub name: String,
    /// Product ID, low byte first.
    pub product: [u8; 2],
    pub unit: [u8; 4],
    pub dpi: u16,
    pub dpi_default: u16,
    pub dpi_pages: Vec<Vec<u8>>,
    pub mode: u8,
    pub threshold: u8,
    pub torque: u8,
    pub wheel: u8,
    pub thumb: [u8; 2],
    pub thumb_info: [u8; 8],
    /// On, level, capabilities (1: only four levels).
    pub haptic: [u8; 3],
    pub waveforms: u32,
    /// Waveforms played so far.
    pub played: Vec<u8>,
    pub force: u16,
    /// Changeable, default, maximum, minimum.
    pub force_limits: [u16; 4],
    pub force_buttons: u8,
    pub battery: [u8; 4],
    pub host: u8,
    /// Paired, name.
    pub hosts: Vec<(u8, String)>,
    pub controls: Vec<SimControl>,
    /// Features this mouse does not have.
    pub missing: Vec<u16>,
    /// Features marked as internal.
    pub internal: Vec<u16>,
}

impl Default for Mouse {
    fn default() -> Self {
        let control = |cid, task, flags, group, targets| SimControl {
            cid,
            task,
            flags,
            group,
            targets,
            reporting: 0,
            mapping: 0,
        };
        Self {
            name: "MX Master 4".into(),
            product: [0x42, 0xB0],
            unit: [0x5E, 0x1F, 0x0D, 0x3C],
            dpi: 1000,
            dpi_default: 1000,
            // 200 to 8000 in steps of 50.
            dpi_pages: vec![vec![0x00, 0xC8, 0xE0, 0x32, 0x1F, 0x40, 0, 0]],
            mode: 2,
            threshold: 18,
            torque: 100,
            wheel: 0x02,
            thumb: [0, 0],
            thumb_info: [0, 18, 0, 120, 1, 0x0B, 0x03, 0xE8],
            haptic: [1, 60, 0],
            waveforms: 0x0800_7FFF,
            played: Vec::new(),
            force: 4515,
            force_limits: [1, 5644, 7507, 4515],
            force_buttons: 1,
            battery: [85, 8, 0, 0],
            host: 0,
            hosts: vec![
                (1, "workstation".into()),
                (1, "living room laptop".into()),
                (0, String::new()),
            ],
            controls: vec![
                control(80, 0x38, 0x401, 1, 0),
                control(81, 0x39, 0x401, 1, 0),
                control(82, 0x3A, 0x571, 2, 3),
                control(83, 0x3C, 0x571, 2, 3),
                control(86, 0x3E, 0x571, 2, 3),
                control(195, 0x9C, 0x571, 2, 3),
                control(196, 0x9D, 0x571, 2, 3),
                control(215, 0xB4, 0x3A0, 3, 0),
                control(416, 0x119, 0x571, 2, 3),
            ],
            missing: Vec::new(),
            internal: Vec::new(),
        }
    }
}

impl Mouse {
    /// The state in the `mouse_before` and `mouse_after` format of the recordings.
    pub fn from_recording(state: &Json) -> Self {
        let number = |value: &Json| value.as_u64().expect("number in recording");
        let byte = |value: &Json| u8::try_from(number(value)).expect("byte in recording");
        let word = |value: &Json| u16::try_from(number(value)).expect("word in recording");
        let mut mouse = Self {
            dpi: word(&state["dpi"]),
            mode: byte(&state["ratchet_mode"]),
            threshold: byte(&state["ratchet_threshold"]),
            torque: byte(&state["torque"]),
            wheel: byte(&state["wheel_mode"]),
            thumb: [0, 1].map(|i| byte(&state["thumb"][i])),
            haptic: [byte(&state["haptic"][0]), byte(&state["haptic"][1]), 0],
            force: word(&state["force"]),
            host: byte(&state["host"]),
            battery: [0, 1, 2, 3].map(|i| byte(&state["battery"][i])),
            ..Self::default()
        };
        for control in &mut mouse.controls {
            let entry = &state["reporting"][control.cid.to_string()];
            (control.reporting, control.mapping) = (word(&entry[0]), word(&entry[1]));
        }
        mouse
    }

    pub fn to_recording(&self) -> Json {
        let reporting: serde_json::Map<_, _> = self
            .controls
            .iter()
            .map(|control| {
                (
                    control.cid.to_string(),
                    json!([control.reporting, control.mapping]),
                )
            })
            .collect();
        json!({
            "dpi": self.dpi, "ratchet_mode": self.mode, "ratchet_threshold": self.threshold, "torque": self.torque,
            "wheel_mode": self.wheel, "thumb": self.thumb, "haptic": self.haptic[..2], "force": self.force,
            "host": self.host, "battery": self.battery, "reporting": reporting,
        })
    }

    pub fn control(&mut self, cid: u16) -> &mut SimControl {
        self.controls
            .iter_mut()
            .find(|control| control.cid == cid)
            .expect("simulated control")
    }

    pub fn index(&self, feature: u16) -> u8 {
        let index = FEATURES
            .iter()
            .position(|known| *known == feature)
            .unwrap_or(0);
        if self.missing.contains(&feature) {
            0
        } else {
            index as u8
        }
    }

    /// Forget temporary diversion, as the firmware does while it sleeps.
    pub fn reset_volatile(&mut self) {
        for control in &mut self.controls {
            control.reporting &= !VOLATILE;
        }
        self.thumb[0] &= !1;
    }

    /// `Ok(None)` sends no reply, `Err` an HID++ 2.0 error.
    fn call(&mut self, feature: u16, function: u8, p: &[u8; 16]) -> Result<Option<Vec<u8>>, u8> {
        let word = |at: usize| u16::from_be_bytes([p[at], p[at + 1]]);
        let words = |words: &[u16]| {
            words
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<u8>>()
        };
        let text = |text: &str, offset: u8, length: usize| {
            text.bytes()
                .skip(offset.into())
                .take(length)
                .collect::<Vec<u8>>()
        };
        Ok(Some(match (feature, function) {
            (0x0000, 0x00) => {
                let index = self.index(word(0));
                vec![
                    index,
                    if self.internal.contains(&word(0)) {
                        0x20
                    } else {
                        0
                    },
                    index.min(1),
                ]
            }
            (0x0000, 0x10) => vec![4, 5, p[2]],
            (0x0001, 0x00) => vec![FEATURES.len() as u8 - 1],
            (0x0003, 0x00) => {
                [&[3], &self.unit[..], &[0, 2, 0xB0, 0x42, 0, 0, 0, 0, 0, 1]].concat()
            }
            (0x0003, 0x10) => match p[0] {
                0 => b"\x00RBM\x27\x01\x00\x15".to_vec(),
                1 => b"\x01BL2\x10\x00\x00\x00".to_vec(),
                2 => vec![2, 7],
                _ => return Err(2),
            },
            (0x0005, 0x00) => vec![self.name.len() as u8],
            (0x0005, 0x10) => text(&self.name, p[0], 16),
            (0x1004, 0x10) => self.battery.to_vec(),
            (0x1814, 0x00) => vec![self.hosts.len() as u8, self.host],
            (0x1814, 0x10) => {
                self.host = p[0];
                return Ok(None);
            }
            (0x1815, 0x00) => vec![0x0F, 0, self.hosts.len() as u8, self.host],
            (0x1815, 0x10 | 0x30) => {
                let (paired, name) = self.hosts.get(usize::from(p[0])).ok_or(2)?;
                if function == 0x10 {
                    vec![p[0], *paired, 3, 1, name.len() as u8, 24]
                } else {
                    [vec![p[0], p[1]], text(name, p[1], 14)].concat()
                }
            }
            (0x2201, 0x10) => [&[0], &self.dpi_pages.get(usize::from(p[2])).ok_or(2)?[..]].concat(),
            (0x2201, 0x20) => [vec![0], words(&[self.dpi, self.dpi_default])].concat(),
            (0x2201, 0x30) => {
                if !(200..=8000).contains(&word(1)) {
                    return Err(3);
                }
                self.dpi = word(1);
                p[..3].to_vec()
            }
            (0x2111, 0x00) => vec![1, 18, 100, 100],
            (0x2111, 0x10) => vec![self.mode, self.threshold, self.torque],
            (0x2111, 0x20) => {
                if p[0] != 0 {
                    self.mode = p[0];
                    // The torque alone would be ignored.
                    if p[2] != 0 {
                        self.torque = p[2];
                    }
                }
                if p[1] != 0 {
                    self.threshold = p[1];
                }
                p[..3].to_vec()
            }
            (0x2121, 0x10) => vec![self.wheel],
            (0x2121, 0x20) => {
                self.wheel = p[0];
                vec![p[0]]
            }
            (0x2150, 0x00) => self.thumb_info.to_vec(),
            (0x2150, 0x10) => self.thumb.to_vec(),
            (0x2150, 0x20) => {
                self.thumb = [p[0], p[1] & 1 | self.thumb[1] & 6];
                p[..2].to_vec()
            }
            (0x19B0, 0x00) => [&[0; 4], &self.waveforms.to_be_bytes()[..]].concat(),
            (0x19B0, 0x10) => self.haptic.to_vec(),
            (0x19B0, 0x20) => {
                (self.haptic[0], self.haptic[1]) = (p[0] & 1, p[1]);
                p[..2].to_vec()
            }
            (0x19B0, 0x40) => {
                if p[0] > 31 || self.waveforms >> p[0] & 1 == 0 {
                    return Err(2);
                }
                self.played.push(p[0]);
                Vec::new()
            }
            (0x19C0, 0x00) => vec![self.force_buttons],
            (0x19C0, 0x10) => words(&self.force_limits),
            (0x19C0, 0x20) => words(&[self.force]),
            (0x19C0, 0x30) => {
                if !(self.force_limits[3]..=self.force_limits[2]).contains(&word(1)) {
                    return Err(3);
                }
                self.force = word(1);
                p[..3].to_vec()
            }
            (0x1B04, 0x00) => vec![self.controls.len() as u8],
            (0x1B04, 0x10) => {
                let control = self.controls.get(usize::from(p[0])).ok_or(2)?;
                let [more_flags, flags] = control.flags.to_be_bytes();
                let mut reply = words(&[control.cid, control.task]);
                reply.extend([flags, 0, control.group, control.targets, more_flags]);
                reply
            }
            (0x1B04, 0x20) => {
                let control = self
                    .controls
                    .iter()
                    .find(|control| control.cid == word(0))
                    .ok_or(2)?;
                let [more_flags, flags] = control.reporting.to_be_bytes();
                let mut reply = words(&[control.cid]);
                reply.push(flags);
                reply.extend(control.mapping.to_be_bytes());
                reply.push(more_flags);
                reply
            }
            (0x1B04, 0x30) => {
                let control = self
                    .controls
                    .iter_mut()
                    .find(|control| control.cid == word(0))
                    .ok_or(2)?;
                for bit in [0x01, 0x04, 0x10, 0x40] {
                    // The next higher bit says that this one is meant.
                    if p[2] & bit << 1 != 0 {
                        control.reporting =
                            control.reporting & !u16::from(bit) | u16::from(p[2] & bit);
                    }
                }
                if word(3) != 0 {
                    control.mapping = word(3);
                }
                p[..5].to_vec()
            }
            _ => return Err(7),
        }))
    }
}

/// Why the mouse does not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sleep {
    /// The receiver answers for it with this HID++ 1.0 error (8 or 9).
    Refused(u8),
    /// Nothing comes back; the only possibility on Bluetooth.
    Silent,
}

/// What goes wrong with one request.
#[derive(Clone, Debug)]
pub enum Fault {
    /// The mouse never gets the request.
    LoseRequest,
    /// The mouse acts on the request, but its reply is lost.
    LoseReply,
    /// HID++ 2.0 error code from the mouse, which does nothing.
    Reject(u8),
    /// HID++ 1.0 error code from the receiver; the mouse never gets the request.
    Refuse(u8),
    /// These reply bytes instead of the real ones; the mouse does nothing.
    Answer(Vec<u8>),
    /// Something else happens just before the mouse handles the request as usual.
    Meanwhile(fn(&mut State)),
}

struct Planned {
    feature: u16,
    function: u8,
    skip: usize,
    times: usize,
    fault: Fault,
}

type Action = Box<dyn FnOnce(&mut State) + Send>;
pub type WriteHook = Box<dyn FnMut(&[u8]) + Send>;

pub struct State {
    pub mouse: Mouse,
    pub connection: Connection,
    pub asleep: Option<Sleep>,
    /// Opening the device fails with this errno.
    pub open_error: Option<i32>,
    /// Every read and write fails, as after removing the receiver.
    pub unplugged: bool,
    /// Device number in replies and notifications; some Bluetooth mice use 0 instead of 255.
    pub reply_number: u8,
    /// Other paired devices: slot, kind (1 keyboard, 2 mouse), name. They never answer.
    pub neighbours: Vec<(u8, u8, String)>,
    /// Every report written so far.
    pub requests: Vec<Vec<u8>>,
    /// Reports to deliver just before the next reply, after the request was written.
    pub before_reply: Vec<Vec<u8>>,
    /// What the mouse also forgets when it wakes up, as after switching it off.
    pub forget: fn(&mut Mouse),
    /// Called with each changing request before the mouse sees it, to check what must precede it.
    pub on_write: Option<WriteHook>,
    /// Paths opened so far.
    pub opened: Vec<PathBuf>,
    held: Vec<u16>,
    inbox: VecDeque<Vec<u8>>,
    faults: Vec<Planned>,
    timers: Vec<(Duration, Action)>,
    elapsed: Duration,
}

impl State {
    /// Deliver a raw input report.
    pub fn push(&mut self, report: Vec<u8>) {
        self.inbox.push_back(report);
    }

    /// Deliver an event of a feature; `event` is the number in the high nibble (`0x10` is event 1).
    pub fn notify(&mut self, feature: u16, event: u8, data: &[u8]) {
        let index = self.mouse.index(feature);
        self.push(long(self.reply_number, index, event, data));
    }

    /// Press a button. Only diverted buttons are reported, always together with the others still held.
    pub fn press(&mut self, cid: u16) {
        self.held.push(cid);
        self.report_buttons(cid);
    }

    pub fn release(&mut self, cid: u16) {
        self.held.retain(|held| *held != cid);
        self.report_buttons(cid);
    }

    fn report_buttons(&mut self, changed: u16) {
        let mut diverted = |cid: &u16| self.mouse.control(*cid).reporting & 1 != 0;
        if diverted(&changed) {
            let held: Vec<u16> = self.held.iter().copied().filter(diverted).take(4).collect();
            self.buttons(&held);
        }
    }

    /// Deliver a button event as it is, whatever is diverted.
    pub fn buttons(&mut self, cids: &[u16]) {
        let data: Vec<u8> = cids.iter().flat_map(|cid| cid.to_be_bytes()).collect();
        self.notify(0x1B04, 0x00, &data);
    }

    pub fn raw_xy(&mut self, dx: i16, dy: i16) {
        self.notify(0x1B04, 0x10, &[dx.to_be_bytes(), dy.to_be_bytes()].concat());
    }

    pub fn turn_thumb_wheel(&mut self, rotation: i16, timestamp: u16, status: u8, flags: u8) {
        let mut data = [rotation.to_be_bytes(), timestamp.to_be_bytes()].concat();
        data.extend([status, flags]);
        self.notify(0x2150, 0x00, &data);
    }

    /// The receiver's note that the mouse connected or disconnected.
    pub fn link(&mut self, connected: bool) {
        let [low, high] = self.mouse.product;
        self.push(vec![
            0x10,
            SLOT,
            0x41,
            0x10,
            if connected { 0x02 } else { 0x42 },
            low,
            high,
        ]);
    }

    pub fn sleep(&mut self, sleep: Sleep) {
        self.asleep = Some(sleep);
        self.held.clear();
    }

    /// Wake up having forgotten all temporary reporting.
    pub fn wake(&mut self) {
        self.asleep = None;
        self.mouse.reset_volatile();
        (self.forget)(&mut self.mouse);
        self.notify(0x1D4B, 0x00, &[1, 1, 1]);
    }

    /// Let one or more calls of a feature function go wrong, after `skip` good ones. For a receiver
    /// register, `feature` is the request and `function` its first parameter.
    pub fn fail(&mut self, feature: u16, function: u8, skip: usize, times: usize, fault: Fault) {
        self.faults.push(Planned {
            feature,
            function,
            skip,
            times,
            fault,
        });
    }

    fn planned_fault(&mut self, feature: u16, function: u8) -> Option<Fault> {
        let mut result = None;
        for planned in &mut self.faults {
            if (planned.feature, planned.function) != (feature, function) {
                continue;
            }
            if planned.skip > 0 {
                planned.skip -= 1;
            } else if planned.times > 0 {
                planned.times -= 1;
                result = Some(planned.fault.clone());
            }
        }
        result
    }

    fn number(&self) -> u8 {
        match self.connection {
            Connection::Bolt => SLOT,
            Connection::Bluetooth => 0xFF,
        }
    }

    fn receive(&mut self, report: &[u8]) {
        assert!(
            matches!((report[0], report.len()), (0x10, 7) | (0x11, 20)),
            "malformed output report {report:02x?}"
        );
        assert!(
            report[0] == 0x11 || self.connection == Connection::Bolt,
            "Bluetooth has no short reports: {report:02x?}"
        );
        self.requests.push(report.to_vec());
        let (number, index, address) = (report[1], report[2], report[3]);
        let mut params = [0; 16];
        params[..report.len() - 4].copy_from_slice(&report[4..]);
        let refuse = |code| vec![0x10, number, 0x8F, index, address, code, 0];
        let before = std::mem::take(&mut self.before_reply);
        self.inbox.extend(before);
        if number != self.number() {
            match self.planned_fault(u16::from_be_bytes([index, address]), params[0]) {
                Some(Fault::LoseRequest) => return,
                Some(Fault::Meanwhile(action)) => action(self),
                _ => {}
            }
            let reply = match self.connection {
                Connection::Bolt if number == 0xFF => self.register(index, address, &params),
                _ => None,
            };
            let missing = if number == 0xFF { 3 } else { 8 };
            self.push(reply.unwrap_or_else(|| refuse(missing)));
            return;
        }
        let function = address & 0xF0;
        let feature = FEATURES
            .get(usize::from(index))
            .copied()
            .unwrap_or(u16::MAX);
        if WRITES.contains(&(feature, function))
            && let Some(on_write) = &mut self.on_write
        {
            on_write(report);
        }
        let fault = self.planned_fault(feature, function);
        if let Some(Fault::Meanwhile(action)) = fault {
            action(self);
        }
        match self.asleep {
            Some(Sleep::Refused(code)) if self.connection == Connection::Bolt => {
                return self.push(refuse(code));
            }
            Some(_) => return,
            None => {}
        }
        let answer = match &fault {
            Some(Fault::LoseRequest) => return,
            Some(Fault::Refuse(code)) => return self.push(refuse(*code)),
            Some(Fault::Reject(code)) => Err(*code),
            Some(Fault::Answer(data)) => Ok(Some(data.clone())),
            Some(Fault::LoseReply | Fault::Meanwhile(_)) | None => {
                self.mouse.call(feature, function, &params)
            }
        };
        if (feature, function) == (0x1814, 0x10) {
            // It leaves for the other computer.
            self.asleep = Some(Sleep::Refused(9));
        }
        match answer {
            Ok(None) => {}
            Ok(Some(_)) if matches!(fault, Some(Fault::LoseReply)) => {}
            Ok(Some(data)) => self.push(long(self.reply_number, index, address, &data)),
            Err(code) => self.push(long(self.reply_number, 0xFF, index, &[address, code])),
        }
    }

    fn register(&self, access: u8, register: u8, params: &[u8; 16]) -> Option<Vec<u8>> {
        let paired = |slot: u8| {
            (slot == SLOT)
                .then(|| (2, self.mouse.name.clone(), self.mouse.unit))
                .or_else(|| {
                    let (_, kind, name) = self
                        .neighbours
                        .iter()
                        .find(|neighbour| neighbour.0 == slot)?;
                    Some((*kind, name.clone(), [slot; 4]))
                })
        };
        match (access, register, params[0]) {
            (0x81, 0x02, _) => Some(vec![
                0x10,
                0xFF,
                access,
                register,
                0,
                1 + self.neighbours.len() as u8,
                0,
            ]),
            (0x83, 0xB5, record @ 0x50..=0x5F) => {
                let (kind, _, serial) = paired(record - 0x50)?;
                let [low, high] = match record - 0x50 {
                    SLOT => self.mouse.product,
                    _ => [0x37, 0xB0],
                };
                Some(long(
                    0xFF,
                    access,
                    register,
                    &[&[record, kind, low, high], &serial[..]].concat(),
                ))
            }
            (0x83, 0xB5, record @ 0x60..=0x6F) => {
                let (_, name, _) = paired(record - 0x60)?;
                let name = &name.as_bytes()[..name.len().min(13)];
                Some(long(
                    0xFF,
                    access,
                    register,
                    &[&[record, params[1], name.len() as u8], name].concat(),
                ))
            }
            _ => None,
        }
    }

    /// Run due timers, then return the next report or let `timeout` pass.
    fn deliver(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = self.elapsed + timeout;
        loop {
            if self.unplugged {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            if let Some(report) = self.inbox.pop_front() {
                return Ok(Some(report));
            }
            let next = self
                .timers
                .iter()
                .map(|(due, _)| *due)
                .min()
                .filter(|due| *due <= deadline);
            let Some(due) = next else {
                self.elapsed = deadline;
                return Ok(None);
            };
            self.elapsed = self.elapsed.max(due);
            while let Some(position) = self.timers.iter().position(|(at, _)| *at == due) {
                let (_, action) = self.timers.remove(position);
                action(self);
            }
        }
    }
}

fn long(number: u8, sub_id: u8, address: u8, data: &[u8]) -> Vec<u8> {
    let mut report = vec![0x11, number, sub_id, address];
    report.extend(data);
    assert!(report.len() <= 20, "too much data in a simulated report");
    report.resize(20, 0);
    report
}

/// A handle to the simulation; clones share it, so a test keeps control while the device is in use.
#[derive(Clone)]
pub struct Sim(Arc<Mutex<State>>);

impl Sim {
    pub fn new(connection: Connection) -> Self {
        Self::with(connection, Mouse::default())
    }

    pub fn with(connection: Connection, mouse: Mouse) -> Self {
        Self(Arc::new(Mutex::new(State {
            mouse,
            connection,
            asleep: None,
            open_error: None,
            unplugged: false,
            reply_number: if connection == Connection::Bolt {
                SLOT
            } else {
                0xFF
            },
            neighbours: Vec::new(),
            requests: Vec::new(),
            before_reply: Vec::new(),
            forget: |_| {},
            on_write: None,
            opened: Vec::new(),
            held: Vec::new(),
            inbox: VecDeque::new(),
            faults: Vec::new(),
            timers: Vec::new(),
            elapsed: Duration::ZERO,
        })))
    }

    /// Do not hold the guard while the device under test does I/O.
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Do something when the virtual clock has moved on by `delay`, for example wake the mouse.
    pub fn after(&self, delay: Duration, action: impl FnOnce(&mut State) + Send + 'static) {
        let mut state = self.lock();
        let due = state.elapsed + delay;
        state.timers.push((due, Box::new(action)));
    }

    pub fn elapsed(&self) -> Duration {
        self.lock().elapsed
    }

    /// The identifier a scan reports for this mouse.
    pub fn id(&self) -> &'static str {
        match self.lock().connection {
            Connection::Bolt => BOLT_ID,
            Connection::Bluetooth => BLUETOOTH_ID,
        }
    }

    /// The requests that changed the mouse, or tried to, in order.
    pub fn writes(&self) -> Vec<Vec<u8>> {
        let state = self.lock();
        let is_write = |report: &&Vec<u8>| {
            let feature = FEATURES
                .get(usize::from(report[2]))
                .copied()
                .unwrap_or(u16::MAX);
            report[1] == state.number() && WRITES.contains(&(feature, report[3] & 0xF0))
        };
        state.requests.iter().filter(is_write).cloned().collect()
    }

    /// A computer with this mouse and some unrelated HID devices.
    pub fn hardware(&self) -> Hardware {
        let sim = self.clone();
        self.hardware_with(move || Box::new(sim.clone()))
    }

    /// The same with another transport to this mouse, which `open` returns.
    pub fn hardware_with(&self, open: impl Fn() -> Box<dyn Transport> + 'static) -> Hardware {
        let class = tempfile::tempdir().expect("temporary directory");
        let node = |name: &str, id: &str, descriptor: &[u8]| {
            let device = class.path().join(name).join("device");
            fs::create_dir_all(&device).expect("simulated sysfs");
            fs::write(
                device.join("uevent"),
                format!("DRIVER=hid-generic\nHID_ID={id}\nHID_UNIQ=\n"),
            )
            .expect("uevent");
            fs::write(device.join("report_descriptor"), descriptor).expect("report descriptor");
        };
        const UNIFYING: &str = "0003:0000046D:0000C52B";
        const BOLT: &str = "0003:0000046D:0000C548";
        node("hidraw0", "0003:00001234:00005678", &KEYBOARD);
        node("hidraw3", UNIFYING, &[SHORT_REPORT, LONG_REPORT].concat());
        let hidpp = match self.lock().connection {
            Connection::Bolt => {
                node("hidraw10", BOLT, &KEYBOARD);
                node("hidraw6", BOLT, &KEYBOARD);
                node("hidraw7", BOLT, &[SHORT_REPORT, LONG_REPORT].concat());
                "/dev/hidraw7"
            }
            Connection::Bluetooth => {
                node(
                    "hidraw9",
                    "0005:0000046D:0000B042",
                    &[&KEYBOARD[..], &LONG_REPORT].concat(),
                );
                "/dev/hidraw9"
            }
        };
        let sim = self.clone();
        Hardware::new(class.path().to_owned(), move |path| {
            // The directory has to live as long as the hardware that lists it.
            assert!(class.path().exists());
            assert_eq!(path, Path::new(hidpp), "opened a device that is not ours");
            let mut state = sim.lock();
            state.opened.push(path.to_owned());
            if let Some(code) = state.open_error {
                return Err(io::Error::from_raw_os_error(code));
            }
            // A new descriptor only sees reports from now on.
            state.inbox.clear();
            Ok(open())
        })
    }

    /// The connected mouse, found the same way as in the application.
    pub fn device(&self) -> Device {
        let mut diagnostics = Vec::new();
        let device = receiver::devices(&self.hardware(), None, &mut diagnostics).pop();
        device.unwrap_or_else(|| panic!("no simulated mouse: {diagnostics:?}"))
    }
}

impl Transport for Sim {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        let mut state = self.lock();
        if state.unplugged {
            return Err(io::Error::from_raw_os_error(libc::ENODEV));
        }
        state.receive(report);
        Ok(())
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        self.lock().deliver(timeout)
    }

    fn now(&self) -> Instant {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *START.get_or_init(Instant::now) + self.elapsed()
    }
}

const KEYBOARD: [u8; 14] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, 0x01, 0x75, 0x08, 0x95, 0x07, 0x81, 0x02,
];
const SHORT_REPORT: [u8; 16] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x10, 0x75, 0x08, 0x95, 0x06, 0x81, 0x00, 0xC0,
];
const LONG_REPORT: [u8; 16] = [
    0x06, 0x00, 0xFF, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x81, 0x00, 0xC0,
];

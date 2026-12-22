//! Temporary button, movement and thumb wheel reporting for the Actions Ring and Smart Actions.
//!
//! The listener has no loop and no thread of its own: the device process hands it commands and
//! calls [`Listener::on_tick`] before every wait. Whatever it changes in the mouse is written to
//! the reporting journal first, and restored and confirmed on every way out.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    mem,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Error, Result, bail, ensure};
use mx4_core::{
    config::BUTTON_IDS,
    reporting::{OWNED_BITS, Ownership, OwnershipConflict, configuration_lock},
    storage::FileLock,
};
use serde::Serialize;
use serde_json::{Map, Value as Json};

use crate::{
    errors::HidppError,
    features::{self, Capability, Control, DIVERTED, RAW_XY, REPROG_CONTROLS, Reporting, Setting},
    hidpp::{Device, LINK_NOTIFICATION, Notification},
    hidraw::Hardware,
    receiver,
    thumb_wheel::{self, Info, Status},
};

const HEARTBEAT: Duration = Duration::from_secs(5);
/// Between questions to a sleeping mouse, and before asking again after a lost reply.
const WAKE_POLL: Duration = Duration::from_secs(1);
const HAPTIC_RETRY: Duration = Duration::from_secs(3);
/// More attempts to restore the buttons at the end, when a reply is lost or the mouse has to wake
/// up. With a silent mouse this takes 13 seconds, which the window's stop timeout has to allow.
const RESTORE_RETRIES: usize = 2;
const RESTORE_PAUSE: Duration = Duration::from_millis(300);
/// In a link notification: the connection was lost instead of established.
const LINK_LOST: u8 = 0x40;

/// What the window receives, one JSON object per event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Ready(Applied),
    Configured {
        config_id: u64,
        #[serde(flatten)]
        applied: Applied,
    },
    Button {
        control: u16,
        pressed: bool,
        /// Released by us, not by the user, so the press must not trigger anything.
        #[serde(skip_serializing_if = "is_false")]
        cancelled: bool,
    },
    Motion {
        dx: i16,
        dy: i16,
    },
    Thumb {
        rotation: i16,
        timestamp: u16,
        status: u8,
        flags: u8,
    },
    Warning {
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<&'static str>,
        #[serde(skip_serializing_if = "is_false")]
        reconnected: bool,
        message: String,
    },
    Error {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
    },
    /// Always the last event of a session. `None`: the reporting was never ours to restore.
    Stopped {
        restored: Option<bool>,
    },
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Event {
    pub fn error(error: &Error) -> Self {
        Self::Error {
            message: error.to_string(),
            reason: error
                .is::<OwnershipConflict>()
                .then_some("ownership-conflict"),
        }
    }

    fn haptic(message: impl Into<String>) -> Self {
        Self::Warning {
            source: Some("haptic"),
            reconnected: false,
            message: message.into(),
        }
    }
}

/// The configuration that is active in the mouse now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub controls: Vec<u16>,
    pub ring_button: Option<u16>,
    pub raw_xy: bool,
    /// Present once this session touched the thumb wheel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb_wheel: Option<ThumbWheel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThumbWheel {
    #[serde(flatten)]
    pub info: Info,
    pub diverted: bool,
}

/// What to divert.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Selection {
    controls: Vec<u16>,
    ring_button: Option<u16>,
    /// Report movement while the ring button is held.
    raw_xy: bool,
    thumb_wheel: bool,
}

impl Selection {
    fn parse(request: &Map<String, Json>) -> Result<Self> {
        let button = |value: &Json| BUTTON_IDS.into_iter().find(|cid| *value == *cid);
        let flag = |name, default| match request.get(name) {
            None => Ok(default),
            Some(value) => value
                .as_bool()
                .with_context(|| format!("{name} must be a JSON boolean")),
        };
        let controls = match request.get("controls") {
            None => vec![416],
            Some(Json::Array(controls)) if controls.len() <= BUTTON_IDS.len() => controls
                .iter()
                .map(button)
                .collect::<Option<Vec<_>>>()
                .context(
                    "Only middle, back, forward, gesture, shift, and haptic controls can be diverted",
                )?,
            Some(_) => bail!("Select at least one supported mouse control"),
        };
        ensure!(
            controls.iter().collect::<BTreeSet<_>>().len() == controls.len(),
            "Controls must not contain duplicates"
        );
        let ring_button = match request.get("ring_button") {
            None => Some(416),
            Some(Json::Null) => None,
            Some(ring) => Some(button(ring).context("Invalid ring control")?),
        };
        let raw_xy = flag("raw_xy", true)?;
        ensure!(
            !controls.is_empty() || ring_button.is_none(),
            "Select at least one supported mouse control"
        );
        ensure!(
            !raw_xy || ring_button.is_some_and(|ring| controls.contains(&ring)),
            "The ring control must be selected for raw motion reporting"
        );
        Ok(Self {
            controls,
            ring_button,
            raw_xy,
            thumb_wheel: flag("thumb_wheel", false)?,
        })
    }

    fn reports_motion(&self, cid: u16) -> bool {
        self.raw_xy && self.ring_button == Some(cid)
    }
}

/// A valid `listen` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub device_id: String,
    expected_stable_id: Option<String>,
    selection: Selection,
}

impl Request {
    pub fn parse(request: &Json) -> Result<Self> {
        let request = request
            .as_object()
            .context("Configuration must be a JSON object")?;
        let device_id = request
            .get("device_id")
            .and_then(Json::as_str)
            .filter(|id| !id.is_empty() && id.chars().count() <= 1024)
            .context("A valid device_id from discovery is required")?;
        Ok(Self {
            device_id: device_id.to_owned(),
            expected_stable_id: match request.get("expected_stable_id") {
                None | Some(Json::Null) => None,
                // Anything but a string becomes an identity that no mouse has.
                Some(id) => Some(id.as_str().unwrap_or_default().to_owned()),
            },
            selection: Selection::parse(request)?,
        })
    }
}

/// Open the mouse of a `listen` request.
pub fn find(hardware: &Hardware, request: &Request) -> Result<Device> {
    let mut diagnostics = Vec::new();
    receiver::devices(hardware, Some(&request.device_id), &mut diagnostics)
        .pop()
        .with_context(|| {
            let mut message = "Selected mouse is unavailable; scan again".to_owned();
            for (index, diagnostic) in diagnostics.iter().enumerate() {
                message += if index == 0 { ": " } else { "; " };
                message += &diagnostic.message;
            }
            message
        })
}

/// The events of a session that ended before the mouse was touched.
pub fn refused(error: &Error) -> Vec<Event> {
    vec![Event::error(error), Event::Stopped { restored: None }]
}

/// Turns notifications into events and remembers which buttons are down.
#[derive(Default)]
struct Decoder {
    number: u8,
    buttons: u8,
    /// Known once the thumb wheel was used.
    thumb: Option<u8>,
    selection: Selection,
    /// Off while the reporting is not known to be ours: before `ready` and while the mouse sleeps.
    active: bool,
    /// Pressed buttons the window knows about.
    held: BTreeSet<u16>,
    /// Everything in the last report, selected or not.
    pressed: BTreeSet<u16>,
}

impl Decoder {
    fn decode(&mut self, notification: &Notification, events: &mut Vec<Event>) {
        let Ok(data) = <[u8; 16]>::try_from(notification.data.as_slice()) else {
            return;
        };
        if notification.number != self.number {
            return;
        }
        let signed = |at: usize| i16::from_be_bytes([data[at], data[at + 1]]);
        let zero_after = |length: usize| data[length..].iter().all(|byte| *byte == 0);
        if self.active && notification.sub_id == self.buttons {
            match notification.address {
                // Every diverted control that is down now, in four slots.
                0x00 if zero_after(8) => {
                    let slots = data[..8].as_chunks().0;
                    self.pressed = slots.iter().map(|slot| u16::from_be_bytes(*slot)).collect();
                    let controls = &self.selection.controls;
                    let held: BTreeSet<_> = controls
                        .iter()
                        .copied()
                        .filter(|cid| self.pressed.contains(cid))
                        .collect();
                    let event = |pressed| {
                        move |control: &u16| Event::Button {
                            control: *control,
                            pressed,
                            cancelled: false,
                        }
                    };
                    events.extend(self.held.difference(&held).map(event(false)));
                    events.extend(held.difference(&self.held).map(event(true)));
                    self.held = held;
                }
                0x10 if zero_after(4)
                    && self
                        .held
                        .iter()
                        .any(|cid| self.selection.reports_motion(*cid)) =>
                {
                    let (dx, dy) = (signed(0), signed(2));
                    if (dx, dy) != (0, 0) {
                        events.push(Event::Motion { dx, dy });
                    }
                }
                _ => {}
            }
        } else if self.selection.thumb_wheel
            && self.thumb == Some(notification.sub_id)
            && notification.address == 0
            && zero_after(6)
            && data[4] <= 3
        {
            events.push(Event::Thumb {
                rotation: signed(0),
                timestamp: u16::from_be_bytes([data[2], data[3]]),
                status: data[4],
                flags: data[5],
            });
        }
    }

    /// Let go of every button and ignore them until `active` is set again.
    fn release(&mut self, events: &mut Vec<Event>) {
        self.active = false;
        self.pressed.clear();
        events.extend(
            mem::take(&mut self.held)
                .into_iter()
                .map(|control| Event::Button {
                    control,
                    pressed: false,
                    cancelled: true,
                }),
        );
    }
}

struct Snapshot {
    /// As the mouse was before this session.
    original: Reporting,
    /// The owned bits as we set them last.
    expected: u16,
}

struct Thumb {
    original: Status,
    info: Info,
    diverted: bool,
}

enum Haptic {
    /// Not asked yet, or worth asking again.
    Unknown,
    Ready(Capability),
    /// Failed; pulses are dropped until then.
    Paused(Instant),
    /// The mouse said that it cannot do it.
    Unsupported,
}

/// Why a pulse did not play. Never a reason to give up the buttons.
enum HapticError {
    /// This command is wrong; the next one may be fine.
    Command(&'static str),
    Unavailable(String),
    Unsupported,
}

/// One session, from the diversion of the buttons to their restoration.
///
/// It is over when [`Event::Stopped`] was returned. Drop it then, which also releases its locks.
pub struct Listener {
    journal: Ownership,
    _configuration: FileLock,
    decoder: Decoder,
    events: Vec<Event>,
    snapshots: BTreeMap<u16, Snapshot>,
    thumb: Option<Thumb>,
    /// Waits until no button is held and the mouse is awake.
    pending: Option<(u64, Selection)>,
    last_config_id: u64,
    heartbeat: Instant,
    asleep: bool,
    /// The last check of the reporting got no reply.
    missed: bool,
    haptic: Haptic,
    haptic_warned: bool,
}

impl Listener {
    /// Lock and recover the reporting of this mouse, then divert what the request selects.
    ///
    /// `directory` is `mx4_core::reporting::reporting_dir()`. The events are `ready`, or on failure
    /// `error` and `stopped`.
    pub fn start(
        dev: &mut Device,
        request: &Request,
        directory: &Path,
    ) -> Result<(Self, Vec<Event>), Vec<Event>> {
        let mut listener =
            Self::acquire(dev, request, directory).map_err(|error| refused(&error))?;
        if let Err(error) = recover_reporting(dev, &listener.journal) {
            return Err(vec![
                Event::error(&error),
                Event::Stopped {
                    restored: Some(false),
                },
            ]);
        }
        match listener.begin(dev, &request.selection) {
            Ok(()) => {
                let events = mem::take(&mut listener.events);
                Ok((listener, events))
            }
            Err(error) => Err(listener.finish(dev, Some(error))),
        }
    }

    fn acquire(dev: &mut Device, request: &Request, directory: &Path) -> Result<Self> {
        ensure!(dev.online(), "Mouse is offline; wake it and scan again");
        let identity = dev.require_identity(request.expected_stable_id.as_deref())?;
        let configuration = configuration_lock(&identity, directory)?;
        Ok(Self {
            journal: Ownership::acquire(&identity, directory)?,
            _configuration: configuration,
            decoder: Decoder {
                number: dev.number,
                ..Decoder::default()
            },
            events: Vec::new(),
            snapshots: BTreeMap::new(),
            thumb: None,
            pending: None,
            last_config_id: 0,
            heartbeat: dev.now() + HEARTBEAT,
            asleep: false,
            missed: false,
            haptic: Haptic::Unknown,
            haptic_warned: false,
        })
    }

    fn begin(&mut self, dev: &mut Device, selection: &Selection) -> Result<()> {
        self.decoder.buttons = match dev.feature(REPROG_CONTROLS) {
            Err(HidppError::Unsupported { .. }) => {
                bail!("Device does not expose REPROG_CONTROLS_V4 notifications")
            }
            feature => feature?.index,
        };
        dev.set_listening(true);
        self.transition(dev, selection)?;
        self.events.push(Event::Ready(self.applied()));
        Ok(())
    }

    /// When [`Self::on_tick`] is due, even if the mouse reports nothing.
    pub fn deadline(&self) -> Instant {
        self.heartbeat
    }

    /// Decode what the mouse reported and do what is due.
    ///
    /// Call this before every wait, also after other requests to the mouse, because they leave
    /// notifications behind that `Device::fd` does not show.
    pub fn on_tick(&mut self, dev: &mut Device) -> Vec<Event> {
        match self.advance(dev) {
            Ok(()) => mem::take(&mut self.events),
            Err(error) => self.finish(dev, Some(error)),
        }
    }

    /// `configure`, `haptic` or `stop`. An invalid `configure` ends the session, because the window
    /// and the mouse would disagree about the buttons.
    pub fn on_command(&mut self, dev: &mut Device, command: &Json) -> Vec<Event> {
        let problem = |message: &str| Event::Error {
            message: message.to_owned(),
            reason: None,
        };
        match command.as_object() {
            None => self.events.push(problem("Command must be a JSON object")),
            Some(command) => match command.get("op").and_then(Json::as_str) {
                Some("stop") => return self.stop(dev),
                Some("haptic") => self.pulse(dev, command.get("waveform")),
                Some("configure") => {
                    if let Err(error) = self.configure(command) {
                        return self.finish(dev, Some(error));
                    }
                }
                _ => self
                    .events
                    .push(problem("Unknown command; use haptic or stop")),
            },
        }
        self.on_tick(dev)
    }

    /// Restore the mouse and end the session.
    pub fn stop(&mut self, dev: &mut Device) -> Vec<Event> {
        self.finish(dev, None)
    }

    fn finish(&mut self, dev: &mut Device, error: Option<Error>) -> Vec<Event> {
        self.decoder.release(&mut self.events);
        dev.set_listening(false);
        let mut restoration = recover_reporting(dev, &self.journal);
        // The process may exit next, and then nothing else gives the buttons back.
        for _ in 0..RESTORE_RETRIES {
            let Err(error) = &restoration else { break };
            if error.is::<OwnershipConflict>() || dev.poll(RESTORE_PAUSE).is_err() {
                break;
            }
            restoration = recover_reporting(dev, &self.journal);
        }
        let restored = restoration.is_ok();
        if !restored && let Err(error) = self.journal.keep() {
            let _ = writeln!(
                io::stderr(),
                "Could not keep the reporting record: {error:#}"
            );
        }
        let error = match (error, restoration) {
            // The journal remains for the next start; the first error says why the session ended.
            (Some(error), Err(deferred)) => {
                // Not `eprintln`, which panics if the window that read the log is gone.
                let _ = writeln!(
                    io::stderr(),
                    "Reporting restoration deferred until the mouse is reachable: {deferred:#}"
                );
                Some(error)
            }
            (error, restoration) => error.or(restoration.err()),
        };
        self.events.extend(error.as_ref().map(Event::error));
        self.events.push(Event::Stopped {
            restored: Some(restored),
        });
        mem::take(&mut self.events)
    }

    fn applied(&self) -> Applied {
        let selection = &self.decoder.selection;
        Applied {
            controls: selection.controls.clone(),
            ring_button: selection.ring_button,
            raw_xy: selection.raw_xy,
            thumb_wheel: self.thumb.as_ref().map(|thumb| ThumbWheel {
                info: thumb.info.clone(),
                diverted: thumb.diverted,
            }),
        }
    }

    fn advance(&mut self, dev: &mut Device) -> Result<()> {
        self.drain(dev)?;
        // A mouse that has just fallen asleep must delay a new configuration, not end the session.
        let configures = !self.asleep
            && self
                .pending
                .as_ref()
                .is_some_and(|(_, selection)| !self.is_pressed(selection));
        // Once per call, so that a slow mouse cannot keep the next command waiting.
        if configures || dev.now() >= self.heartbeat {
            self.check_mouse(dev)?;
            self.drain(dev)?;
        }
        if let Some((config_id, selection)) = self.pending.take() {
            if !self.asleep && !self.is_pressed(&selection) && self.transition(dev, &selection)? {
                self.events.push(Event::Configured {
                    config_id,
                    applied: self.applied(),
                });
            } else {
                self.pending = Some((config_id, selection));
            }
        }
        Ok(())
    }

    /// Decode everything that arrived so far, including during requests.
    fn drain(&mut self, dev: &mut Device) -> Result<()> {
        while let Some(notification) = dev.poll(Duration::ZERO)? {
            // The mouse is back and may have forgotten its reporting, so check it right away.
            if notification.sub_id == LINK_NOTIFICATION
                && notification.number == dev.number
                && notification
                    .data
                    .first()
                    .is_some_and(|flags| flags & LINK_LOST == 0)
            {
                self.heartbeat = dev.now();
            }
            self.decoder.decode(&notification, &mut self.events);
        }
        Ok(())
    }

    /// Whether a button is down that is diverted now or would be with `selection`.
    fn is_pressed(&self, selection: &Selection) -> bool {
        let active = &self.decoder.selection.controls;
        self.decoder
            .pressed
            .iter()
            .any(|cid| active.contains(cid) || selection.controls.contains(cid))
    }

    fn configure(&mut self, command: &Map<String, Json>) -> Result<()> {
        const REQUIRED: [&str; 4] = ["config_id", "controls", "ring_button", "raw_xy"];
        let complete = REQUIRED.iter().all(|key| command.contains_key(*key))
            && command.keys().all(|key| {
                REQUIRED.contains(&key.as_str())
                    || matches!(key.as_str(), "op" | "id" | "thumb_wheel")
            });
        let config_id = command
            .get("config_id")
            .and_then(Json::as_u64)
            .filter(|id| complete && *id > self.last_config_id)
            .context("Invalid configure command")?;
        self.pending = Some((config_id, Selection::parse(command)?));
        self.last_config_id = config_id;
        Ok(())
    }

    /// Change the mouse from the active selection to another one, or to the same one again.
    ///
    /// `false`: a button was pressed before the first change, so nothing was changed.
    fn transition(&mut self, dev: &mut Device, selection: &Selection) -> Result<bool> {
        // Read and check everything, also what is given back, before the first change.
        let removed: BTreeSet<_> = self
            .decoder
            .selection
            .controls
            .iter()
            .filter(|cid| !selection.controls.contains(cid))
            .collect();
        let mut live = Vec::new();
        let mut reset = false;
        for &cid in selection.controls.iter().chain(removed) {
            let (control, now) = read_control(dev, cid, selection.reports_motion(cid))?;
            if let Some(Snapshot { original, expected }) = self.snapshots.get(&cid) {
                let owned = now.flags & OWNED_BITS;
                // Switching off also makes the mouse forget the mapping, which is then the button. And
                // a diversion that another program had left behind is gone after sleep: `expected`
                // contains it, so no owned bit is never our own state.
                let forgot_mapping = now.mapping != original.mapping && now.mapping == cid;
                if owned == 0 && (forgot_mapping || original.flags & OWNED_BITS != 0) {
                    reset = true;
                    continue;
                }
                if now.mapping != original.mapping {
                    bail!(OwnershipConflict(format!(
                        "Control {cid} mapping changed during mouse integration"
                    )));
                }
                // The firmware clears temporary reporting when it sleeps or reconnects, so native and
                // original bits are applied again below. Only another pattern is a foreign owner.
                // shortcut: a program that writes exactly the native bits looks like a reset and is
                // diverted again; revisit if one does so other than on reconnecting.
                if ![*expected, 0, original.flags & OWNED_BITS].contains(&owned) {
                    bail!(OwnershipConflict(format!(
                        "Control {cid} reporting changed outside this integration; use Recover or enable integration explicitly to continue"
                    )));
                }
            }
            live.push((control, now));
        }
        if reset {
            // The old state must not come back, so finish its journal and start from the mouse as it
            // is now.
            recover_reporting(dev, &self.journal)?;
            self.snapshots.clear();
            self.thumb = None;
            return self.transition(dev, selection);
        }
        let mut thumb = None;
        if selection.thumb_wheel || self.thumb.is_some() {
            let info = thumb_wheel::read_info(dev)?;
            let status = thumb_wheel::read_status(dev)?;
            dev.require_identity(Some(self.journal.stable_id()))?;
            let original = match &self.thumb {
                Some(known) if status.is_diverted() && !known.diverted => {
                    bail!(OwnershipConflict(
                        "Thumb reporting changed outside this integration; use Recover or enable integration explicitly to continue"
                            .to_owned()
                    ))
                }
                Some(known) => known.original,
                None if status.is_diverted() => bail!(OwnershipConflict(
                    "Thumb wheel is already diverted by another owner; restore it before enabling this assignment"
                        .to_owned()
                )),
                None => status,
            };
            thumb = Some((original, info));
        }
        self.drain(dev)?;
        if self.is_pressed(selection) {
            return Ok(false);
        }

        let mut interrupted = false;
        for (control, now) in live {
            let cid = control.cid;
            let original = self
                .snapshots
                .get(&cid)
                .map_or(now, |snapshot| snapshot.original);
            let mut desired = original.flags;
            if selection.controls.contains(&cid) {
                desired |= DIVERTED;
            }
            if selection.reports_motion(cid) {
                desired |= RAW_XY;
            }
            let bits = if desired & DIVERTED != 0 {
                [DIVERTED, RAW_XY]
            } else {
                [RAW_XY, DIVERTED]
            };
            for bit in bits {
                if (now.flags ^ desired) & bit != 0 {
                    // Even a write that times out can have changed the mouse.
                    self.journal
                        .touch(cid, original.flags, original.mapping, bit)?;
                    dev.require_identity(Some(self.journal.stable_id()))?;
                    features::set_reporting(dev, &control, bit, desired & bit != 0)?;
                    self.drain(dev)?;
                    interrupted |= self.is_pressed(selection);
                }
            }
            let actual = features::reporting(dev, cid)?;
            self.drain(dev)?;
            interrupted |= self.is_pressed(selection);
            ensure!(
                (actual.flags ^ desired) & OWNED_BITS == 0 && actual.mapping == now.mapping,
                "Device did not confirm reporting configuration for control {cid}"
            );
            if !selection.controls.contains(&cid) {
                // Another program may use it from now on. A failed write only leaves the older, longer
                // record.
                let _ = self.journal.forget(cid);
            }
            self.snapshots.insert(
                cid,
                Snapshot {
                    original,
                    expected: desired & OWNED_BITS,
                },
            );
        }
        if let Some((original, info)) = thumb {
            self.journal.touch_thumb(original.0)?;
            thumb_wheel::write_owned(dev, selection.thumb_wheel, self.journal.stable_id())?;
            self.drain(dev)?;
            interrupted |= self.is_pressed(selection);
            self.decoder.thumb = Some(info.feature_index);
            self.thumb = Some(Thumb {
                original,
                info,
                diverted: selection.thumb_wheel,
            });
        }
        self.decoder.selection = selection.clone();
        if interrupted {
            // The release of this press may never be reported, so cancel it instead of the session.
            self.decoder.release(&mut self.events);
        }
        self.decoder.active = true;
        Ok(true)
    }

    /// Notice a sleeping mouse, and one that came back without our reporting.
    fn check_mouse(&mut self, dev: &mut Device) -> Result<()> {
        self.heartbeat = dev.now() + HEARTBEAT;
        if !dev.ping()? {
            // A sleeping mouse keeps its receiver's node, so wait for it here.
            self.heartbeat = dev.now() + WAKE_POLL;
            self.drain(dev)?;
            if !self.asleep {
                self.decoder.release(&mut self.events);
                self.events.push(Event::Warning {
                    source: None,
                    reconnected: false,
                    message:
                        "The mouse is asleep or out of range; its buttons resume when it wakes."
                            .to_owned(),
                });
            }
            self.asleep = true;
            self.missed = false;
            return Ok(());
        }
        match self.is_stale(dev) {
            Ok(false) => self.missed = false,
            Ok(true) => {
                self.missed = false;
                self.drain(dev)?;
                self.decoder.release(&mut self.events);
                // Applies again what the firmware forgot, and refuses any other change.
                self.transition(dev, &self.decoder.selection.clone())?;
                self.asleep = false;
                if !matches!(self.haptic, Haptic::Unsupported) {
                    self.haptic = Haptic::Unknown;
                }
                self.events.push(Event::Warning {
                    source: None,
                    reconnected: true,
                    message: "The mouse reconnected; configured buttons are active again."
                        .to_owned(),
                });
            }
            // One lost reply: the next ping tells a sleeping mouse from a real fault.
            Err(error)
                if !self.missed
                    && !matches!(error.downcast_ref(), Some(HidppError::Disconnected(_))) =>
            {
                self.missed = true;
                self.heartbeat = dev.now() + WAKE_POLL;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn is_stale(&self, dev: &mut Device) -> Result<bool> {
        let mut stale = self.asleep;
        for cid in &self.decoder.selection.controls {
            if stale {
                break;
            }
            let owned = features::reporting(dev, *cid)?.flags & OWNED_BITS;
            stale = self
                .snapshots
                .get(cid)
                .is_none_or(|snapshot| snapshot.expected != owned);
        }
        if let Some(thumb) = &self.thumb {
            stale = stale || thumb_wheel::read_status(dev)?.is_diverted() != thumb.diverted;
        }
        if stale {
            dev.require_identity(Some(self.journal.stable_id()))?;
        }
        Ok(stale)
    }

    /// Play a waveform if possible; warn once per outage, not once per pulse.
    fn pulse(&mut self, dev: &mut Device, waveform: Option<&Json>) {
        let paused = match self.haptic {
            Haptic::Paused(until) => dev.now() < until,
            Haptic::Unsupported => true,
            Haptic::Unknown | Haptic::Ready(_) => false,
        };
        if self.asleep || paused {
            return;
        }
        let message = match self.play(dev, waveform) {
            Ok(()) => {
                if mem::take(&mut self.haptic_warned) {
                    self.events
                        .push(Event::haptic("Haptic feedback is available again."));
                }
                return;
            }
            Err(HapticError::Command(message)) => {
                self.events.push(Event::haptic(message));
                return;
            }
            Err(HapticError::Unavailable(message)) => {
                // Its level may be raised later, or the connection may recover.
                self.haptic = Haptic::Paused(dev.now() + HAPTIC_RETRY);
                message
            }
            Err(HapticError::Unsupported) => {
                self.haptic = Haptic::Unsupported;
                "Haptic playback is not supported by this device.".to_owned()
            }
        };
        if !mem::replace(&mut self.haptic_warned, true) {
            self.events.push(Event::haptic(format!(
                "Haptic feedback is unavailable. Mouse integration remains enabled. {message}"
            )));
        }
    }

    fn play(&mut self, dev: &mut Device, waveform: Option<&Json>) -> Result<(), HapticError> {
        let waveform = waveform
            .filter(|waveform| waveform.as_u64().is_some_and(|number| number <= 255))
            .ok_or(HapticError::Command(
                "waveform must be an integer between 0 and 255",
            ))?;
        let capability = match &self.haptic {
            Haptic::Ready(capability) => capability.clone(),
            _ => {
                let capability = playable(dev)?;
                self.haptic = Haptic::Ready(capability.clone());
                capability
            }
        };
        let change = capability
            .check(waveform, None)
            .map_err(|_| HapticError::Command("This waveform is not supported by the device"))?;
        // A lost identity reply only skips this pulse: nothing has been written yet.
        dev.require_identity(Some(self.journal.stable_id()))
            .map_err(unavailable)?;
        capability
            .write(dev, change)
            .map_err(|error| match error.downcast::<HidppError>() {
                Ok(error) => unavailable(error),
                Err(_) => unavailable("Device did not acknowledge haptic playback."),
            })
    }
}

fn unavailable(message: impl ToString) -> HapticError {
    HapticError::Unavailable(message.to_string())
}

/// The waveforms of this mouse, if its haptic feedback is turned on.
fn playable(dev: &mut Device) -> Result<Capability, HapticError> {
    let capability = Capability::discover(dev, Setting::HapticPlay)
        .map_err(|error| match error.downcast_ref() {
            Some(HidppError::NoReply | HidppError::Incomplete) => {
                unavailable("The mouse did not report its haptic feedback capability.")
            }
            _ => unavailable(error),
        })?
        .ok_or(HapticError::Unsupported)?;
    match features::haptics_enabled(dev) {
        Ok(true) => Ok(capability),
        Ok(false) => Err(unavailable("Haptic feedback is turned off on the mouse.")),
        Err(HidppError::NoReply | HidppError::Incomplete) => Err(unavailable(
            "The mouse did not report its haptic feedback state.",
        )),
        Err(error) => Err(unavailable(error)),
    }
}

/// A control that may be diverted, and its reporting now.
fn read_control(dev: &mut Device, cid: u16, raw_xy: bool) -> Result<(Control, Reporting)> {
    let control = features::controls(dev)?
        .iter()
        .find(|control| control.cid == cid && control.is_divertable() && !control.is_virtual())
        .cloned()
        .with_context(|| format!("Control {cid} does not support temporary diversion"))?;
    ensure!(
        !raw_xy || control.has_raw_xy(),
        "Control {cid} does not support raw motion reporting"
    );
    Ok((control, features::reporting(dev, cid)?))
}

/// Restore what the journal lists, confirm it on the same mouse and forget the journal.
///
/// Used before and after every session, and for the `recover` request.
pub fn recover_reporting(dev: &mut Device, journal: &Ownership) -> Result<()> {
    let identity = Some(journal.stable_id());
    dev.require_identity(identity)?;
    let Some(record) = journal.read()? else {
        return Ok(());
    };
    // Check everything, buttons and thumb wheel, before restoring anything.
    let mut controls = Vec::new();
    for item in &record.controls {
        controls.push((item, read_control(dev, item.cid, false)?));
    }
    dev.require_identity(identity)?;
    for (item, (control, _)) in &controls {
        if item.touched & RAW_XY != 0 && !control.has_raw_xy() {
            bail!(OwnershipConflict(
                "Previous raw reporting capability is unavailable; recovery remains pending."
                    .to_owned()
            ));
        }
    }
    if record.thumb.is_some() {
        thumb_wheel::read_info(dev)?;
        thumb_wheel::read_status(dev)?;
        dev.require_identity(identity)?;
    }

    let mut failures = Vec::new();
    let mut conflict = false;
    for (item, (control, _)) in controls.iter().rev() {
        let cid = item.cid;
        dev.require_identity(identity)?;
        let now = features::reporting(dev, cid)?;
        dev.require_identity(identity)?;
        let needed = (now.flags ^ item.flags) & item.touched;
        // Another program may have diverted this button itself, so leave it alone and give back the
        // rest. Without a bit to restore it is no conflict: the mapping was volatile and got reset. Nor
        // is the button itself as the mapping: the mouse forgot it just before we diverted the button.
        if needed != 0 && ![item.mapping, cid].contains(&now.mapping) {
            conflict = true;
            continue;
        }
        let mut rejected = Vec::new();
        for bit in [RAW_XY, DIVERTED] {
            if needed & bit != 0 {
                // The journal already holds this bit. Writing it again would keep the buttons diverted
                // when the disk is full.
                dev.require_identity(identity)?;
                // The other bit and the other controls still have to be restored.
                if let Err(error) =
                    features::set_reporting(dev, control, bit, item.flags & bit != 0)
                {
                    rejected.push(error.to_string());
                }
            }
        }
        let actual = match features::reporting(dev, cid) {
            Ok(actual) => actual,
            Err(error) => {
                failures.push(format!("control {cid}: {error}"));
                continue;
            }
        };
        dev.require_identity(identity)?;
        if (actual.flags ^ item.flags) & item.touched != 0
            || needed != 0 && actual.mapping != now.mapping
        {
            let detail = if rejected.is_empty() { "" } else { ": " };
            failures.push(format!(
                "control {cid}: Reporting restoration was not confirmed{detail}{}",
                rejected.join("; ")
            ));
        }
    }
    if let Some(thumb) = &record.thumb {
        let diverted = Status(thumb.original).is_diverted();
        if let Err(error) = thumb_wheel::write_owned(dev, diverted, journal.stable_id()) {
            failures.push(format!("thumb wheel: {error}"));
        }
    }
    ensure!(
        failures.is_empty(),
        "Could not restore mouse reporting; wake/reconnect this mouse and retry recovery. {}",
        failures.join("; ")
    );
    // The last reads may have come from another mouse in the same receiver slot.
    dev.require_identity(identity)?;
    if conflict {
        bail!(OwnershipConflict(
            "Previous reporting mapping conflicts with the current mouse; recovery remains pending."
                .to_owned()
        ));
    }
    journal.clear()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from an MX Master 4 on a Bolt receiver, firmware RBM 27.02.
    #[test]
    fn reports_of_a_real_mouse_become_events() {
        let reports: Vec<String> =
            serde_json::from_str(include_str!("../tests/golden/real_mouse_events.json")).unwrap();
        let mut decoder = Decoder {
            number: 2,
            buttons: 0x0D,
            thumb: Some(0x13),
            selection: Selection {
                controls: vec![82, 83, 86, 195, 196, 416],
                ring_button: Some(416),
                raw_xy: true,
                thumb_wheel: true,
            },
            active: true,
            ..Decoder::default()
        };
        let mut events = Vec::new();
        for report in &reports {
            let bytes: Vec<u8> = (0..report.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&report[at..at + 2], 16).unwrap())
                .collect();
            let notification = Notification {
                number: bytes[1],
                sub_id: bytes[2],
                address: bytes[3],
                data: bytes[4..].to_vec(),
            };
            decoder.decode(&notification, &mut events);
        }
        let mut seen = BTreeSet::new();
        let (mut motion, mut forward, mut backward, mut thumb) = (0, 0, 0, 0);
        for event in &events {
            match event {
                Event::Button {
                    control, pressed, ..
                } => {
                    seen.insert((*control, *pressed));
                }
                Event::Motion { .. } => motion += 1,
                Event::Thumb { rotation, .. } => {
                    thumb += 1;
                    forward += usize::from(*rotation > 0);
                    backward += usize::from(*rotation < 0);
                }
                _ => {}
            }
        }
        for control in [82, 83, 86, 195, 196, 416] {
            assert!(
                seen.contains(&(control, true)) && seen.contains(&(control, false)),
                "{control}"
            );
        }
        assert!(decoder.held.is_empty());
        assert_eq!((motion, thumb, forward, backward), (48, 227, 97, 95));
    }
}

//! Thumb wheel (0x2150) fields and its temporary diversion.

use anyhow::{Result, bail, ensure};
use serde::Serialize;

use crate::{errors::HidppError, features::THUMB_WHEEL, hidpp::Device};

/// Touch and proximity in the second status byte; they change by themselves and are not configuration.
const LIVE_BITS: u8 = 0x06;
/// Diversion in the first status byte.
const DIVERTED: u8 = 0x01;

/// Reporting mode and direction, as the mouse has them now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status(pub [u8; 2]);

impl Status {
    pub fn is_diverted(self) -> bool {
        self.0[0] & DIVERTED != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Info {
    pub feature_index: u8,
    pub native_resolution: u16,
    pub diverted_resolution: u16,
    pub default_direction: i8,
    pub capabilities: u8,
    pub time_unit: u16,
}

pub fn read_status(dev: &mut Device) -> Result<Status> {
    match dev.call(THUMB_WHEEL, 0x10, &[]) {
        Ok(status) => Ok(Status(status)),
        Err(HidppError::NoReply | HidppError::Incomplete | HidppError::Unsupported { .. }) => {
            bail!("No live two-byte thumb reporting reply.")
        }
        Err(error) => Err(error.into()),
    }
}

pub fn read_info(dev: &mut Device) -> Result<Info> {
    let feature_index = match dev.feature(THUMB_WHEEL) {
        Ok(feature) => feature.index,
        Err(HidppError::NoReply | HidppError::Unsupported { .. }) => {
            bail!("This mouse does not expose thumb-wheel notifications.")
        }
        Err(error) => return Err(error.into()),
    };
    let reply: [u8; 8] = match dev.call(THUMB_WHEEL, 0x00, &[]) {
        Err(HidppError::NoReply | HidppError::Incomplete) => {
            bail!("No valid thumb-wheel capability reply.")
        }
        reply => reply?,
    };
    let word = |at: usize| u16::from_be_bytes([reply[at], reply[at + 1]]);
    let info = Info {
        feature_index,
        native_resolution: word(0),
        diverted_resolution: word(2),
        default_direction: if reply[4] == 0 { -1 } else { 1 },
        capabilities: reply[5],
        time_unit: word(6),
    };
    ensure!(
        info.native_resolution != 0 && info.diverted_resolution != 0 && reply[4] <= 1,
        "Thumb-wheel resolutions or direction are invalid."
    );
    Ok(info)
}

/// Turn diversion on or off for exactly this mouse and confirm it with a fresh read.
///
/// Every other bit keeps its current value, not the value from an earlier snapshot.
pub fn write_owned(dev: &mut Device, diverted: bool, identity: &str) -> Result<Status> {
    let before = read_status(dev)?;
    dev.require_identity(Some(identity))?;
    let desired = [before.0[0] & !DIVERTED | u8::from(diverted), before.0[1]];
    if before.is_diverted() != diverted {
        // A lost acknowledgement may already have changed the mouse, so only the read below decides.
        let _ = dev.call::<0>(THUMB_WHEEL, 0x20, &desired);
    }
    let after = read_status(dev)?;
    dev.require_identity(Some(identity))?;
    ensure!(
        after.0[0] == desired[0] && after.0[1] & !LIVE_BITS == desired[1] & !LIVE_BITS,
        "Thumb reporting mutation/restoration was not confirmed; recovery remains pending."
    );
    Ok(after)
}

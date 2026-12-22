//! Private, durable ownership of the listener's two temporary reporting bits.
//!
//! The listener diverts buttons in the mouse itself. The original state is written to a journal
//! before each change, so that after a crash or a lost connection it can be restored on the same
//! unit, by this version or by 0.2.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::config::BUTTON_IDS;
use crate::storage::{self, FileLock};

/// Diversion (1) and raw movement (16): the only bits the listener changes.
pub const OWNED_BITS: u16 = 0x11;
const MAX_BYTES: u64 = 16384;

/// Another program changed the reporting; only the user can decide what to do.
#[derive(Debug)]
pub struct OwnershipConflict(pub String);

impl std::fmt::Display for OwnershipConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for OwnershipConflict {}

/// `unit:`, `serial:` or `demo:` and an ID that is not a placeholder of only zeros or only `f`.
pub fn valid_identity(value: &str) -> bool {
    let Some((kind, id)) = value.split_once(':') else {
        return false;
    };
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    matches!(kind, "unit" | "serial" | "demo")
        && (2..=128).contains(&id.len())
        && id.bytes().next().is_some_and(alphanumeric)
        && id
            .bytes()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'_' | b'-'))
        && !id.bytes().all(|byte| byte == b'0')
        && !id.bytes().all(|byte| byte == b'f')
}

/// `$XDG_STATE_HOME/mx4-linux/reporting`.
pub fn reporting_dir() -> PathBuf {
    storage::state_dir().join("reporting")
}

/// Exclude listener and host changes while a settings profile is applied.
pub fn configuration_lock(stable_id: &str, directory: &Path) -> Result<FileLock> {
    let name = file_name(stable_id)?;
    storage::private_dir(directory)?;
    storage::file_lock(&directory.join(format!("{name}.configuration.lock")), false)
}

/// File names do not show the identity of the mouse.
fn file_name(stable_id: &str) -> Result<String> {
    ensure!(
        valid_identity(stable_id) && !stable_id.starts_with("demo:"),
        "A verified physical mouse identity is required for reporting ownership"
    );
    Ok(sha256_hex(stable_id.as_bytes()))
}

/// The original state of everything the listener touched on one mouse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    version: u8,
    stable_id: String,
    pub controls: Vec<Control>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<Thumb>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    pub cid: u16,
    /// The original flags and mapping.
    pub flags: u16,
    pub mapping: u16,
    /// The owned bits that may have been changed.
    pub touched: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumb {
    pub original: [u8; 2],
    touched: [u8; 2],
}

impl Record {
    fn valid(&self, stable_id: &str) -> bool {
        self.version == if self.thumb.is_some() { 2 } else { 1 }
            && self.stable_id == stable_id
            && self.controls.iter().enumerate().all(|(index, control)| {
                control.valid()
                    && self.controls[..index]
                        .iter()
                        .all(|other| other.cid != control.cid)
            })
            && self.thumb.is_none_or(|thumb| thumb.touched == [1, 0])
    }
}

impl Control {
    fn valid(&self) -> bool {
        BUTTON_IDS.contains(&self.cid)
            && self.mapping != 0
            && self.touched != 0
            && self.touched & !OWNED_BITS == 0
    }
}

/// The journal of one mouse, locked against every other process until this value is dropped.
#[derive(Debug)]
pub struct Ownership {
    stable_id: String,
    path: PathBuf,
    /// The last record, in case the file is deleted or damaged while the buttons are diverted.
    written: RefCell<Option<Record>>,
    _lock: FileLock,
}

impl Ownership {
    pub fn acquire(stable_id: &str, directory: &Path) -> Result<Self> {
        let name = file_name(stable_id)?;
        storage::private_dir(directory)?;
        Ok(Self {
            stable_id: stable_id.to_owned(),
            path: directory.join(format!("{name}.json")),
            written: RefCell::new(None),
            _lock: storage::file_lock(&directory.join(format!("{name}.lock")), false)?,
        })
    }

    pub fn stable_id(&self) -> &str {
        &self.stable_id
    }

    /// The unfinished record, if there is one. A damaged record is an error and stays as it is,
    /// unless this value wrote it and so still knows its content.
    pub fn read(&self) -> Result<Option<Record>> {
        match &*self.written.borrow() {
            Some(record) => Ok(Some(record.clone())),
            None => self.stored(),
        }
    }

    fn stored(&self) -> Result<Option<Record>> {
        let read = || {
            let Some(value) = storage::read_json(&self.path, MAX_BYTES)? else {
                return Ok(None);
            };
            let record = Record::deserialize(&value)?;
            // The comparison refuses unknown fields, an explicit null and lists in place of objects.
            ensure!(
                record.valid(&self.stable_id) && serde_json::to_value(&record)? == value,
                "invalid record"
            );
            Ok(Some(record))
        };
        read().context(
            "Previous reporting record is unreadable or invalid; keep it intact and retry recovery for this mouse.",
        )
    }

    /// Record the original state of a control. Call this before each change of `bit`.
    pub fn touch(&self, cid: u16, flags: u16, mapping: u16, bit: u16) -> Result<()> {
        let mut control = Control {
            cid,
            flags,
            mapping,
            touched: bit,
        };
        ensure!(control.valid(), "Invalid reporting ownership snapshot");
        let mut record = self.read_or_new()?;
        match record.controls.iter_mut().find(|item| item.cid == cid) {
            Some(item) => {
                ensure!(
                    item.flags == flags && item.mapping == mapping,
                    "Original reporting snapshot changed"
                );
                control.touched |= item.touched;
                *item = control;
            }
            None => record.controls.push(control),
        }
        self.write(record)
    }

    /// Record the original state of the thumb wheel. Call this before each change of it.
    pub fn touch_thumb(&self, original: [u8; 2]) -> Result<()> {
        let mut record = self.read_or_new()?;
        ensure!(
            record.thumb.is_none_or(|thumb| thumb.original == original),
            "Original thumb reporting snapshot changed"
        );
        record.version = 2;
        record.thumb = Some(Thumb {
            original,
            touched: [1, 0],
        });
        self.write(record)
    }

    /// Drop a control once the mouse confirmed that it is given back.
    pub fn forget(&self, cid: u16) -> Result<()> {
        let Some(mut record) = self.read()? else {
            return Ok(());
        };
        record.controls.retain(|control| control.cid != cid);
        self.write(record)
    }

    /// A record that is already stored needs no space on a full disk.
    fn write(&self, record: Record) -> Result<()> {
        // Every caller has just read the record, so only a known one can be unreadable here.
        if self.stored().ok().flatten().as_ref() != Some(&record) {
            // The whole directory may have been deleted.
            storage::create_dir(self.path.parent().unwrap_or(Path::new(".")))?;
            storage::atomic_json(&self.path, &record)?;
        }
        self.written.replace(Some(record));
        Ok(())
    }

    /// Store the record again if its file was deleted or damaged, because it outlives this value.
    pub fn keep(&self) -> Result<()> {
        self.read()?.map_or(Ok(()), |record| self.write(record))
    }

    fn read_or_new(&self) -> Result<Record> {
        Ok(self.read()?.unwrap_or_else(|| Record {
            version: 1,
            stable_id: self.stable_id.clone(),
            controls: Vec::new(),
            thumb: None,
        }))
    }

    /// Forget the record, once the mouse confirmed that everything is restored.
    pub fn clear(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(()) => storage::fsync_dir(self.path.parent().unwrap_or(Path::new(".")))?,
        }
        self.written.replace(None);
        Ok(())
    }
}

/// SHA-256 (FIPS 180-4), needed only for the file names that 0.2 chose.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    message.resize((data.len() + 9).next_multiple_of(64) - 8, 0);
    message.extend((data.len() as u64 * 8).to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            w[i] = w[i - 16]
                .wrapping_add(a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3)
                .wrapping_add(w[i - 7])
                .wrapping_add(b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let first = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add(e & f ^ !e & g)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let second = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e, d, c, b, a) = (
                g,
                f,
                e,
                d.wrapping_add(first),
                c,
                b,
                a,
                first.wrapping_add(second),
            );
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *total = total.wrapping_add(value);
        }
    }
    state.map(|word| format!("{word:08x}")).concat()
}

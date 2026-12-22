//! Private files: bounded reads, atomic durable writes and advisory locks.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;

/// `$XDG_CONFIG_HOME/mx4-linux`, by default `~/.config/mx4-linux`.
pub fn config_dir() -> PathBuf {
    base_dir(std::env::var_os("XDG_CONFIG_HOME"), ".config")
}

/// `$XDG_STATE_HOME/mx4-linux`, by default `~/.local/state/mx4-linux`.
pub fn state_dir() -> PathBuf {
    base_dir(std::env::var_os("XDG_STATE_HOME"), ".local/state")
}

/// An empty variable counts as unset (XDG); it must not mean the current directory.
fn base_dir(variable: Option<OsString>, fallback: &str) -> PathBuf {
    variable
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::home_dir()
                .unwrap_or_else(|| "/".into())
                .join(fallback)
        })
        .join("mx4-linux")
}

/// Create a directory with its parents, for this user only. An existing one keeps its mode.
pub fn create_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Create a state directory, or make an existing one private.
pub fn private_dir(path: &Path) -> Result<()> {
    create_dir(path)?;
    ensure!(
        !path.is_symlink(),
        "Private state directory must not be a symbolic link"
    );
    fs::set_permissions(path, Permissions::from_mode(0o700))?;
    Ok(())
}

/// Bounded regular-file read, refusing links and unusual file types. `None` if there is no file.
pub fn read_json(path: &Path, limit: u64) -> Result<Option<Value>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        file.metadata()?.is_file(),
        "Private state must be a regular file"
    );
    let Some(raw) = read_bounded(file, limit)? else {
        bail!("Private state exceeds its size limit");
    };
    Ok(Some(serde_json::from_slice(&raw)?))
}

/// The whole file, or `None` if it is longer than `limit` bytes.
pub fn read_bounded(file: File, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut raw = Vec::new();
    file.take(limit + 1).read_to_end(&mut raw)?;
    Ok((raw.len() as u64 <= limit).then_some(raw))
}

/// Replace a file with compact JSON; see [`atomic_write`].
pub fn atomic_json(path: &Path, document: &impl Serialize) -> Result<()> {
    Ok(atomic_write(path, &serde_json::to_string(document)?)?)
}

/// Replace a file (mode 0600) with `text` and a newline, so that a crash leaves the old or the new
/// content. A symbolic link is itself replaced; see [`link_target`].
pub fn atomic_write(path: &Path, text: &str) -> io::Result<()> {
    let directory = match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    let mut file = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o600))
        .tempfile_in(directory)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    fsync_dir(directory)
}

/// The file to replace or lock, so that a symlinked (dotfiles) document stays linked. This follows
/// links by hand, because the target of a dangling link must work as well.
pub fn link_target(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&target) else {
            break;
        };
        target = match target.parent() {
            Some(parent) => parent.join(next),
            None => next,
        };
    }
    target
}

pub fn fsync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// An exclusive `flock`, held until this value is dropped.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

/// Lock `path`, creating it if needed. Without `blocking`, a lock held elsewhere is an error.
pub fn file_lock(path: &Path, blocking: bool) -> Result<FileLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Private state lock must be a regular file"
    );
    file.set_permissions(Permissions::from_mode(0o600))?;
    if blocking {
        file.lock()?;
    } else {
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("Mouse reporting is already owned by another active listener; stop it first.")
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    Ok(FileLock { _file: file })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_base_directory_counts_as_unset() {
        let home = std::env::home_dir().unwrap_or_else(|| "/".into());
        let fallback = home.join(".config/mx4-linux");
        assert_eq!(base_dir(None, ".config"), fallback);
        assert_eq!(base_dir(Some("".into()), ".config"), fallback);
        assert_eq!(
            base_dir(Some("/x".into()), ".config"),
            Path::new("/x/mx4-linux")
        );
    }
}

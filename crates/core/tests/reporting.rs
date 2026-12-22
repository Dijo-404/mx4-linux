//! Reporting ownership compared with 0.2.1 (tests/golden/reporting.json), and its locks.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use mx4_core::reporting::*;
use serde_json::Value;

const UNIT: &str = "unit:a1b2c3d4";

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/reporting.json")).unwrap()
}

/// The journal's file name is the SHA-256 of the identity.
fn journal(directory: &Path) -> std::path::PathBuf {
    directory.join(golden()["file_names"][UNIT].as_str().unwrap())
}

#[test]
fn identities_match_python() {
    for case in golden()["identities"].as_array().unwrap() {
        let identity = case[0].as_str().unwrap();
        assert_eq!(valid_identity(identity), case[1], "{identity:?}");
    }
}

#[test]
fn only_a_fresh_real_and_expected_unit_is_accepted() {
    let unit = Some([0xA1, 0xB2, 0xC3, 0xD4]);
    assert_eq!(stable_identity(unit).as_deref(), Some(UNIT));
    for placeholder in [None, Some([0; 4]), Some([0xFF; 4])] {
        assert_eq!(stable_identity(placeholder), None);
        assert!(require_identity(placeholder, placeholder, None).is_err());
    }
    assert_eq!(require_identity(unit, unit, None).unwrap(), UNIT);
    assert_eq!(require_identity(unit, unit, Some(UNIT)).unwrap(), UNIT);
    for (known, fresh, expected) in [
        (unit, None, None),
        (unit, Some([0xA1, 0xB2, 0xC3, 0xD5]), None),
        (None, unit, None),
        (unit, unit, Some("unit:d1e2f3a4")),
    ] {
        let error = require_identity(known, fresh, expected).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Mouse identity is unavailable or changed")
        );
    }
}

#[test]
fn only_a_physical_mouse_can_be_owned() {
    let directory = tempfile::tempdir().unwrap();
    for identity in ["demo:mx-master-4", "unit:00000000", "/dev/hidraw3"] {
        assert!(Ownership::acquire(identity, directory.path()).is_err());
        assert!(configuration_lock(identity, directory.path()).is_err());
    }
}

#[test]
fn the_record_is_durable_private_and_locked_once() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("state/reporting");
    let path = journal(&state);
    {
        let owner = Ownership::acquire(UNIT, &state).unwrap();
        assert_eq!(owner.read().unwrap(), None);
        owner.touch(416, 0x104, 416, 1).unwrap();
        let expected = Control {
            cid: 416,
            flags: 0x104,
            mapping: 416,
            touched: 1,
        };
        assert_eq!(owner.read().unwrap().unwrap().controls, [expected]);
        let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&path), mode(&state)), (0o600, 0o700));
        let error = Ownership::acquire(UNIT, &state).unwrap_err();
        assert!(error.to_string().contains("already owned"));
        // Another mouse, and the settings lock of this one, are separate.
        Ownership::acquire("unit:d1e2f3a4", &state).unwrap();
        let configuration = configuration_lock(UNIT, &state).unwrap();
        assert!(configuration_lock(UNIT, &state).is_err());
        drop(configuration);
        configuration_lock(UNIT, &state).unwrap();
    }
    let owner = Ownership::acquire(UNIT, &state).unwrap();
    assert!(owner.read().unwrap().is_some());
    owner.clear().unwrap();
    owner.clear().unwrap();
    assert_eq!(owner.read().unwrap(), None);
}

#[test]
fn files_are_those_of_python() {
    let golden = golden();
    let directory = tempfile::tempdir().unwrap();
    for (identity, name) in golden["file_names"].as_object().unwrap() {
        let owner = Ownership::acquire(identity, directory.path()).unwrap();
        owner.touch(82, 0, 82, 1).unwrap();
        assert!(directory.path().join(name.as_str().unwrap()).exists());
        owner.clear().unwrap();
    }
    let owner = Ownership::acquire(UNIT, directory.path()).unwrap();
    owner.touch(416, 260, 416, 1).unwrap();
    owner.touch(416, 260, 416, 16).unwrap();
    owner.touch(83, 0, 86, 1).unwrap();
    owner.touch_thumb([0, 1]).unwrap();
    let written = fs::read_to_string(journal(directory.path())).unwrap();
    assert_eq!(written, golden["written"].as_str().unwrap());
}

#[test]
fn a_damaged_record_is_neither_adopted_nor_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let path = journal(directory.path());
    let owner = Ownership::acquire(UNIT, directory.path()).unwrap();
    for case in golden()["records"].as_array().unwrap() {
        let raw = case[1].to_string();
        fs::write(&path, &raw).unwrap();
        let valid = case[0].as_bool().unwrap();
        assert_eq!(owner.read().is_ok(), valid, "{raw}");
        if !valid {
            let error = owner.touch(416, 260, 416, 1).unwrap_err().to_string();
            assert!(error.starts_with("Previous reporting record is unreadable"));
            assert!(owner.touch_thumb([0, 1]).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
    }
    fs::write(&path, " ".repeat(16385)).unwrap();
    assert!(owner.read().is_err());
    fs::remove_file(&path).unwrap();
    symlink(directory.path().join("missing"), &path).unwrap();
    assert!(owner.read().is_err());
}

#[test]
fn the_first_snapshot_wins() {
    let directory = tempfile::tempdir().unwrap();
    let owner = Ownership::acquire(UNIT, directory.path()).unwrap();
    owner.touch(416, 0x104, 416, 1).unwrap();
    owner.touch_thumb([0, 1]).unwrap();
    let before = owner.read().unwrap();
    for (cid, flags, mapping, bit, message) in [
        (416, 0x105, 416, 1, "Original reporting snapshot changed"),
        (416, 0x104, 83, 1, "Original reporting snapshot changed"),
        (80, 0, 80, 1, "Invalid reporting ownership snapshot"),
        (83, 0, 0, 1, "Invalid reporting ownership snapshot"),
        (83, 0, 83, 0, "Invalid reporting ownership snapshot"),
        (83, 0, 83, 4, "Invalid reporting ownership snapshot"),
    ] {
        let error = owner.touch(cid, flags, mapping, bit).unwrap_err();
        assert_eq!(error.to_string(), message);
    }
    assert_eq!(
        owner.touch_thumb([1, 1]).unwrap_err().to_string(),
        "Original thumb reporting snapshot changed"
    );
    assert_eq!(owner.read().unwrap(), before);
}

#[test]
fn a_failed_write_keeps_the_previous_record() {
    let directory = tempfile::tempdir().unwrap();
    let owner = Ownership::acquire(UNIT, directory.path()).unwrap();
    owner.touch(416, 0x104, 416, 1).unwrap();
    let before = owner.read().unwrap();
    let permissions = |mode| {
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(mode)).unwrap();
    };
    permissions(0o500);
    // Root ignores the permissions.
    let writable = fs::write(directory.path().join("probe"), "").is_ok();
    let result = owner.touch(416, 0x104, 416, 16);
    permissions(0o700);
    if !writable {
        assert!(result.is_err());
        assert_eq!(owner.read().unwrap(), before);
    }
}

#[test]
fn a_conflict_can_be_told_from_other_errors() {
    let error = anyhow::Error::from(OwnershipConflict("Mapping changed".to_owned()));
    assert_eq!(error.to_string(), "Mapping changed");
    assert!(error.context("later").is::<OwnershipConflict>());
}

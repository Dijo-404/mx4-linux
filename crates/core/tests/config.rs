//! The desktop document compared with 0.2.1 (tests/golden), and its store.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::bail;
use mx4_core::config::*;
use mx4_core::storage::{atomic_json, file_lock, private_dir, read_json};
use serde_json::{Value, json};

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn golden_json(name: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(golden(name)).unwrap()).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

/// `{"$repeat": [text or list, count]}` keeps long values out of the fixture.
fn expand(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(expand).collect(),
        Value::Object(items) => match items.get("$repeat") {
            Some(repeat) => {
                let count = repeat[1].as_u64().unwrap() as usize;
                match &repeat[0] {
                    Value::String(text) => text.repeat(count).into(),
                    items => vec![list(items).clone(); count].concat().into(),
                }
            }
            None => items
                .iter()
                .map(|(key, item)| (key.clone(), expand(item)))
                .collect(),
        },
        other => other.clone(),
    }
}

/// One `[set|del|push, path, value]` change.
fn mutate(document: &mut Value, change: &Value) {
    let path = list(&change[1]);
    let Some((last, parents)) = path.split_last() else {
        *document = expand(&change[2]);
        return;
    };
    let mut parent = document;
    for key in parents {
        parent = match key {
            Value::String(key) => &mut parent[key],
            index => &mut parent[index.as_u64().unwrap() as usize],
        };
    }
    match (change[0].as_str().unwrap(), parent, last) {
        ("set", Value::Object(parent), Value::String(key)) => {
            parent.insert(key.clone(), expand(&change[2]));
        }
        ("set", Value::Array(parent), index) => {
            parent[index.as_u64().unwrap() as usize] = expand(&change[2]);
        }
        ("del", Value::Object(parent), Value::String(key)) => {
            parent.shift_remove(key);
        }
        ("del", Value::Array(parent), index) => {
            parent.remove(index.as_u64().unwrap() as usize);
        }
        ("push", Value::Object(parent), Value::String(key)) => {
            parent[key].as_array_mut().unwrap().push(expand(&change[2]))
        }
        ("push", Value::Array(parent), index) => parent[index.as_u64().unwrap() as usize]
            .as_array_mut()
            .unwrap()
            .push(expand(&change[2])),
        other => panic!("bad fixture: {other:?}"),
    }
}

#[test]
fn mutated_documents_get_the_verdict_and_message_of_python() {
    let fixture = golden_json("config_documents.json");
    let mut wrong = Vec::new();
    for case in list(&fixture["cases"]) {
        let mut document = fixture["bases"][case[0].as_u64().unwrap() as usize].clone();
        for change in list(&case[1]) {
            mutate(&mut document, change);
        }
        let error = match Config::from_value(document.clone()) {
            // Typed and back, nothing is lost or changed.
            Ok(config) if serde_json::to_value(&config).unwrap() != document => json!("lossy"),
            Ok(_) => Value::Null,
            Err(error) => error.to_string().into(),
        };
        if error != case[2] {
            wrong.push(format!("{}\n  rust {error}\n  python {}", case[1], case[2]));
        }
    }
    let total = wrong.len();
    wrong.truncate(20);
    assert!(wrong.is_empty(), "{total} differ:\n{}", wrong.join("\n"));
}

#[test]
fn assignments_change_and_resolve_like_python() {
    let fixture = golden_json("config_assignments.json");
    let document = |value: &Value| {
        let mut value = value.clone();
        value["actions"] = fixture["actions"].clone();
        value
    };
    for case in list(&fixture["cases"]) {
        let original = Config::from_value(document(&case[0])).unwrap();
        let mut config = original.clone();
        let (argument, app_id) = (&case[2], case[3].as_str());
        let result = match case[1].as_str().unwrap() {
            "resolve" => resolve_config(&original, app_id, argument.as_bool().unwrap())
                .map(|new| config = new),
            "assign" => {
                let assignment = match argument[1].as_str() {
                    None => ButtonAssignment::Default,
                    Some("ring") => ButtonAssignment::ShowRing,
                    Some(id) => ButtonAssignment::Action(id.to_owned()),
                };
                let target = if argument[2] == true {
                    AssignmentTarget::Root
                } else {
                    AssignmentTarget::App(app_id)
                };
                let cid = argument[0].as_u64().unwrap() as u16;
                set_button_assignment(&mut config, cid, assignment, target)
            }
            _ => {
                let Step::Local(step) = serde_json::from_value(argument.clone()).unwrap() else {
                    panic!("bad fixture");
                };
                apply_local_assignment(&mut config, &step, app_id)
            }
        };
        match result {
            Ok(()) => {
                let changed = serde_json::to_value(&config).unwrap();
                assert_eq!(changed, document(&case[4]), "{case}");
            }
            Err(error) => {
                assert_eq!(error.to_string(), case[4], "{case}");
                assert_eq!(config, original, "a failure must not change the document");
            }
        }
    }
}

#[test]
fn names_quoting_and_command_lines_match_python() {
    let fixture = golden_json("config_text.json");
    for (key, expected) in fixture["keys"].as_object().unwrap() {
        match key_codes(&[key]) {
            Ok(codes) => assert_eq!(json!(codes), json!([expected]), "{key}"),
            Err(error) => assert_eq!(error.to_string(), *expected, "{key}"),
        }
    }
    for case in list(&fixture["split"]) {
        match split_command(case[0].as_str().unwrap()) {
            Ok(words) => assert_eq!(json!(words), case[1], "{case}"),
            Err(error) => assert_eq!(error.to_string(), case[1], "{case}"),
        }
    }
    for case in list(&fixture["repr"]) {
        assert_eq!(quoted(case[0].as_str().unwrap()), case[1], "{case}");
    }
}

#[test]
fn a_document_saved_by_python_is_written_back_byte_for_byte() {
    let directory = tempfile::tempdir().unwrap();
    let config = DesktopConfigStore::new(golden("config_saved.json"))
        .read()
        .unwrap();
    let store = DesktopConfigStore::new(directory.path().join("new/desktop.json"));
    store.save(&config).unwrap();
    let (saved, python) = (fs::read(&store.path), fs::read(golden("config_saved.json")));
    assert_eq!(saved.unwrap(), python.unwrap());
    assert_eq!(store.read().unwrap(), config);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&store.path), 0o600);
    assert_eq!(mode(store.path.parent().unwrap()), 0o700);
    assert_eq!(
        names(store.path.parent().unwrap()),
        ["desktop.json", "desktop.json.lock"]
    );
}

fn names(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn defaults_are_valid_and_a_missing_file_is_not_created() {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    let config = store.read().unwrap();
    validate_config(&config).unwrap();
    assert_eq!(config, default_config());
    assert_eq!(config.ring.len(), 8);
    assert!(names(directory.path()).is_empty());
    assert_eq!(resolve_config(&config, None, false).unwrap(), config);
    assert_eq!((config.motion_gain(), config.deadzone()), (0.45, 24.0));
    assert!(config.haptic_event(HapticSource::Hover) && !config.haptic_event(HapticSource::Open));
}

#[test]
fn step_queries_cover_every_branch() {
    let config = DesktopConfigStore::new(golden("config_saved.json"))
        .read()
        .unwrap();
    let lists = |id: &str| config.actions[id].step_lists().count();
    assert_eq!((lists("copy"), lists("volume"), lists("toggle")), (1, 3, 3));
    let references = |id: &str| config.actions[id].profile_references();
    assert_eq!(references("toggle"), ["general"].into());
    assert_eq!(references("every"), ["editor"].into());
    assert!(references("copy").is_empty());
    for step in config.actions["every"].steps.iter() {
        let expected = matches!(step.kind(), "shortcut" | "text" | "date" | "pointer");
        assert_eq!(steps_send_input(std::slice::from_ref(step)), expected);
        assert_eq!(serde_json::to_value(step).unwrap()["type"], step.kind());
    }
}

#[test]
fn a_failed_save_or_change_keeps_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    store.save(&default_config()).unwrap();
    let original = fs::read(&store.path).unwrap();
    let mut invalid = default_config();
    invalid.ring.clear();
    let error = |result: anyhow::Result<Config>| result.unwrap_err().to_string();
    assert!(
        store
            .save(&invalid)
            .unwrap_err()
            .to_string()
            .contains("exactly eight")
    );
    let result = store.update(|config| {
        config.ring.clear();
        Ok(())
    });
    assert!(error(result).contains("exactly eight"));
    assert_eq!(error(store.update(|_| bail!("no change"))), "no change");
    assert_eq!(fs::read(&store.path).unwrap(), original);

    // Replacing a directory fails after the temporary file was written.
    let blocked = DesktopConfigStore::new(directory.path().join("blocked"));
    fs::create_dir(&blocked.path).unwrap();
    let message = blocked.save(&default_config()).unwrap_err().to_string();
    assert!(message.starts_with("Cannot save "), "{message}");
    assert_eq!(
        names(directory.path()),
        [
            "blocked",
            "blocked.lock",
            "desktop.json",
            "desktop.json.lock"
        ]
    );
}

/// Indentation makes this valid document larger than the limit of `read`.
#[test]
fn a_large_document_can_be_read_again() {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    let mut config = default_config();
    let mut action = config.actions["copy"].clone();
    let argv = vec!["a".to_owned(); 64];
    action.steps = vec![Step::Command { argv }; MAX_STEPS];
    for index in 0..40 {
        config
            .actions
            .insert(format!("large-{index}"), action.clone());
    }
    assert!(serde_json::to_string_pretty(&config).unwrap().len() as u64 > MAX_CONFIG_BYTES);
    store.save(&config).unwrap();
    assert_eq!(store.read().unwrap(), config);
    assert_eq!(store.update(|_| Ok(())).unwrap(), config);
    assert_eq!(store.read().unwrap(), config);
}

#[test]
fn an_unreadable_document_is_reported_and_never_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    let large = " ".repeat(MAX_CONFIG_BYTES as usize + 1);
    for (contents, reason) in [
        ("broken", "expected value"),
        ("[]", "document requires"),
        ("{}", "document requires"),
        ("{\"version\":9}", "document requires"),
        (large.as_str(), "Desktop configuration exceeds 1 MiB."),
    ] {
        fs::write(&store.path, contents).unwrap();
        for result in [store.read(), store.update(|_| Ok(()))] {
            let message = result.unwrap_err().to_string();
            assert!(
                message.starts_with("Cannot read ") && message.contains(reason),
                "{message}"
            );
        }
        assert_eq!(fs::read_to_string(&store.path).unwrap(), contents);
    }
}

#[test]
fn a_symlinked_document_stays_linked_even_before_its_target_exists() {
    let directory = tempfile::tempdir().unwrap();
    let dotfiles = directory.path().join("dotfiles");
    fs::create_dir(&dotfiles).unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    symlink("dotfiles/desktop.json", &store.path).unwrap();
    let lock = directory.path().join("desktop.json.lock");
    symlink("dotfiles/desktop.json.lock", &lock).unwrap();
    for scale in [120, 130] {
        let change = |config: &mut Config| {
            config.ring_scale = Some(scale);
            Ok(())
        };
        store.update(change).unwrap();
        assert!(store.path.is_symlink() && lock.is_symlink());
        assert!(dotfiles.join("desktop.json.lock").is_file());
        let target = DesktopConfigStore::new(dotfiles.join("desktop.json"));
        assert_eq!(target.read().unwrap().ring_scale, Some(scale));
    }
}

#[test]
fn concurrent_changes_are_both_kept() {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    store.save(&default_config()).unwrap();
    let (entered, is_entered) = mpsc::channel();
    let first = store.clone();
    let appearance = thread::spawn(move || {
        first.update(|config| {
            entered.send(()).unwrap();
            thread::sleep(Duration::from_millis(50));
            config.appearance = Some(Appearance::Light);
            Ok(())
        })
    });
    is_entered.recv().unwrap();
    let latest = store
        .update(|config| {
            config.button_bindings.insert(83, "copy".to_owned());
            Ok(())
        })
        .unwrap();
    appearance.join().unwrap().unwrap();
    assert_eq!(latest.appearance, Some(Appearance::Light));
    assert_eq!(latest.button_bindings[&83], "copy");
    assert_eq!(store.read().unwrap(), latest);
}

#[test]
fn private_files_are_bounded_regular_and_locked_once() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("a/state");
    private_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    private_dir(&state).unwrap();
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let path = state.join("record.json");
    let error = |limit| read_json(&path, limit).unwrap_err().to_string();
    assert_eq!(read_json(&path, 9).unwrap(), None);
    atomic_json(&path, &json!({"a": [1, 2]})).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":[1,2]}\n");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(read_json(&path, 12).unwrap(), Some(json!({"a": [1, 2]})));
    assert_eq!(error(11), "Private state exceeds its size limit");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(error(12), "Private state must be a regular file");

    let link = directory.path().join("link");
    symlink(&state, &link).unwrap();
    assert!(
        private_dir(&link)
            .unwrap_err()
            .to_string()
            .contains("symbolic link")
    );
    symlink(golden("config_saved.json"), state.join("linked.json")).unwrap();
    assert!(read_json(&state.join("linked.json"), 1 << 20).is_err());

    let lock = state.join("record.lock");
    let held = file_lock(&lock, false).unwrap();
    assert_eq!(
        file_lock(&lock, false).unwrap_err().to_string(),
        "Mouse reporting is already owned by another active listener; stop it first."
    );
    drop(held);
    file_lock(&lock, true).unwrap();
    assert!(file_lock(&state.join("linked.json"), true).is_err());
}

//! The commands about actions and profiles. `cli.rs` parses the command line, serves the hardware
//! commands itself and calls these; the text on stdout and stderr and the exit codes are 0.2's.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use mx4_core::config::{Config, DesktopConfigStore, MAX_CONFIG_BYTES};
use mx4_core::execute::{Executor, ToggleState};
use mx4_core::profiles::ProfileStore;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, Device};

/// `actions list`: action IDs with their labels and step counts.
pub fn list_actions(store: &DesktopConfigStore) -> Result<Value> {
    let actions = store.read()?.actions;
    let actions = actions.into_iter().map(|(id, action)| {
        let summary = json!({"label": action.label, "steps": action.steps.len()});
        (id, summary)
    });
    Ok(actions.collect::<Map<_, _>>().into())
}

/// `actions show [ID]`.
pub fn show_action(store: &DesktopConfigStore, id: Option<&str>) -> Result<Value> {
    let config = store.read()?;
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return Ok(serde_json::to_value(config)?);
    };
    let action = config.actions.get(id);
    let action = action.with_context(|| format!("Unknown action: {id}"))?;
    Ok(serde_json::to_value(action)?)
}

/// `actions run ID [--dry-run]`: no controller, so local steps are refused.
pub fn run_action(
    store: &DesktopConfigStore,
    executor: &Executor,
    id: &str,
    dry_run: bool,
) -> Result<Value> {
    let toggles = ToggleState::default();
    let selection = toggles.select(&store.read()?, id, None, None)?;
    let outcome = if dry_run {
        selection.preview()?
    } else {
        executor.execute(&selection, &toggles, &|_| false, None)?
    };
    Ok(serde_json::to_value(outcome)?)
}

/// `actions validate PATH` and, with `import`, `actions import PATH`.
pub fn check_actions(store: &DesktopConfigStore, path: &Path, import: bool) -> Result<Value> {
    let cannot_read = |error| anyhow!("Cannot read {}: {error}", path.display());
    let size = fs::metadata(path).map_err(cannot_read)?.len();
    ensure!(
        size <= MAX_CONFIG_BYTES,
        "Desktop configuration exceeds 1 MiB."
    );
    let config = Config::from_json(&fs::read(path).map_err(cannot_read)?)?;
    if import {
        store.save(&config)?;
    }
    let command = if import { "import" } else { "validate" };
    Ok(json!({"ok": true, command: path.display().to_string()}))
}

/// `profile list`.
pub fn list_profiles(store: &ProfileStore) -> Result<Value> {
    Ok(serde_json::to_value(store.read()?)?)
}

/// `profile save NAME [--device ID]`.
pub fn save_profile(
    store: &ProfileStore,
    backend: &Backend,
    name: Option<&str>,
    device: Option<&str>,
) -> Result<Value> {
    let name = required(name)?;
    store.save(name, &select_device(backend, device)?.unit)?;
    Ok(json!({"saved": name, "path": store.path.display().to_string()}))
}

/// `profile apply NAME [--device ID]`.
pub fn apply_profile(
    store: &ProfileStore,
    backend: &Backend,
    name: Option<&str>,
    device: Option<&str>,
) -> Result<Value> {
    let name = required(name)?;
    let device = select_device(backend, device)?;
    let mut profiles = store.read()?;
    let profile = profiles.swap_remove(name);
    let profile = profile.with_context(|| format!("Unknown profile: {name}"))?;
    let changes = backend.apply_profile(&device.unit, &profile, &|| false)?;
    Ok(json!({"applied": name, "changes": changes}))
}

fn required(name: Option<&str>) -> Result<&str> {
    name.filter(|name| !name.is_empty())
        .context("A profile name is required.")
}

/// The awake mouse with this ID, or the only one.
fn select_device(backend: &Backend, id: Option<&str>) -> Result<Device> {
    let id = id.filter(|id| !id.is_empty());
    let devices = backend.scan()?.devices.into_iter();
    let mut devices =
        devices.filter(|device| device.unit.online && id.is_none_or(|id| device.unit.id == id));
    match (devices.next(), devices.next()) {
        (Some(device), None) => Ok(device),
        _ => Err(anyhow!(
            "Select one online MX Master 4 using --device ID from `mx4-linux devices --json`."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mx4_core::config::{LocalStep, Step, default_config};
    use mx4_core::niri::Niri;
    use mx4_core::profiles::RememberedSettingsStore;
    use tempfile::TempDir;

    fn stores() -> (TempDir, DesktopConfigStore, ProfileStore, Backend) {
        let directory = tempfile::tempdir().unwrap();
        let file = |name: &str| directory.path().join(name);
        let remembered = RememberedSettingsStore::new(file("remembered.json"));
        let desktop = DesktopConfigStore::new(file("desktop.json"));
        let profiles = ProfileStore::new(file("profiles.json"));
        let backend = Backend::demo(remembered, file("reporting"));
        (directory, desktop, profiles, backend)
    }

    /// It must not launch anything, and there is no niri.
    fn executor() -> Executor {
        let mut executor = Executor::new(|id| panic!("launched {id}"));
        executor.niri = Niri::at("/nonexistent/niri.sock");
        executor
    }

    fn message(result: Result<Value>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn actions_are_listed_shown_and_only_previewed() {
        let (_directory, store, ..) = stores();
        let mut config = default_config();
        let steps = &mut config.actions["copy"].steps;
        *steps = vec![
            Step::Application {
                desktop_id: "browser.desktop".to_owned(),
            },
            Step::Local(LocalStep::Bell),
        ];
        store.save(&config).unwrap();
        let label = config.actions["copy"].label.clone();
        let listed = list_actions(&store).unwrap();
        assert_eq!(listed["copy"], json!({"label": label, "steps": 2}));
        assert_eq!(listed.as_object().unwrap().len(), config.actions.len());
        assert_eq!(show_action(&store, None).unwrap()["version"], 1);
        assert_eq!(show_action(&store, Some("copy")).unwrap()["label"], label);
        assert_eq!(
            message(show_action(&store, Some("missing"))),
            "Unknown action: missing"
        );
        let outcome = run_action(&store, &executor(), "copy", true).unwrap();
        assert_eq!(
            (&outcome["dry_run"], &outcome["completed"]),
            (&json!(true), &json!(0))
        );
        // Without the running application its own steps fail before any other has an effect.
        let error = message(run_action(&store, &executor(), "copy", false));
        assert!(error.contains("require the native controller"), "{error}");
    }

    #[test]
    fn an_action_runs_and_reports_its_steps() {
        let (_directory, store, ..) = stores();
        let mut config = default_config();
        config.actions["copy"].steps = vec![Step::Delay { milliseconds: 1 }];
        store.save(&config).unwrap();
        let outcome = run_action(&store, &executor(), "copy", false).unwrap();
        assert_eq!(outcome["completed"], 1);
        assert_eq!(outcome["steps"], json!([{"type": "delay"}]));
        assert!(run_action(&store, &executor(), "missing", false).is_err());
    }

    #[test]
    fn only_a_valid_document_is_imported() {
        let (directory, store, ..) = stores();
        store.save(&default_config()).unwrap();
        let before = fs::read(&store.path).unwrap();
        let path = directory.path().join("new.json");
        for (content, expected) in [
            (
                br#"{"version":9}"#.to_vec(),
                "Invalid desktop configuration",
            ),
            (vec![b' '; (1 << 20) + 1], "exceeds 1 MiB"),
        ] {
            fs::write(&path, content).unwrap();
            for import in [true, false] {
                let error = message(check_actions(&store, &path, import));
                assert!(error.contains(expected), "{error}");
            }
        }
        let mut config = default_config();
        config.actions["copy"].label = "Imported".to_owned();
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let text = path.to_str().unwrap();
        assert_eq!(
            check_actions(&store, &path, false).unwrap(),
            json!({"ok": true, "validate": text})
        );
        assert_eq!(fs::read(&store.path).unwrap(), before);
        assert_eq!(
            check_actions(&store, &path, true).unwrap(),
            json!({"ok": true, "import": text})
        );
        assert_eq!(store.read().unwrap(), config);
        let missing = message(check_actions(&store, Path::new("/nonexistent.json"), true));
        assert!(missing.contains("/nonexistent.json"));
    }

    #[test]
    fn profiles_are_saved_and_applied_by_name() {
        let (_directory, _, store, backend) = stores();
        let unit = backend.scan().unwrap().devices.remove(0).unit;
        assert_eq!(
            save_profile(&store, &backend, Some("Work"), None).unwrap(),
            json!({"saved": "Work", "path": store.path.to_str().unwrap()})
        );
        assert_eq!(
            list_profiles(&store).unwrap()["Work"]["settings"]["dpi"],
            1000
        );
        backend.write(&unit, "dpi", &json!(1600), None).unwrap();
        let applied = apply_profile(&store, &backend, Some("Work"), Some("demo")).unwrap();
        assert_eq!(applied["applied"], "Work");
        assert!(applied["changes"].as_u64().unwrap() > 0);
        assert_eq!(
            backend.scan().unwrap().devices[0]
                .setting("dpi")
                .unwrap()
                .value,
            1000
        );
        for (name, device, expected) in [
            (Some("Missing"), None, "Unknown profile: Missing"),
            (None, None, "A profile name is required."),
            (Some("Work"), Some("other"), "Select one online MX Master 4"),
        ] {
            let error = message(apply_profile(&store, &backend, name, device));
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn a_mouse_is_chosen_only_if_it_is_unambiguous() {
        let (_directory, _, _, backend) = stores();
        let mut first = backend.request(json!({"op": "scan"})).unwrap()["devices"][0].take();
        let mut second = first.clone();
        let mut asleep = first.clone();
        first["id"] = "a".into();
        second["id"] = "b".into();
        asleep["id"] = "c".into();
        asleep["online"] = false.into();
        let scan = json!({"devices": [first, second, asleep]});
        let backend = backend.scripted(move |_| Ok(scan.clone()));
        assert!(select_device(&backend, None).is_err());
        assert_eq!(select_device(&backend, Some("b")).unwrap().unit.id, "b");
        assert!(select_device(&backend, Some("c")).is_err());
    }
}

//! Desktop entries of a private directory. Alone in its program, because GIO reads the
//! environment once.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use mx4_linux::applications::{installed, launch};

fn entry(directory: &Path, file: &str, lines: &str) {
    let text = format!("[Desktop Entry]\nType=Application\n{lines}\n");
    fs::write(directory.join(file), text).unwrap();
}

#[test]
fn launchers_are_listed_without_running_them_and_run_by_their_exact_id() {
    let data = tempfile::tempdir().unwrap();
    // SAFETY: the only test of this program, before anything else could read the environment.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", data.path());
        std::env::set_var("XDG_DATA_DIRS", data.path());
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    }
    for id in [
        "",
        ".desktop",
        "firefox",
        "/tmp/app.desktop",
        "../app.desktop",
        "bad\n.desktop",
    ] {
        let error = launch(id).unwrap_err().to_string();
        assert_eq!(error, "Choose a valid installed application.", "{id:?}");
    }
    let directory = data.path().join("applications");
    fs::create_dir(&directory).unwrap();
    let started = data.path().join("a file; with 'quotes'");
    let exec = format!("Exec=touch \"{}\" %U", started.display());
    entry(
        &directory,
        "dev.zed.Zed.desktop",
        &format!("Name=zed\n{exec}"),
    );
    entry(
        &directory,
        "browser.desktop",
        "Name=Browser\nComment=Reads the web\nIcon=web\nExec=true",
    );
    entry(
        &directory,
        "hidden.desktop",
        "Name=Hidden\nNoDisplay=true\nExec=true",
    );
    entry(
        &directory,
        "removed.desktop",
        "Name=Removed\nHidden=true\nExec=true",
    );
    entry(
        &directory,
        "broken.desktop",
        "Name=Alpha\nExec=/nonexistent/program",
    );

    let applications = installed();
    let listed: Vec<_> = applications
        .iter()
        .map(|item| {
            (
                item.name.as_str(),
                item.desktop_id.as_str(),
                item.description.as_str(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("Browser", "browser.desktop", "Reads the web"),
            ("zed", "dev.zed.Zed.desktop", ""),
        ]
    );
    assert!(applications[0].icon.is_some() && applications[1].icon.is_none());
    assert!(!started.exists());

    launch("dev.zed.Zed.desktop").unwrap();
    let begun = Instant::now();
    while !started.exists() {
        assert!(begun.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    for missing in ["removed.desktop", "org.example.Missing.desktop"] {
        let error = launch(missing).unwrap_err().to_string();
        assert!(error.contains("no longer installed") && error.contains("Smart Actions"));
    }
}

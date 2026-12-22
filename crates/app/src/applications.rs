//! Installed desktop applications, discovered read-only and launched on demand.
//!
//! GIO handles the desktop entries: it understands Flatpak, field codes, DBus activation and
//! terminal applications without reparsing an Exec command.

#![allow(dead_code, unused_variables, reason = "skeleton")]

use anyhow::Result;
use gtk::gio;

#[derive(Clone, Debug)]
pub struct Application {
    pub desktop_id: String,
    pub name: String,
    pub description: String,
    pub icon: Option<gio::Icon>,
}

/// Visible launchers sorted by name, never running them. `gio::AppInfo::all` includes hidden ones.
pub fn installed() -> Vec<Application> {
    todo!("agent runtime: port installed_applications")
}

/// Launch exactly the installed entry that a saved application step names. Runs on the action
/// worker's thread.
pub fn launch(desktop_id: &str) -> Result<()> {
    todo!("agent runtime: port launch_application")
}

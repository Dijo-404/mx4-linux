//! The commands about actions and profiles. `cli.rs` parses the command line, serves the hardware
//! commands itself and calls these; the text on stdout and stderr and the exit codes are 0.2's.

#![allow(dead_code, unused_variables, reason = "skeleton")]

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

/// `actions list`: action IDs with their labels and step counts.
pub fn list_actions() -> Result<Value> {
    todo!("agent runtime")
}

/// `actions show [ID]`.
pub fn show_action(id: Option<&str>) -> Result<Value> {
    todo!("agent runtime")
}

/// `actions run ID [--dry-run]`: no controller, so local steps are refused.
pub fn run_action(id: &str, dry_run: bool) -> Result<Value> {
    todo!("agent runtime")
}

/// `actions validate PATH` and, with `import`, `actions import PATH`.
pub fn check_actions(path: &Path, import: bool) -> Result<Value> {
    todo!("agent runtime")
}

/// `profile list`.
pub fn list_profiles() -> Result<Value> {
    todo!("agent runtime")
}

/// `profile save NAME [--device ID]`.
pub fn save_profile(name: Option<&str>, device: Option<&str>) -> Result<Value> {
    todo!("agent runtime")
}

/// `profile apply NAME [--device ID]`.
pub fn apply_profile(name: Option<&str>, device: Option<&str>) -> Result<Value> {
    todo!("agent runtime")
}

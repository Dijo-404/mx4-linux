//! MX4 Linux: GTK window, Actions Ring, editor and command line.

// `eprintln!` panics when nobody reads stderr, and a panic in a GLib callback aborts the process.
#![cfg_attr(not(test), warn(clippy::print_stderr))]

use std::io::Write as _;

pub mod application;
pub mod applications;
pub mod assets;
pub mod backend;
pub mod background;
pub mod cli;
pub mod controller;
pub mod desktop_cli;
pub mod device_process;
pub mod editor;
pub mod model_renderer;
pub mod mouse_view;
pub mod preference;
pub mod ring;
pub mod ring_icons;
pub mod ring_position;
pub mod ring_preview;
pub mod route;
pub mod session;
pub mod setup;
pub mod shell;
#[cfg(test)]
mod testing;
pub mod timer;
pub mod utility_windows;
pub mod wheel;
pub mod widgets;
pub mod window;

/// Marks a function that other modules already call and that does nothing useful yet, so that each
/// module can be ported and tried on its own. The port is complete when this can be deleted.
pub(crate) fn not_ported(function: &str) {
    let _ = writeln!(std::io::stderr(), "not ported: {function}");
}

//! MX4 Linux: GTK window, Actions Ring, editor and command line.

// `eprintln!` panics when nobody reads stderr, and a panic in a GLib callback aborts the process.
#![cfg_attr(not(test), warn(clippy::print_stderr))]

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
#[cfg(test)]
mod end_to_end;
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
pub mod widgets;
pub mod window;

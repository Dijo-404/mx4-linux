#![cfg_attr(
    not(test),
    warn(
        clippy::print_stderr,
        reason = "it panics when stderr is closed, which aborts a GLib callback"
    )
)]

mod application;
pub mod applications;
mod assets;
mod backend;
mod background;
pub mod cli;
pub mod controller;
mod desktop_cli;
pub mod device_process;
mod editor;
#[cfg(test)]
mod end_to_end;
mod model_renderer;
mod mouse_view;
mod preference;
mod ring;
mod ring_icons;
mod ring_position;
mod ring_preview;
pub mod route;
mod session;
pub mod setup;
mod setup_cli;
mod shell;
#[cfg(test)]
mod testing;
mod timer;
mod utility_windows;
mod widgets;
pub mod window;

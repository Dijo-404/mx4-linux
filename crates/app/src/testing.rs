//! Helpers for unit tests of this crate.

use gtk::glib;

/// Run a test on a main loop of its own, so that tests stay parallel and need no display.
pub fn main_loop(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| test(&context))
        .expect("a new main context has no other owner");
}

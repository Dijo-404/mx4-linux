//! The pages without a mouse: application settings, configuration files and the guide.

use gtk::glib;
use mx4_core::config::Config;

use super::Shell;

/// A switch or choice that follows the saved document.
pub(super) struct PreferenceRow {
    pub widget: gtk::Widget,
    /// Blocked while a saved value is shown.
    pub handler: glib::SignalHandlerId,
    pub show: Box<dyn Fn(&Config)>,
}

impl Shell {
    pub(super) fn build_application(&self) {
        todo!("agent shell: build_application")
    }

    pub(super) fn build_configuration(&self) {
        todo!("agent shell: build_configuration")
    }

    pub(super) fn build_guide(&self) {
        todo!("agent shell: build_guide")
    }
}

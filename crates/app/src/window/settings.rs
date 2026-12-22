//! The controls of the mouse's own settings and the change of one setting.

use gtk::glib;
use mx4_core::profiles::Setting;
use serde_json::Value;

use super::Window;

/// The setting, and the button for a button mapping.
pub(super) type Key = (String, Option<u16>);

/// A control that shows a confirmed value.
pub(super) struct SettingWidget {
    pub widget: gtk::Widget,
    /// Its change handler, blocked while a confirmed value is shown.
    pub handler: Option<glib::SignalHandlerId>,
    pub show: Box<dyn Fn(&Value)>,
    /// The editor of a range, which can hold a draft.
    pub draft: Option<gtk::SpinButton>,
}

impl Window {
    /// Add the control for a setting to a group. For button mappings it adds the listed keys.
    pub fn add_setting(&self, group: &adw::PreferencesGroup, setting: &Setting) {
        crate::not_ported("Window::add_setting");
    }

    /// Write a value to the mouse and show what it confirms. A button mapping first clears the
    /// local assignment of that button and pauses the listener.
    pub fn change(&self, setting: &Setting, value: Value, key: Option<u16>) {
        crate::not_ported("Window::change");
    }

    /// Show the present value in its control without triggering a change.
    pub(super) fn sync_setting(&self, name: &str, key: Option<u16>) {
        todo!("agent window: sync_setting")
    }

    /// Whether a range control holds an unsaved or half-typed value.
    pub(super) fn range_draft(&self) -> bool {
        todo!("agent window: _range_draft")
    }
}

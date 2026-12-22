//! Saving in the background and closing with unsaved changes.

use super::Editor;

impl Editor {
    pub(super) fn save(&self) {
        todo!("agent editor: _save, _save_finished")
    }

    /// Keep the window open while saving, and ask about unsaved changes.
    pub(super) fn close_requested(&self) -> gtk::glib::Propagation {
        todo!("agent editor: _close_requested")
    }
}

//! An inline, searchable list of installed applications. Choosing one only changes the draft.

use crate::applications::Application;

/// SKELETON: the agent adds the search entry and the list.
pub(super) struct ApplicationPicker {
    pub widget: gtk::Box,
}

impl ApplicationPicker {
    pub fn new(chosen: impl Fn(&Application) + 'static, cancelled: impl Fn() + 'static) -> Self {
        todo!("agent editor: ApplicationPicker")
    }
}

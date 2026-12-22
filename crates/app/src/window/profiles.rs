//! The page of saved mouse profiles.

use super::Window;

impl Window {
    /// Rebuild the page for the shown mouse.
    pub(super) fn add_profiles(&self) {
        crate::widgets::clear(&self.shell.profile_controls);
        crate::not_ported("Window::add_profiles");
    }
}

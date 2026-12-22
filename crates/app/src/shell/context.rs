//! Choosing the application whose assignments are shown: a bar below the header when narrow, and
//! a group in the header otherwise.

use super::Shell;

/// SKELETON: the agent adds both dropdowns, their revealers and the profile label.
#[derive(Default)]
pub(super) struct ContextBar {}

impl Shell {
    /// Offer the applications that have an active profile, and name the profile in use.
    pub fn update_context(&self) {
        crate::not_ported("Shell::update_context");
    }

    /// Contexts apply only while an awake mouse is on the screen.
    pub(super) fn sync_context_reveal(&self) {
        todo!("agent shell: sync_context_reveal")
    }
}

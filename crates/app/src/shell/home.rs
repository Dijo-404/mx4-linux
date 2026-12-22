//! The home page: the mouse's card, the integration switch and the ways into the settings.

use crate::backend::Scan;

use super::Shell;

/// Its widgets that change later.
///
/// SKELETON: the agent adds name, battery, connection and integration labels, the picture, the
/// device chooser, the integration status and its toggle.
#[derive(Default)]
pub(super) struct Home {}

impl Shell {
    /// Follow the shown mouse and the state of the integration.
    pub fn update_home(&self) {
        crate::not_ported("Shell::update_home");
    }

    /// Offer the mice of a scan, if there are several.
    pub fn update_devices(&self, scan: &Scan) {
        crate::not_ported("Shell::update_devices");
    }

    /// The labels on the home card and in the workspace, with a new battery reading.
    pub fn update_battery(&self) {
        crate::not_ported("Shell::update_battery");
    }
}

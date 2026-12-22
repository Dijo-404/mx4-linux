//! The page in place of the workspace while there is no awake mouse.

use super::Shell;

/// Why there is nothing to configure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disconnected {
    Missing,
    /// The device node may not be opened.
    Denied,
    Offline,
}

/// SKELETON: the agent adds its picture and the box that turns when the window is narrow.
pub(super) struct ConnectPage {}

impl Shell {
    /// Put the page into `controls`. `diagnostics` appear under Details.
    pub fn build_connect_page(&self, reason: Disconnected, diagnostics: &str) {
        crate::not_ported("Shell::build_connect_page");
        self.connect.replace(Some(ConnectPage {}));
    }
}

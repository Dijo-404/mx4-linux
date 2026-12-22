//! Quiet reads: the battery, changes made on the mouse, and settings lost while it slept.

use super::Window;

impl Window {
    /// The listener outlives a sleep or a power cycle: reapply remembered settings the mouse lost.
    pub(super) fn check_after_wake(&self) {
        todo!("agent window: replay_after_wake, _check_remembered")
    }

    /// Replaying pauses the buttons and rebuilds the page, so it waits for jobs, actions and
    /// drafts.
    fn replay_blocked(&self) -> bool {
        todo!("agent window: _replay_blocked")
    }

    /// Every 30 seconds, without disabling the controls or replacing the last notice.
    pub(super) fn refresh_battery(&self) {
        todo!("agent window: refresh_battery")
    }

    /// When the window gets the focus: show changes made on the mouse, by the command line or by
    /// another computer, without a rebuild.
    pub(super) fn resync_settings(&self) {
        todo!("agent window: resync_settings")
    }
}

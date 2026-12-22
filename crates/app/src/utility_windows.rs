//! The windows of the local steps: Stopwatch and Tap Tempo, and the system bell.

#![allow(dead_code, unused_variables, reason = "skeleton")]

use anyhow::Result;
use mx4_core::config::LocalStep;

/// Hiding a stopwatch pauses it and stops its timer. The models are in `mx4_core::utilities`.
pub struct UtilityWindows {
    parent: gtk::Window,
}

impl UtilityWindows {
    pub fn new(parent: &gtk::Window) -> Self {
        Self {
            parent: parent.clone(),
        }
    }

    /// Open the window of the step, or ask the display for a bell, which it may suppress.
    pub fn show(&self, step: &LocalStep) -> Result<()> {
        todo!("agent runtime: port UtilityWindows")
    }

    pub fn close(&self) {
        crate::not_ported("UtilityWindows::close");
    }
}

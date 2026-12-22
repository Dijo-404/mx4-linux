//! The device page of an awake mouse: sidebar, artwork with callouts, and the inspectors.

use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;

use crate::mouse_view::{Callout, MouseView};
use crate::route::Target;

use super::Shell;

/// The widgets of one build. Dropping it stops the artwork.
///
/// SKELETON: the agent adds the split view, the sidebar, navigation, inspector stack and title,
/// the battery chip, the local bindings, the force presets and the feedback preferences.
pub(super) struct Workspace {
    pub art: MouseView,
    /// The inspector body of every control that this mouse has.
    pub targets: HashMap<Target, gtk::Box>,
}

impl Workspace {
    pub fn has(&self, target: Target) -> bool {
        self.targets.contains_key(&target)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.art.dispose_art();
    }
}

impl Shell {
    /// Build the page of the shown mouse into `controls`. The artwork keeps its present pose.
    pub fn build_workspace(&self) {
        // SKELETON: the artwork without callouts.
        let window = self.window.clone();
        let art = MouseView::new(move |key| {
            if let (Some(window), Some(target)) = (window.upgrade(), Target::from_key(key)) {
                window.select_target(target);
            }
        });
        self.controls.append(&art);
        self.workspace.replace(Some(Rc::new(Workspace {
            art,
            targets: HashMap::new(),
        })));
    }

    /// Forget the workspace. The window removes its widgets from `controls`.
    pub fn clear_workspace(&self) {
        self.workspace.take();
    }

    /// Move the keyboard focus into the inspector that was opened.
    pub fn focus_inspector(&self) {
        crate::not_ported("Shell::focus_inspector");
    }

    /// The labels on the mouse for the present page, with their assignments and values.
    fn callouts(&self) -> Vec<Callout> {
        todo!("agent shell: callout_specs")
    }
}

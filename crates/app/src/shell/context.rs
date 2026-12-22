//! Choosing the application whose assignments are shown: a bar below the header when narrow, and
//! a group in the header otherwise.

use std::cell::{Cell, RefCell};
use std::rc::Weak;

use gtk::prelude::*;

use crate::controller::EditorPage;
use crate::route::Route;
use crate::widgets::{self, button};
use crate::window::Window;

use super::{Shell, with_window};

pub(super) struct ContextBar {
    /// Below the header.
    pub bar: gtk::Revealer,
    /// In the header.
    pub header: gtk::Revealer,
    /// The dropdowns of both, which show the same.
    pub dropdowns: [gtk::DropDown; 2],
    /// The applications they offer after General.
    applications: RefCell<Vec<String>>,
    /// The program, not the user, changes the selection.
    updating: Cell<bool>,
}

impl ContextBar {
    pub fn new(window: &Weak<Window>) -> Self {
        let dropdowns =
            [(); 2].map(|()| widgets::bounded_dropdown(&["General"], "Assignment context", 18));
        let edit = |icon| {
            let edit = |window: &Window| window.controller.configure(None, EditorPage::Ring);
            button("Edit actions", icon, with_window(window, edit))
        };
        let group = |dropdown, edit, spacing| {
            let group = gtk::Box::new(gtk::Orientation::Horizontal, spacing);
            group.append(&gtk::Image::from_icon_name("view-grid-symbolic"));
            group.append(dropdown);
            group.append(&edit);
            group
        };
        let bar = group(&dropdowns[0], edit(None), 10);
        bar.add_css_class("mx4-context");
        let header = group(&dropdowns[1], edit(Some("list-add-symbolic")), 8);
        let revealer = |child: &gtk::Box, transition| {
            gtk::Revealer::builder()
                .child(child)
                .transition_type(transition)
                .transition_duration(180)
                .reveal_child(false)
                .build()
        };
        Self {
            bar: revealer(&bar, gtk::RevealerTransitionType::SlideDown),
            header: revealer(&header, gtk::RevealerTransitionType::SlideLeft),
            dropdowns,
            applications: RefCell::default(),
            updating: Cell::default(),
        }
    }
}

impl Shell {
    /// Offer the applications that have an active profile, and name the profile in use.
    pub fn update_context(&self) {
        let config = self.controller.config();
        let active = config.as_ref().and_then(|c| c.active_profiles.as_ref());
        // Without an active profile, edits for an application would land in General.
        let mut applications: Vec<_> = active
            .into_iter()
            .flat_map(|active| active.keys())
            .filter(|app_id| *app_id != "*")
            .cloned()
            .collect();
        applications.sort();
        let chosen = self.context_app();
        let index = applications
            .iter()
            .position(|app| Some(app) == chosen.as_ref());
        let names: Vec<_> = std::iter::once("General")
            .chain(applications.iter().map(String::as_str))
            .collect();
        let index = index.map_or(0, |index| index + 1);
        let profile = active
            .zip(config.as_ref().and_then(|c| c.assignment_profiles.as_ref()))
            .and_then(|(active, profiles)| {
                let id = active.get(names[index]).or_else(|| active.get("*"))?;
                profiles.get(id)
            })
            .map_or("Default General Profile", |profile| &profile.label);
        let tooltip = format!("Assignment context · {}\n{profile}", names[index]);
        self.context.updating.set(true);
        for dropdown in &self.context.dropdowns {
            widgets::set_dropdown_strings(dropdown, &names);
            widgets::select(dropdown, Some(index));
            dropdown.set_tooltip_text(Some(&tooltip));
        }
        self.context.updating.set(false);
        self.context.applications.replace(applications);
    }

    /// The user chose another context.
    pub(super) fn context_changed(&self, dropdown: &gtk::DropDown) {
        if self.context.updating.get() {
            return;
        }
        let Some(index) = widgets::selected(dropdown) else {
            return;
        };
        let applications = self.context.applications.borrow();
        let chosen = index
            .checked_sub(1)
            .and_then(|index| applications.get(index));
        let chosen = chosen.cloned();
        drop(applications);
        if self.context_app() == chosen {
            return;
        }
        self.context_app.replace(chosen);
        self.update_context();
        if let Some(window) = self.window().filter(|window| window.awake().is_some()) {
            window.render_workspace();
        }
    }

    /// Contexts apply only while an awake mouse is on the screen.
    pub(super) fn sync_context_reveal(&self) {
        let shown = self.window().is_some_and(|window| {
            let route = window.route();
            matches!(route, Route::Buttons | Route::Point | Route::Haptics)
                && window.awake().is_some()
        });
        let narrow = self.narrow.get();
        self.context.bar.set_reveal_child(narrow && shown);
        self.context.header.set_reveal_child(!narrow && shown);
    }
}

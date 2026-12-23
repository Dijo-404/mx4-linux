use std::cell::{Cell, RefCell};
use std::rc::Weak;

use gtk::accessible::Property;
use gtk::prelude::*;

use crate::controller::EditorPage;
use crate::route::Route;
use crate::widgets::{self, button, label};
use crate::window::Window;

use super::{Shell, with_window};

pub(super) struct ContextBar {
    pub bar: gtk::Revealer,
    pub header: gtk::Revealer,
    pub dropdowns: [gtk::DropDown; 2],
    applications: RefCell<Vec<String>>,
    updating: Cell<bool>,
}

impl ContextBar {
    pub fn new(window: &Weak<Window>) -> Self {
        let dropdowns =
            [(); 2].map(|()| widgets::bounded_dropdown(&["General"], "Buttons for: General", 18));
        let group = |dropdown| {
            let group = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let caption = label("Buttons for", Some("mx4-subtle"));
            caption.set_wrap(false);
            group.append(&caption);
            group.append(dropdown);
            let edit = |window: &Window| window.controller.configure(None, EditorPage::Ring);
            let edit = with_window(window, edit);
            let edit = button("Edit actions", Some("document-edit-symbolic"), edit);
            edit.add_css_class("flat");
            group.append(&edit);
            group
        };
        let bar = group(&dropdowns[0]);
        bar.add_css_class("mx4-context");
        let header = group(&dropdowns[1]);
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
    pub fn update_context(&self) {
        let config = self.controller.config();
        let active = config.as_ref().and_then(|c| c.active_profiles.as_ref());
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
        if index == 0 {
            self.context_app.take();
        }
        let profile = active
            .zip(config.as_ref().and_then(|c| c.assignment_profiles.as_ref()))
            .and_then(|(active, profiles)| {
                let id = active.get(names[index]).or_else(|| active.get("*"))?;
                profiles.get(id)
            })
            .map(|profile| format!("\n{}", profile.label));
        let name = format!("Buttons for: {}", names[index]);
        let tooltip = format!("{name}{}", profile.unwrap_or_default());
        self.context.updating.set(true);
        for dropdown in &self.context.dropdowns {
            widgets::set_dropdown_strings(dropdown, &names);
            widgets::select(dropdown, Some(index));
            dropdown.set_tooltip_text(Some(&tooltip));
            dropdown.update_property(&[Property::Label(&name)]);
        }
        self.context.updating.set(false);
        self.context.applications.replace(applications);
        self.sync_context_reveal();
    }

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

    pub(super) fn sync_context_reveal(&self) {
        let shown = self.window().is_some_and(|window| {
            window.route() == Route::Buttons
                && window.awake().is_some()
                && !self.context.applications.borrow().is_empty()
        });
        let narrow = self.narrow.get();
        self.context.bar.set_reveal_child(narrow && shown);
        self.context.header.set_reveal_child(!narrow && shown);
    }
}

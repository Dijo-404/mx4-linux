use adw::prelude::*;
use gtk::accessible::Property;
use gtk::{gio, glib};

use crate::route::Route;
use crate::window::Window;

use super::{Shell, with_window};

const NAME: &str = "Main menu";
const SECTIONS: [&[(&str, &str)]; 4] = [
    &[
        ("Actions Ring and Smart Actions", "win.actions"),
        ("Mouse profiles", "win.profiles"),
    ],
    &[
        ("Application settings", "win.application"),
        ("Pause mouse animation", "win.pause-animation"),
    ],
    &[
        ("Feature guide", "win.guide"),
        ("Configuration files", "win.configuration"),
        ("Help on GitHub", "win.help"),
    ],
    &[("Quit MX4 Linux", "app.quit")],
];

pub(super) fn button() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    for entries in SECTIONS {
        let section = gio::Menu::new();
        for (text, action) in entries {
            section.append(Some(text), Some(action));
        }
        menu.append_section(None, &section);
    }
    let button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text(NAME)
        .menu_model(&menu)
        .primary(true)
        .valign(gtk::Align::Center)
        .build();
    if let Some(popover) = button.popover() {
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::End);
    }
    button.update_property(&[Property::Label(NAME)]);
    button
}

impl Shell {
    pub(super) fn add_menu_actions(&self) {
        for route in [
            Route::Ring,
            Route::Profiles,
            Route::Application,
            Route::Guide,
            Route::Configuration,
        ] {
            let open = move |window: &Window| {
                if !window.question_open() {
                    window.navigate(route);
                }
            };
            self.add_menu_action(route.page(), with_window(&self.window, open));
        }
        self.add_menu_action("help", with_window(&self.window, Window::open_support));
        self.pause.connect_state_notify(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.sync_motion()
        ));
        self.widget.add_action(&self.pause);
        if let Some(application) = self.widget.application() {
            application.set_accels_for_action("win.application", &["<Primary>comma"]);
        }
    }

    fn add_menu_action(&self, name: &str, activated: impl Fn() + 'static) {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| activated());
        self.widget.add_action(&action);
    }
}

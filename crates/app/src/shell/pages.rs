use std::path::Path;
use std::rc::Weak;

use adw::prelude::*;
use gtk::glib;
use mx4_core::config::{Appearance, Config};

use crate::preference::Preference;
use crate::route::Route;
use crate::widgets::{self, button, label, link_row};
use crate::window::Window;

use super::{appearance, link_to, with_window};

pub(super) struct PreferenceRow {
    pub widget: gtk::Widget,
    handler: glib::SignalHandlerId,
    show: Box<dyn Fn(&Config)>,
}

impl PreferenceRow {
    pub fn switch(
        window: &Weak<Window>,
        row: &adw::SwitchRow,
        read: impl Fn(&Config) -> bool + 'static,
        change: impl Fn(bool) -> Preference + 'static,
    ) -> Self {
        let window = window.clone();
        let handler = row.connect_active_notify(move |row| {
            if let Some(window) = window.upgrade() {
                window.save_local_preference(change(row.is_active()));
            }
        });
        let shown = row.clone();
        Self {
            widget: row.clone().upcast(),
            handler,
            show: Box::new(move |config| shown.set_active(read(config))),
        }
    }

    pub fn sync(&self, config: &Config) {
        self.widget.block_signal(&self.handler);
        (self.show)(config);
        self.widget.unblock_signal(&self.handler);
    }
}

fn adapt_to_app(config: &Config) -> bool {
    config.adapt_to_app.unwrap_or(true)
}

fn background(config: &Config) -> bool {
    config.background.unwrap_or(true)
}

const APPEARANCES: [Appearance; 3] = [Appearance::Dark, Appearance::Light, Appearance::System];

fn appearance_index(config: Option<&Config>) -> u32 {
    let preferred = appearance::preferred(config);
    let index = APPEARANCES.iter().position(|value| *value == preferred);
    index.unwrap_or_default() as u32
}

fn group(title: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    for row in rows {
        group.add(*row);
    }
    group
}

pub(super) fn application(
    window: &Weak<Window>,
    config: Option<&Config>,
) -> (gtk::ScrolledWindow, Vec<PreferenceRow>) {
    let theme = adw::ComboRow::builder()
        .title("Color theme")
        .model(&gtk::StringList::new(&["Dark", "Light", "System"]))
        .selected(appearance_index(config))
        .sensitive(config.is_some())
        .build();
    let handler = theme.connect_selected_notify(glib::clone!(
        #[strong]
        window,
        move |theme| {
            let chosen = APPEARANCES.get(theme.selected() as usize);
            if let (Some(window), Some(chosen)) = (window.upgrade(), chosen) {
                window.save_local_preference(Preference::Appearance(*chosen));
            }
        }
    ));
    let shown = theme.clone();
    let theme_row = PreferenceRow {
        widget: theme.clone().upcast(),
        handler,
        show: Box::new(move |config| shown.set_selected(appearance_index(Some(config)))),
    };
    let switch = |title, subtitle, read: fn(&Config) -> bool, change: fn(bool) -> Preference| {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(config.is_none_or(read))
            .sensitive(config.is_some())
            .build();
        PreferenceRow::switch(window, &row, read, change)
    };
    let adapt = switch(
        "Adapt to the app",
        "Use an app's own ring and button shortcuts while you work in it.",
        adapt_to_app,
        Preference::AdaptToApp,
    );
    let keep_running = switch(
        "Keep mouse integration on when the window closes",
        "Your shortcuts keep working. To stop them, choose Quit from the menu.",
        background,
        Preference::Background,
    );

    let body = widgets::page_box(18, 24);
    body.append(&group("Appearance", &[&theme_row.widget]));
    body.append(&group("Actions Ring", &[&adapt.widget]));
    body.append(&group("Window behavior", &[&keep_running.widget]));
    let guide = link_row(
        "Feature guide",
        "What you can change and where to find it.",
        link_to(window, Route::Guide),
    );
    let support = link_row(
        "Help on GitHub",
        "Opens the setup instructions in your browser.",
        with_window(window, Window::open_support),
    );
    let files = configuration_link(window);
    body.append(&group(
        "Help and files",
        &[guide.upcast_ref(), support.upcast_ref(), files.upcast_ref()],
    ));
    (
        widgets::clamped(&body, 760),
        vec![theme_row, adapt, keep_running],
    )
}

pub(super) fn configuration_link(window: &Weak<Window>) -> adw::ActionRow {
    link_row(
        "Configuration files",
        "Where your actions, settings and mouse profiles are saved.",
        link_to(window, Route::Configuration),
    )
}

pub(super) fn configuration(
    demo: bool,
    desktop: &Path,
    profiles: &Path,
    remembered: &Path,
) -> gtk::ScrolledWindow {
    let body = widgets::page_box(18, 24);
    body.append(&label(
        "Your settings stay on this computer",
        Some("mx4-heading"),
    ));
    body.append(&label(
        if demo {
            "This is a preview: its temporary files are deleted when you close it. Your own files are not used."
        } else {
            "To make a backup, copy these files."
        },
        Some("mx4-subtle"),
    ));
    let files = adw::PreferencesGroup::new();
    for (name, path) in [
        ("Actions and application settings", desktop),
        ("Mouse profiles", profiles),
        ("Remembered mouse settings", remembered),
    ] {
        let path = path.display().to_string();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(name)
            .subtitle(&path)
            .subtitle_selectable(true)
            .build();
        row.add_suffix(&widgets::copy_button(&format!("path of {name}"), &path));
        files.add(&row);
    }
    body.append(&files);
    widgets::clamped(&body, 760)
}

pub(super) fn guide(window: &Weak<Window>) -> gtk::ScrolledWindow {
    let body = widgets::page_box(24, 24);
    body.append(&label(
        "Choose what you want to change. You can open this guide again from Application settings.",
        Some("mx4-subtle"),
    ));
    let links = gtk::Box::new(gtk::Orientation::Vertical, 0);
    links.add_css_class("mx4-quick-links");
    for (marker, title, detail, route) in [
        (
            "[1]",
            "Make each button yours",
            "Select a button on the picture and choose what it does.",
            Route::Buttons,
        ),
        (
            "[2]",
            "Point, scroll and press",
            "Set the pointer speed, both wheels and how hard you press the haptic panel.",
            Route::Point,
        ),
        (
            "[3]",
            "Feel your actions",
            "Set how strong the pulses are and when the Actions Ring uses them.",
            Route::Haptics,
        ),
        (
            "[4]",
            "Your paired computers",
            "See the three Easy-Switch channels and move the mouse to another computer.",
            Route::EasySwitch,
        ),
        (
            "[+]",
            "Actions Ring and Smart Actions",
            "Put your actions on the ring and build routines of several steps.",
            Route::Ring,
        ),
    ] {
        links.append(&widgets::quick_link(
            title,
            detail,
            marker,
            link_to(window, route),
        ));
    }
    body.append(&links);
    let done = button("Go to Home", None, link_to(window, Route::Home));
    done.add_css_class("mx4-secondary");
    done.set_halign(gtk::Align::Start);
    body.append(&done);
    widgets::clamped(&body, 760)
}

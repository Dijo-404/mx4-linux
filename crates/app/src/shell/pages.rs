//! The pages without a mouse: application settings, configuration files and the guide.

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

/// A switch or choice that follows the saved document.
pub(super) struct PreferenceRow {
    pub widget: gtk::Widget,
    /// Blocked while a saved value is shown.
    handler: glib::SignalHandlerId,
    show: Box<dyn Fn(&Config)>,
}

impl PreferenceRow {
    /// Save every change of a switch, which shows its initial value already.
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

/// The order of the color themes in their row.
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

/// The application settings. Without a readable document its preferences are disabled.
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
        "Adapt to App",
        "Use the active application profile; otherwise use General assignments.",
        adapt_to_app,
        Preference::AdaptToApp,
    );
    let keep_running = switch(
        "Keep integration running when the window closes",
        "Enabled mouse shortcuts stay available. Reopen MX4 Linux to change settings; choose Quit from the menu to stop it.",
        background,
        Preference::Background,
    );

    let body = widgets::page_box(18, 24);
    body.append(&label("Application Settings", Some("mx4-heading")));
    body.append(&label(
        "MX4 Linux · native local controls",
        Some("mx4-subtle"),
    ));
    body.append(&group("Appearance", &[&theme_row.widget]));
    body.append(&group("Actions Ring", &[&adapt.widget]));
    body.append(&group("Window behavior", &[&keep_running.widget]));
    let guide = link_row(
        "Learn your mouse",
        "An optional guide to controls and local actions.",
        link_to(window, Route::Guide),
    );
    let support = link_row(
        "Project support",
        "Installation, permissions and issue reports.",
        with_window(window, Window::open_support),
    );
    body.append(&group("Help", &[guide.upcast_ref(), support.upcast_ref()]));
    body.append(&label(
        "Local assignments and mouse settings work without a vendor account.",
        Some("mx4-subtle"),
    ));
    body.append(&group(
        "Local configuration",
        &[configuration_link(window).upcast_ref()],
    ));
    (
        widgets::clamped(&body, 760),
        vec![theme_row, adapt, keep_running],
    )
}

pub(super) fn configuration_link(window: &Weak<Window>) -> adw::ActionRow {
    link_row(
        "Configuration files",
        "Find your saved actions, preferences and mouse profiles.",
        link_to(window, Route::Configuration),
    )
}

/// Where the files are.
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
            "Preview only: these temporary files are deleted when you close the preview. Your own configuration is not used."
        } else {
            "Find your saved actions, preferences and mouse profiles below. You can copy these locations for your own backups."
        },
        Some("mx4-subtle"),
    ));
    let paths = label(
        &format!(
            "Actions and preferences: {}\n\nMouse profiles: {}\n\nRemembered mouse settings: {}",
            desktop.display(),
            profiles.display(),
            remembered.display()
        ),
        Some("mx4-paths"),
    );
    paths.set_selectable(true);
    body.append(&paths);
    let copy = button(
        "Copy configuration locations",
        None,
        glib::clone!(
            #[weak]
            paths,
            move || paths.clipboard().set_text(&paths.text())
        ),
    );
    copy.add_css_class("mx4-secondary");
    copy.set_halign(gtk::Align::Start);
    body.append(&copy);
    body.append(&label(
        "Opening this page does not change settings or reset a device.",
        Some("mx4-subtle"),
    ));
    widgets::clamped(&body, 760)
}

pub(super) fn guide(window: &Weak<Window>) -> gtk::ScrolledWindow {
    let body = widgets::page_box(24, 24);
    body.append(&label("Meet your MX Master 4", Some("mx4-heading")));
    body.append(&label(
        "Choose a feature to explore. You can leave this guide at any time and return from Settings.",
        Some("mx4-subtle"),
    ));
    let links = gtk::Box::new(gtk::Orientation::Vertical, 0);
    links.add_css_class("mx4-quick-links");
    for (marker, title, detail, route) in [
        (
            "[1]",
            "Make each button yours",
            "Select a callout to choose a built-in function or edit its local shortcut.",
            Route::Buttons,
        ),
        (
            "[2]",
            "Point, scroll and press",
            "Set pointer resolution, wheel behavior and the supported panel threshold.",
            Route::Point,
        ),
        (
            "[3]",
            "Feel your actions",
            "Adjust physical strength and choose local Actions Ring feedback events.",
            Route::Haptics,
        ),
        (
            "[4]",
            "Your paired computers",
            "Read the three channels and explicitly request a paired channel.",
            Route::EasySwitch,
        ),
        (
            "[5]",
            "Actions, close at hand",
            "Preview the ring safely, then build your own local routines.",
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
    let done = button("All set · Home", None, link_to(window, Route::Home));
    done.add_css_class("mx4-secondary");
    done.set_halign(gtk::Align::Start);
    body.append(&done);
    widgets::clamped(&body, 760)
}

//! The home page: the mouse's card, the integration switch and the ways into the settings.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::{glib, pango};

use crate::backend::Scan;
use crate::controller::Controller;
use crate::mouse_view::ModelPicture;
use crate::route::Route;
use crate::widgets::{self, button, label};
use crate::window::Window;

use super::{Shell, link_to, with_window};

/// Its widgets that change later.
pub(super) struct Home {
    pub page: gtk::ScrolledWindow,
    /// Shown in the header.
    pub add_device: gtk::Button,
    pub picture: ModelPicture,
    grid: gtk::Box,
    /// The one dark surface: a product "terminal" with a status line and key hints.
    pub card: gtk::Box,
    pub name: gtk::Label,
    pub battery: gtk::Label,
    connection: gtk::Label,
    pub integration: gtk::Label,
    pub empty: gtk::Label,

    /// Choosing between several mice.
    pub chooser: gtk::Box,
    pub selector: gtk::DropDown,
    /// The program, not the user, changes the selection.
    selecting: Cell<bool>,

    /// The message of the controller and the switch of the integration.
    pub status: gtk::Label,
    pub toggle: gtk::Button,
}

/// One line that is cut off at the end.
fn line(text: &str, style: &str) -> gtk::Label {
    let line = label(text, Some(style));
    line.set_wrap(false);
    line.set_ellipsize(pango::EllipsizeMode::End);
    line
}

fn add_device_content() -> adw::ButtonContent {
    adw::ButtonContent::builder()
        .icon_name("list-add-symbolic")
        .label("Add device")
        .build()
}

impl Home {
    pub fn new(window: &Weak<Window>, controller: &Rc<Controller>, demo: bool) -> Self {
        let add_device = button("Add device", None, with_window(window, Window::add_device));
        add_device.set_child(Some(&add_device_content()));
        add_device.add_css_class("mx4-secondary");

        let selector = widgets::bounded_dropdown(&[], "Connected mouse", 28);
        let chooser = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        chooser.append(&label("Mouse", None));
        chooser.append(&selector);

        let picture = ModelPicture::new(true);
        picture.set_filename("overview.png");
        let status = label("", Some("mx4-prompt-token"));
        status.set_max_width_chars(24); // Natural width must not widen the home column.
        let toggle = gtk::Button::builder()
            .label("Enable")
            .valign(gtk::Align::Center)
            .build();
        // Not `css_classes`, which would replace `text-button` of GTK.
        toggle.add_css_class("mx4-secondary");
        toggle.connect_clicked(glib::clone!(
            #[weak]
            controller,
            move |_| {
                if controller.integration_active() {
                    controller.disable();
                } else {
                    controller.start(false);
                }
            }
        ));

        let body = widgets::page_box(18, 24);
        body.add_css_class("mx4-home");
        let home = Self {
            page: widgets::clamped(&body, 1000),
            add_device,
            picture,
            grid: gtk::Box::builder()
                .vexpand(true)
                .valign(gtk::Align::Center)
                .halign(gtk::Align::Center)
                .build(),
            card: gtk::Box::new(gtk::Orientation::Vertical, 12),
            name: line("MX Master 4", "mx4-card-title"),
            battery: label("Reading battery…", Some("mx4-card-meta")),
            connection: line("", "mx4-prompt-text"),
            integration: label("", Some("mx4-prompt-token")),
            empty: label(
                "Connect with Bluetooth or a Logi Bolt receiver, wake the mouse, then Add device to check again.",
                Some("mx4-subtle"),
            ),
            chooser,
            selector,
            selecting: Cell::default(),
            status,
            toggle,
        };
        home.build_card();
        home.grid.append(&home.card);
        home.grid.append(&home.note(window, demo));
        body.append(&home.chooser);
        body.append(&home.grid);
        body.append(&home.empty);
        home.set_narrow(false);
        home
    }

    fn build_card(&self) {
        let card = &self.card;
        card.add_css_class("device-card");
        card.update_property(&[Property::Label("MX Master 4")]);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        self.name.set_hexpand(true);
        top.append(&self.name);
        self.battery.set_wrap(false);
        top.append(&self.battery);
        card.append(&top);
        card.append(&self.picture);
        let status = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status.add_css_class("mx4-prompt");
        self.connection.set_hexpand(true);
        status.append(&self.connection);
        self.integration.set_wrap(false);
        status.append(&self.integration);
        card.append(&status);
        let hints = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        hints.add_css_class("mx4-hints");
        for (key, action) in [("drag", "rotate"), ("scroll", "zoom")] {
            let pair = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            pair.append(&label(key, Some("mx4-key")));
            pair.append(&label(action, Some("mx4-key-hint")));
            hints.append(&pair);
        }
        hints.append(&gtk::Box::builder().hexpand(true).build());
        let picture = &self.picture;
        let reset = button(
            "Reset view",
            None,
            glib::clone!(
                #[weak]
                picture,
                move || picture.reset_view()
            ),
        );
        let content = adw::ButtonContent::builder()
            .icon_name("view-refresh-symbolic")
            .label("Reset")
            .build();
        reset.set_child(Some(&content));
        reset.set_tooltip_text(Some("Reset view · Home or 0"));
        reset.add_css_class("mx4-hint-button");
        hints.append(&reset);
        card.append(&hints);
    }

    /// The column beside the card.
    fn note(&self, window: &Weak<Window>, demo: bool) -> gtk::Box {
        let note = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(20)
            .valign(gtk::Align::Center)
            .css_classes(["mx4-home-note"])
            .build();
        let eyebrow = if demo {
            "[ preview ]  simulated device"
        } else {
            "[ your setup ]"
        };
        note.append(&label(eyebrow, Some("mx4-eyebrow")));
        note.append(&label("Make every\nmove yours.", Some("mx4-hero-title")));
        let lede = label(
            "Fine-tune the feel. Personalize each button. Bring your everyday actions closer.",
            Some("mx4-lede"),
        );
        lede.set_max_width_chars(38);
        note.append(&lede);

        // Every local action depends on mouse integration, so its switch lives on Home.
        let integration = gtk::Box::builder()
            .spacing(12)
            .css_classes(["mx4-prompt", "mx4-integration"])
            .build();
        let copy = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        copy.append(&label("Mouse integration", Some("mx4-prompt-text")));
        copy.append(&self.status);
        integration.append(&copy);
        integration.append(&self.toggle);
        note.append(&integration);

        // Equal halves keep both edges flush with the shortcut list below.
        let actions = gtk::Box::builder().spacing(12).homogeneous(true).build();
        let start = button("Customize mouse", None, link_to(window, Route::Buttons));
        start.add_css_class("suggested-action");
        actions.append(&start);
        let guide = button("Feature guide", None, link_to(window, Route::Guide));
        guide.add_css_class("mx4-secondary");
        actions.append(&guide);
        note.append(&actions);

        let shortcuts = gtk::Box::new(gtk::Orientation::Vertical, 0);
        shortcuts.add_css_class("mx4-quick-links");
        for (title, detail, route) in [
            (
                "Actions Ring",
                "Your shortcuts, one gesture away",
                Route::Ring,
            ),
            (
                "Smart Actions",
                "Make a routine out of repeat tasks",
                Route::SmartActions,
            ),
        ] {
            shortcuts.append(&widgets::quick_link(
                title,
                detail,
                "[+]",
                link_to(window, route),
            ));
        }
        note.append(&shortcuts);
        note
    }

    pub fn set_narrow(&self, narrow: bool) {
        if narrow {
            self.add_device.set_icon_name("list-add-symbolic");
        } else {
            self.add_device.set_child(Some(&add_device_content()));
        }
        self.add_device
            .set_tooltip_text(narrow.then_some("Add device"));
        self.grid.set_orientation(super::orientation(narrow));
        self.grid.set_spacing(if narrow { 32 } else { 48 });
        // 400px keeps the card wide enough for its status line once the note column grows taller.
        let (width, height) = if narrow { (280, 260) } else { (400, 330) };
        self.picture.set_size_request(width, height);
    }
}

impl Shell {
    /// The user chose a mouse on the home page.
    pub(super) fn device_selected(&self) {
        let Some(window) = self.window().filter(|_| !self.home.selecting.get()) else {
            return;
        };
        if self.working() {
            self.select_shown_device(&window);
        } else if let Some(index) = widgets::selected(&self.home.selector) {
            window.select_device(index);
        }
    }

    fn select_shown_device(&self, window: &Window) {
        let (devices, shown) = (window.devices(), window.selected_id());
        let index = devices
            .iter()
            .position(|device| Some(&device.unit.id) == shown.as_ref());
        self.home.selecting.set(true);
        widgets::select(&self.home.selector, index);
        self.home.selecting.set(false);
    }

    /// Offer the mice of a scan, if there are several.
    pub fn update_devices(&self, scan: &Scan) {
        let Some(window) = self.window() else { return };
        let names: Vec<_> = scan.devices.iter().map(|d| d.name.as_str()).collect();
        self.home.selecting.set(true);
        widgets::set_dropdown_strings(&self.home.selector, &names);
        self.select_shown_device(&window);
        self.home.chooser.set_visible(names.len() > 1);
    }

    /// How the shown mouse is connected.
    pub(super) fn connection_summary(&self) -> String {
        if self.demo {
            return "Preview · simulated connection".to_owned();
        }
        let device = self.window().and_then(|window| window.current());
        let online = device.as_ref().is_some_and(|device| device.unit.online);
        let state = if online { "Connected" } else { "Offline" };
        match device.as_ref().and_then(|device| device.path.as_deref()) {
            Some(path) => format!("{state} · {path}"),
            None => format!("{state} · transport not reported"),
        }
    }

    /// Follow the shown mouse and the state of the integration.
    pub fn update_home(&self) {
        let Some(window) = self.window() else { return };
        let home = &self.home;
        let device = window.current();
        home.card.set_sensitive(device.is_some());
        home.empty.set_visible(device.is_none());
        match &device {
            Some(device) => {
                home.name.set_text(&device.name);
                self.update_battery();
            }
            None => {
                home.name.set_text("Connect an MX Master 4");
                home.battery.set_text("No device available");
                home.connection.set_text("Waiting for a mouse");
                home.connection.set_tooltip_text(None);
            }
        }
        let working = self.working();
        home.selector
            .set_sensitive(window.devices().len() > 1 && !working);
        let (text, name) = if self.controller.session.running() {
            home.integration.add_css_class("on");
            ("● integration on", "Integration enabled")
        } else {
            home.integration.remove_css_class("on");
            if self.controller.requested() {
                ("◐ waiting for mouse", "Integration waiting for the mouse")
            } else {
                ("○ integration off", "Integration off")
            }
        };
        home.integration.set_text(text);
        home.integration.update_property(&[Property::Label(name)]);

        home.status.set_text(&self.controller.message());
        let active = self.controller.integration_active();
        let (text, name) = if active {
            ("Disable", "Disable mouse integration")
        } else {
            ("Enable", "Enable mouse integration")
        };
        home.toggle.set_label(text);
        home.toggle.update_property(&[Property::Label(name)]);
        // The preview never takes over the buttons.
        let available = active || (!working && window.awake().is_some());
        home.toggle
            .set_sensitive(!self.demo && !self.controller.session.stopping() && available);
    }

    /// The labels on the home card and in the workspace, with a new battery reading.
    pub fn update_battery(&self) {
        let device = self.window().and_then(|window| window.current());
        let battery = device.and_then(|device| device.battery.battery.clone());
        let text = battery.filter(|text| !text.is_empty());
        let text = text.as_deref().unwrap_or("Battery unavailable");
        self.home.battery.set_text(text);
        let connection = self.connection_summary();
        self.home.connection.set_text(&connection);
        self.home.connection.set_tooltip_text(Some(&connection));
        if let Some(workspace) = self.workspace() {
            workspace.battery.set_text(text);
        }
    }
}

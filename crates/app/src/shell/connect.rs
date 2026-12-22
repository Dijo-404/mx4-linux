//! The page in place of the workspace while there is no awake mouse.

use std::path::Path;
use std::rc::Rc;

use gtk::pango;
use gtk::prelude::*;

use crate::mouse_view::ModelPicture;
use crate::widgets::{self, button, label};
use crate::window::Window;

use super::{Shell, with_window};

const DOCS_URL: &str =
    "https://github.com/Dijo-404/mx4-linux/blob/main/docs/install.md#device-access";

/// Why there is nothing to configure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disconnected {
    Missing,
    /// The device node may not be opened.
    Denied,
    Offline,
}

/// Dropping it stops the picture.
pub(super) struct ConnectPage {
    pub picture: ModelPicture,
    /// Turns when the window is narrow.
    pub body: gtk::Box,
}

impl Drop for ConnectPage {
    fn drop(&mut self) {
        self.picture.dispose_art();
    }
}

struct Text {
    title: &'static str,
    eyebrow: &'static str,
    lede: &'static str,
    status: String,
    token: &'static str,
    steps: [(&'static str, String); 3],
}

impl Disconnected {
    /// `mouse` is the name of the shown one.
    fn text(self, mouse: Option<String>) -> Text {
        match self {
            Self::Missing => Text {
                title: "Connect your\nMX Master 4",
                eyebrow: "[ no device ]",
                lede: "MX4 Linux looks for the mouse through a Logi Bolt receiver or Bluetooth. \
                       Checking never changes a setting.",
                status: "No MX Master 4 found".to_owned(),
                token: "○ not connected",
                steps: [
                    ("Switch it on", "The power switch is on the underside."),
                    (
                        "Pair it",
                        "Use your Bluetooth settings, or plug in a Logi Bolt receiver.",
                    ),
                    ("Wake it", "Move or click the mouse, then check again."),
                ]
                .map(|(step, detail)| (step, detail.to_owned())),
            },
            Self::Denied => Text {
                title: "Allow access to\nyour mouse",
                eyebrow: "[ access needed ]",
                lede: "The mouse is connected, but this account cannot open its device node yet.",
                status: "Device access denied".to_owned(),
                token: "○ no access",
                steps: [
                    ("Install access", access_script()),
                    (
                        "Reconnect",
                        "Replug the receiver or toggle Bluetooth so the rule applies.".to_owned(),
                    ),
                    (
                        "Check again",
                        "Settings are read only; nothing is written.".to_owned(),
                    ),
                ],
            },
            Self::Offline => Text {
                title: "Wake your\nmouse",
                eyebrow: "[ asleep ]",
                lede: "The mouse is paired but not responding. It sleeps after a few idle minutes.",
                status: mouse.unwrap_or_else(|| "MX Master 4".to_owned()),
                token: "○ asleep",
                steps: [
                    ("Wake it", "Move or click the mouse."),
                    (
                        "Charge it",
                        "Connect the USB-C cable if the battery may be empty.",
                    ),
                    (
                        "Check again",
                        "Settings appear as soon as the mouse answers.",
                    ),
                ]
                .map(|(step, detail)| (step, detail.to_owned())),
            },
        }
    }
}

/// The script that grants access, beside the program in a source checkout and in an installed
/// release; otherwise the documentation.
fn access_script() -> String {
    let program = std::env::current_exe().unwrap_or_default();
    let mut directories = program.ancestors().map(Path::to_owned);
    let script = directories.find_map(|directory| {
        Some(directory.join("scripts/install-udev-rule.sh")).filter(|script| script.is_file())
    });
    script.map_or(DOCS_URL.to_owned(), |script| script.display().to_string())
}

impl Shell {
    pub(super) fn connect_page(&self) -> Option<Rc<ConnectPage>> {
        self.connect.borrow().clone()
    }

    /// Put the page into `controls`. `diagnostics` appear under Details.
    ///
    /// It keeps the language of the home card: a live model, a status line and the next steps.
    pub fn build_connect_page(&self, reason: Disconnected, diagnostics: &str) {
        let current = self.window().and_then(|window| window.current());
        let text = reason.text(current.map(|device| device.name.clone()));
        let body = gtk::Box::builder()
            .orientation(super::orientation(self.narrow.get()))
            .spacing(48)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .margin_start(24)
            .margin_end(24)
            .margin_top(24)
            .margin_bottom(24)
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .valign(gtk::Align::Center)
            .css_classes(["device-card", "mx4-waiting"])
            .build();
        let picture = ModelPicture::new(true);
        picture.set_filename("overview.png");
        picture.set_size_request(300, 280);
        picture.set_motion_enabled(self.motion_enabled());
        card.append(&picture);
        let line = gtk::Box::builder()
            .spacing(12)
            .css_classes(["mx4-prompt"])
            .build();
        let status = label(&text.status, Some("mx4-prompt-text"));
        status.set_wrap(false);
        status.set_hexpand(true);
        status.set_ellipsize(pango::EllipsizeMode::End);
        line.append(&status);
        line.append(&label(text.token, Some("mx4-prompt-token")));
        card.append(&line);
        body.append(&card);

        let note = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(20)
            .valign(gtk::Align::Center)
            .build();
        note.append(&label(text.eyebrow, Some("mx4-eyebrow")));
        note.append(&label(text.title, Some("mx4-hero-title")));
        let lede = label(text.lede, Some("mx4-lede"));
        lede.set_max_width_chars(40);
        note.append(&lede);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        rows.add_css_class("mx4-quick-links");
        for (index, (step, detail)) in text.steps.iter().enumerate() {
            let row = gtk::Box::builder()
                .spacing(12)
                .css_classes(["mx4-step"])
                .build();
            let marker = label(&format!("[{}]", index + 1), Some("mx4-nav-marker"));
            marker.set_valign(gtk::Align::Start);
            marker.set_margin_top(2); // Optical baseline with the larger step title.
            row.append(&marker);
            let copy = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(3)
                .hexpand(true)
                .build();
            copy.append(&label(step, Some("heading")));
            let detail = label(detail, Some("mx4-subtle"));
            // The command must be copyable into a terminal.
            detail.set_selectable(reason == Disconnected::Denied && index == 0);
            copy.append(&detail);
            row.append(&copy);
            rows.append(&row);
        }
        note.append(&rows);
        let actions = gtk::Box::builder().spacing(12).homogeneous(true).build();
        let retry = button(
            "Check again",
            None,
            with_window(&self.window, Window::reload),
        );
        retry.add_css_class("suggested-action");
        actions.append(&retry);
        let help = button(
            "Setup guide",
            None,
            with_window(&self.window, Window::open_support),
        );
        help.add_css_class("mx4-secondary");
        actions.append(&help);
        note.append(&actions);
        if !diagnostics.is_empty() {
            let report = label(diagnostics, Some("mx4-diagnostics"));
            report.set_selectable(true);
            let details = gtk::Expander::builder()
                .label("Details")
                .child(&report)
                .build();
            note.append(&details);
        }
        body.append(&note);
        self.controls.append(&widgets::scroll(&body));
        self.connect
            .replace(Some(Rc::new(ConnectPage { picture, body })));
    }
}

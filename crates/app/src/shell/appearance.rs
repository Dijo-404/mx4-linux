//! The style sheet, the color theme, reduced motion and the narrow layout.

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;

use mx4_core::config::{Appearance, Config};

use crate::mouse_view::{animations_enabled, connect_animations};

use super::Shell;

/// Without a preference the theme is dark.
pub(super) fn preferred(config: Option<&Config>) -> Appearance {
    config
        .and_then(|config| config.appearance)
        .unwrap_or(Appearance::Dark)
}

impl Shell {
    pub(super) fn load_style(&self) {
        self.provider.load_from_string(crate::assets::STYLESHEET);
        gtk::style_context_add_provider_for_display(
            &WidgetExt::display(&self.widget),
            &self.provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        self.widget.add_css_class("mx4-shell");
        let style = adw::StyleManager::default();
        let theme = style.connect_dark_notify(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.apply_theme_class()
        ));
        let motion = connect_animations(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move || shell.sync_motion()
        ));
        self.global_handlers.replace(
            motion
                .into_iter()
                .chain([(style.upcast(), theme)])
                .collect(),
        );
        self.apply_appearance(preferred(self.controller.config().as_deref()));
    }

    pub fn apply_appearance(&self, appearance: Appearance) {
        adw::StyleManager::default().set_color_scheme(match appearance {
            Appearance::Light => adw::ColorScheme::ForceLight,
            Appearance::Dark => adw::ColorScheme::ForceDark,
            Appearance::System => adw::ColorScheme::Default,
        });
        self.apply_theme_class();
    }

    fn apply_theme_class(&self) {
        let light = !adw::StyleManager::default().is_dark();
        self.set_class("mx4-light", light);
    }

    fn set_class(&self, class: &str, present: bool) {
        if present {
            self.widget.add_css_class(class);
        } else {
            self.widget.remove_css_class(class);
        }
    }

    /// The user's own choice; the system setting counts as well.
    pub(super) fn motion_enabled(&self) -> bool {
        !self.pause.is_active()
    }

    /// Follow the pause button and the system setting in all drawings.
    pub(super) fn sync_motion(&self) {
        let (allowed, enabled) = (animations_enabled(), self.motion_enabled());
        self.set_class("reduced-motion", !allowed);
        self.pause.set_sensitive(allowed);
        let text = match (allowed, enabled) {
            (false, _) => "Animations disabled by system preference",
            (true, true) => "Pause mouse animation",
            (true, false) => "Resume mouse animation",
        };
        self.pause.set_tooltip_text(Some(text));
        self.pause.update_property(&[Property::Label(text)]);
        self.pause.set_icon_name(if enabled {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.home.picture.set_motion_enabled(enabled);
        if let Some(workspace) = self.workspace() {
            workspace.art.set_motion_enabled(enabled);
            workspace.preview.set_sensitive(allowed && enabled);
        }
        if let Some(page) = self.connect_page() {
            page.picture.set_motion_enabled(enabled);
        }
    }

    pub(super) fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        self.set_class("mx4-compact", narrow);
        self.heading
            .set_max_width_chars(if narrow { 12 } else { 30 });
        self.home.set_narrow(narrow);
        // The menu has them too.
        for button in &self.utility_buttons {
            button.set_visible(!narrow);
        }
        if let Some(workspace) = self.workspace() {
            workspace.compact_nav.set_visible(narrow);
        }
        self.sync_sidebar();
        self.sync_context_reveal();
        if let Some(page) = self.connect_page() {
            page.body.set_orientation(super::orientation(narrow));
        }
    }
}

use adw::prelude::*;
use gtk::glib;

use mx4_core::config::{Appearance, Config};

use crate::mouse_view::{animations_enabled, connect_animations};
use crate::widgets::set_css_class;

use super::Shell;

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

    pub(super) fn apply_appearance(&self, appearance: Appearance) {
        adw::StyleManager::default().set_color_scheme(match appearance {
            Appearance::Light => adw::ColorScheme::ForceLight,
            Appearance::Dark => adw::ColorScheme::ForceDark,
            Appearance::System => adw::ColorScheme::Default,
        });
        self.apply_theme_class();
    }

    fn apply_theme_class(&self) {
        let light = !adw::StyleManager::default().is_dark();
        set_css_class(&self.widget, "mx4-light", light);
    }

    pub(super) fn motion_enabled(&self) -> bool {
        self.pause.state().and_then(|paused| paused.get()) != Some(true)
    }

    pub(super) fn sync_motion(&self) {
        let (allowed, enabled) = (animations_enabled(), self.motion_enabled());
        set_css_class(&self.widget, "reduced-motion", !allowed);
        self.pause.set_enabled(allowed);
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
        set_css_class(&self.widget, "mx4-compact", narrow);
        self.home.set_narrow(narrow);
        if let Some(workspace) = self.workspace() {
            workspace.compact_nav.set_visible(narrow);
        }
        self.sync_sidebar();
        self.sync_context_reveal();
        if let Some(page) = self.connect_page() {
            page.body.set_orientation(super::orientation(narrow));
        }
    }

    pub(super) fn set_wide(&self, wide: bool) {
        self.wide.set(wide);
        self.sync_sidebar();
    }
}

//! The style sheet, the color theme, reduced motion and the narrow layout.

use gtk::prelude::*;

use mx4_core::config::Appearance;

use super::Shell;

impl Shell {
    pub(super) fn load_style(&self) {
        // SKELETON: the agent connects the theme and `gtk-enable-animations`.
        self.provider.load_from_string(crate::assets::STYLESHEET);
        gtk::style_context_add_provider_for_display(
            &WidgetExt::display(&self.widget),
            &self.provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        self.widget.add_css_class("mx4-shell");
        let config = self.controller.config();
        let appearance = config.and_then(|config| config.appearance);
        self.apply_appearance(appearance.unwrap_or(Appearance::Dark));
    }

    /// Without a preference the theme is dark.
    pub fn apply_appearance(&self, appearance: Appearance) {
        adw::StyleManager::default().set_color_scheme(match appearance {
            Appearance::Light => adw::ColorScheme::ForceLight,
            Appearance::Dark => adw::ColorScheme::ForceDark,
            Appearance::System => adw::ColorScheme::Default,
        });
        // SKELETON: the `mx4-light` class follows `notify::dark`.
    }

    /// Follow the pause button and the system setting in all drawings.
    pub(super) fn sync_motion(&self) {
        todo!("agent shell: sync_motion")
    }

    pub(super) fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        todo!("agent shell: set_narrow")
    }
}

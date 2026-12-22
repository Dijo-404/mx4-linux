//! The switches and choices of the pages that are saved in `desktop.json` at once.

use mx4_core::config::{Appearance, Config, HapticSource};

/// One changed preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preference {
    Appearance(Appearance),
    AdaptToApp(bool),
    Background(bool),
    HapticFeedback(bool),
    HapticPowerSave(bool),
    HapticEvent(HapticSource, bool),
}

impl Preference {
    pub fn apply(self, document: &mut Config) {
        match self {
            Self::Appearance(value) => document.appearance = Some(value),
            Self::AdaptToApp(value) => document.adapt_to_app = Some(value),
            Self::Background(value) => document.background = Some(value),
            Self::HapticFeedback(value) => document.haptic_feedback = value,
            Self::HapticPowerSave(value) => document.haptic_power_save = Some(value),
            Self::HapticEvent(source, value) => {
                document
                    .haptic_events
                    .get_or_insert_default()
                    .insert(source, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mx4_core::config::default_config;

    #[test]
    fn a_preference_changes_only_its_field() {
        let mut document = default_config();
        Preference::HapticEvent(HapticSource::Open, true).apply(&mut document);
        Preference::Appearance(Appearance::Light).apply(&mut document);
        assert!(document.haptic_event(HapticSource::Open));
        let mut expected = default_config();
        expected
            .haptic_events
            .get_or_insert_default()
            .insert(HapticSource::Open, true);
        expected.appearance = Some(Appearance::Light);
        assert_eq!(document, expected);
    }
}

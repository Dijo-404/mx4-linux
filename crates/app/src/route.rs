//! The pages of the window and the settings targets on the mouse.

/// A page. Device pages show the mouse; the others are pages of the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    Home,
    Buttons,
    Point,
    Haptics,
    EasySwitch,
    Settings,
    Ring,
    SmartActions,
    Configuration,
    Profiles,
    Application,
    Guide,
}

impl Route {
    /// In the order of the sidebar.
    pub const DEVICE: [Self; 5] = [
        Self::Buttons,
        Self::Point,
        Self::Haptics,
        Self::EasySwitch,
        Self::Settings,
    ];

    pub fn is_device(self) -> bool {
        Self::DEVICE.contains(&self)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "MX4 Linux",
            Self::Buttons => "Buttons",
            Self::Point => "Point, Scroll, Press",
            Self::Haptics => "Haptic Feedback",
            Self::EasySwitch => "Easy-Switch",
            Self::Settings => "Settings",
            Self::Ring => "Actions Ring",
            Self::SmartActions => "Smart Actions",
            Self::Configuration => "Local Configuration",
            Self::Profiles => "Mouse profiles",
            Self::Application => "Application Settings",
            Self::Guide => "Meet your MX Master 4",
        }
    }

    /// The name of its child in the window's stack.
    pub fn page(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Ring | Self::SmartActions => "actions",
            Self::Configuration => "configuration",
            Self::Profiles => "profiles",
            Self::Application => "application",
            Self::Guide => "guide",
            Self::Buttons | Self::Point | Self::Haptics | Self::EasySwitch | Self::Settings => {
                "device"
            }
        }
    }
}

/// What an inspector page edits. The mouse view knows it by [`Target::key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Button(u16),
    Wheel,
    Thumb,
    Pointer,
    Pressure,
    Haptics,
    Hosts,
}

impl Target {
    /// The callout key, and the name of the inspector page.
    pub fn key(self) -> String {
        match self {
            Self::Button(cid) => format!("button:{cid}"),
            Self::Wheel => "wheel".to_owned(),
            Self::Thumb => "thumb".to_owned(),
            Self::Pointer => "pointer".to_owned(),
            Self::Pressure => "pressure".to_owned(),
            Self::Haptics => "haptics".to_owned(),
            Self::Hosts => "hosts".to_owned(),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "wheel" => Self::Wheel,
            "thumb" => Self::Thumb,
            "pointer" => Self::Pointer,
            "pressure" => Self::Pressure,
            "haptics" => Self::Haptics,
            "hosts" => Self::Hosts,
            _ => Self::Button(key.strip_prefix("button:")?.parse().ok()?),
        })
    }

    /// The heading of the inspector.
    pub fn title(self) -> &'static str {
        match self {
            Self::Button(cid) => crate::mouse_view::BUTTONS
                .iter()
                .find(|button| button.cid == cid)
                .map_or("Settings", |button| button.title),
            Self::Wheel => "Scroll wheel",
            Self::Thumb => "Thumb wheel",
            Self::Pointer => "Pointer speed",
            Self::Pressure => "Button press sensitivity",
            Self::Haptics => "Haptic feedback",
            Self::Hosts => "Easy-Switch",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_is_found_by_its_key() {
        for target in [
            Target::Button(416),
            Target::Wheel,
            Target::Thumb,
            Target::Pointer,
            Target::Pressure,
            Target::Haptics,
            Target::Hosts,
        ] {
            assert_eq!(Target::from_key(&target.key()), Some(target));
        }
        assert_eq!(Target::from_key("button:x"), None);
        assert_eq!(Target::Button(83).title(), "Back");
    }
}

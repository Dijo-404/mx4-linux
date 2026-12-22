//! Choose symbolic theme icons from an action's actual steps, not from its editable label.

use std::path::Path;

use mx4_core::config::{Action, Step};

pub fn action_icon(action: &Action, grouped: bool) -> &str {
    if grouped {
        return "view-app-grid-symbolic";
    }
    if let Some(icon) = action.icon.as_deref().filter(|icon| !icon.is_empty()) {
        return icon;
    }
    match action.steps.first() {
        Some(Step::Shortcut { keys }) => shortcut_icon(keys),
        Some(Step::Application { .. }) => "application-x-executable-symbolic",
        Some(Step::Command { argv }) => command_icon(argv),
        Some(Step::Niri { action, .. }) => niri_icon(action),
        Some(Step::Text { .. }) => "insert-text-symbolic",
        Some(Step::Delay { .. }) => "preferences-system-time-symbolic",
        _ => "system-run-symbolic",
    }
}

fn shortcut_icon(keys: &[String]) -> &'static str {
    let keys: Vec<String> = keys.iter().map(|key| key.to_uppercase()).collect();
    let keys: Vec<&str> = keys
        .iter()
        .map(|key| key.strip_prefix("KEY_").unwrap_or(key))
        .collect();
    match keys[..] {
        ["CTRL", "C"] => "edit-copy-symbolic",
        ["CTRL", "V"] => "edit-paste-symbolic",
        ["CTRL", "X"] => "edit-cut-symbolic",
        ["CTRL", "Z"] => "edit-undo-symbolic",
        ["CTRL", "SHIFT", "Z"] => "edit-redo-symbolic",
        ["PLAYPAUSE"] => "media-playback-start-symbolic",
        ["SYSRQ"] => "camera-photo-symbolic",
        _ => "input-keyboard-symbolic",
    }
}

fn command_icon(argv: &[String]) -> &'static str {
    let program = argv.first().and_then(|program| {
        let name = Path::new(program).file_name()?;
        name.to_str()
    });
    match program.unwrap_or_default() {
        "kitty"
        | "foot"
        | "alacritty"
        | "wezterm"
        | "gnome-terminal"
        | "xterm"
        | "konsole"
        | "x-terminal-emulator" => "utilities-terminal-symbolic",
        "firefox" | "chromium" | "google-chrome" => "web-browser-symbolic",
        "xdg-open" | "gio" => {
            let web = |arg: &String| arg.starts_with("http://") || arg.starts_with("https://");
            if argv.iter().skip(1).any(web) {
                "web-browser-symbolic"
            } else {
                "folder-symbolic"
            }
        }
        _ => "application-x-executable-symbolic",
    }
}

fn niri_icon(action: &str) -> &'static str {
    if action.contains("screenshot") {
        "camera-photo-symbolic"
    } else if !action.contains("workspace") {
        "view-grid-symbolic"
    } else if ["up", "previous", "left"]
        .iter()
        .any(|part| action.contains(part))
    {
        "go-previous-symbolic"
    } else {
        "go-next-symbolic"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn action(document: serde_json::Value) -> Action {
        serde_json::from_value(document).unwrap()
    }

    #[test]
    fn icons_describe_the_steps_even_after_renaming() {
        for (step, icon) in [
            (
                json!({"type": "shortcut", "keys": ["key_ctrl", "key_c"]}),
                "edit-copy-symbolic",
            ),
            (
                json!({"type": "shortcut", "keys": ["CTRL", "V"]}),
                "edit-paste-symbolic",
            ),
            (
                json!({"type": "shortcut", "keys": ["CTRL", "SHIFT", "Z"]}),
                "edit-redo-symbolic",
            ),
            (
                json!({"type": "shortcut", "keys": ["PLAYPAUSE"]}),
                "media-playback-start-symbolic",
            ),
            (
                json!({"type": "shortcut", "keys": ["SUPER", "Q"]}),
                "input-keyboard-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["/usr/bin/kitty", "--title", "Work"]}),
                "utilities-terminal-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["x-terminal-emulator"]}),
                "utilities-terminal-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["firefox"]}),
                "web-browser-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["xdg-open", "https://example.org"]}),
                "web-browser-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["gio", "open", "/home/user/notes"]}),
                "folder-symbolic",
            ),
            (
                json!({"type": "command", "argv": ["custom-application"]}),
                "application-x-executable-symbolic",
            ),
            (
                json!({"type": "application", "desktop_id": "org.example.App.desktop"}),
                "application-x-executable-symbolic",
            ),
            (
                json!({"type": "niri", "action": "focus-workspace-up"}),
                "go-previous-symbolic",
            ),
            (
                json!({"type": "niri", "action": "focus-workspace-down"}),
                "go-next-symbolic",
            ),
            (
                json!({"type": "niri", "action": "screenshot-screen"}),
                "camera-photo-symbolic",
            ),
            (
                json!({"type": "niri", "action": "toggle-overview"}),
                "view-grid-symbolic",
            ),
            (
                json!({"type": "text", "text": "Hello"}),
                "insert-text-symbolic",
            ),
            (
                json!({"type": "delay", "milliseconds": 100}),
                "preferences-system-time-symbolic",
            ),
            (
                json!({"type": "local", "operation": "bell"}),
                "system-run-symbolic",
            ),
        ] {
            let action = action(json!({"label": "My custom name", "steps": [step]}));
            assert_eq!(action_icon(&action, false), icon, "{action:?}");
            assert_eq!(action_icon(&action, true), "view-app-grid-symbolic");
        }
    }

    #[test]
    fn drafts_are_neutral_and_an_explicit_icon_wins_except_for_a_group() {
        let draft = action(json!({"label": "New action", "steps": []}));
        assert_eq!(action_icon(&draft, false), "system-run-symbolic");
        let named = action(json!({"label": "", "icon": "audio-volume-high-symbolic", "steps": []}));
        assert_eq!(action_icon(&named, false), "audio-volume-high-symbolic");
        assert_eq!(action_icon(&named, true), "view-app-grid-symbolic");
    }
}

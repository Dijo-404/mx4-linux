//! The desktop document (`desktop.json`): its types, its rules and its store.
//!
//! The rules live in one place, [`validate_document`], and work on plain JSON, so that a document
//! from disk, from an import or from the step editor gets the same precise message. The typed
//! [`Config`] is only built from a valid document, and is checked again before it is saved.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use evdev::KeyCode;
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};

use crate::storage;

pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
pub const MAX_ACTIONS: usize = 128;
pub const MAX_STEPS: usize = 64;
pub const MAX_GROUP_ACTIONS: usize = 6;
pub const MAX_ASSIGNMENT_PROFILES: usize = 64;
pub const MAX_DELAY_MS: u32 = 30_000;
pub const MAX_TOTAL_DELAY_MS: u32 = 60_000;
pub const MAX_RUN_SECONDS: u64 = 120;

/// HID++ control IDs of the assignable buttons.
pub const BUTTON_IDS: [u16; 6] = [82, 83, 86, 195, 196, 416];

pub fn button_name(cid: u16) -> Option<&'static str> {
    Some(match cid {
        82 => "Middle button",
        83 => "Back button",
        86 => "Forward button",
        195 => "Gesture button",
        196 => "Wheel mode button",
        416 => "Haptic panel",
        _ => return None,
    })
}

/// Control ID to action ID.
pub type ButtonBindings = IndexMap<u16, String>;
/// Ring position (0-7) to the action IDs of its group.
pub type RingGroups = IndexMap<u8, Vec<String>>;

/// The document. An absent optional field stays absent when the document is saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u8,
    /// Eight action IDs.
    pub ring: Vec<String>,
    pub actions: IndexMap<String, Action>,
    pub button_bindings: ButtonBindings,
    /// The button that opens the ring.
    pub ring_button: Option<u16>,
    pub haptic_feedback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_groups: Option<RingGroups>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_profiles: Option<IndexMap<String, Profile>>,
    /// Exact app ID, or `*` for the General profile, to profile ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profiles: Option<IndexMap<String, String>>,
    /// Percent; 100 if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_scale: Option<u16>,
    /// A `Number`, so that `1` and `1.0` are written back as they were; see [`Config::motion_gain`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_motion_gain: Option<Number>,
    /// See [`Config::deadzone`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_deadzone: Option<Number>,
    /// See [`Config::haptic_event`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haptic_events: Option<IndexMap<HapticSource, bool>>,
    /// 0 if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haptic_waveforms: Option<IndexMap<HapticSource, u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haptic_power_save: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autostart: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_integration: Option<bool>,
    /// true if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapt_to_app: Option<bool>,
    /// Reserved: only `null` is allowed. `Some(())` is a written null.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub thumb_wheel: Option<()>,
}

/// Assignments for one application, or for all others with the app ID `*`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub label: String,
    pub app_id: String,
    pub ring: Vec<String>,
    pub button_bindings: ButtonBindings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_groups: Option<RingGroups>,
    /// `None` inherits the document's button; `Some(None)` is no button.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub ring_button: Option<Option<u16>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub thumb_wheel: Option<()>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub label: String,
    /// A theme icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjustment: Option<Adjustment>,
    /// The 1-7 further choices of a toggle; `steps` is the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_steps: Option<Vec<Vec<Step>>>,
    /// The action only runs while this application has the focus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adjustment {
    pub increase: Vec<Step>,
    pub decrease: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Step {
    Niri {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Vec<String>>,
    },
    Command {
        argv: Vec<String>,
    },
    Application {
        desktop_id: String,
    },
    Shortcut {
        keys: Vec<String>,
    },
    Text {
        text: String,
    },
    Date {
        format: DateFormat,
    },
    Pointer(PointerStep),
    Clipboard {
        operation: ClipboardOperation,
    },
    Local(LocalStep),
    Delay {
        milliseconds: u32,
    },
}

impl Step {
    /// The `type` in the document.
    pub fn kind(&self) -> &'static str {
        match self {
            Step::Niri { .. } => "niri",
            Step::Command { .. } => "command",
            Step::Application { .. } => "application",
            Step::Shortcut { .. } => "shortcut",
            Step::Text { .. } => "text",
            Step::Date { .. } => "date",
            Step::Pointer(_) => "pointer",
            Step::Clipboard { .. } => "clipboard",
            Step::Local(_) => "local",
            Step::Delay { .. } => "delay",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DateFormat {
    IsoDate,
    IsoTime,
    IsoDatetime,
    DayOfYear,
    IsoWeek,
    MoonPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipboardOperation {
    Clear,
    Plain,
    Lower,
    Upper,
    Title,
    Swapcase,
    SentenceCase,
    UrlEncode,
    UrlDecode,
    HtmlEncode,
    HtmlDecode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "lowercase", deny_unknown_fields)]
pub enum PointerStep {
    Click { button: PointerButton, count: u8 },
    Move { dx: i32, dy: i32 },
    Scroll { horizontal: i32, vertical: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// An operation of the running application itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "kebab-case",
    rename_all_fields = "snake_case",
    deny_unknown_fields
)]
pub enum LocalStep {
    SwitchProfile { profile_id: String },
    AdaptToApp { enabled: bool },
    Stopwatch,
    TapTempo,
    Bell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HapticSource {
    Open,
    Hover,
    Select,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// Keep a written `null` apart from an absent field.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl Config {
    /// Validate a plain JSON document and convert it.
    pub fn from_value(document: Value) -> Result<Config> {
        validate_document(&document)?;
        serde_json::from_value(document).map_err(invalid)
    }

    /// Parse and validate the text of a document.
    pub fn from_json(text: &[u8]) -> Result<Config> {
        Config::from_value(serde_json::from_slice(text)?)
    }

    pub fn motion_gain(&self) -> f64 {
        number(&self.ring_motion_gain, 0.45)
    }

    pub fn deadzone(&self) -> f64 {
        number(&self.ring_deadzone, 24.0)
    }

    /// Only hovering has feedback unless the document says otherwise.
    pub fn haptic_event(&self, source: HapticSource) -> bool {
        let events = self.haptic_events.as_ref();
        events
            .and_then(|events| events.get(&source).copied())
            .unwrap_or(source == HapticSource::Hover)
    }
}

fn number(value: &Option<Number>, default: f64) -> f64 {
    value.as_ref().and_then(Number::as_f64).unwrap_or(default)
}

impl Action {
    /// Every executable branch, including session-only toggle choices.
    pub fn step_lists(&self) -> impl Iterator<Item = &[Step]> {
        let adjustment = self.adjustment.iter();
        std::iter::once(self.steps.as_slice())
            .chain(adjustment.flat_map(|value| [&value.increase[..], &value.decrease[..]]))
            .chain(self.toggle_steps.iter().flatten().map(Vec::as_slice))
    }

    /// The assignment profiles that this action switches to.
    pub fn profile_references(&self) -> HashSet<&str> {
        let steps = self.step_lists().flatten();
        steps
            .filter_map(|step| match step {
                Step::Local(LocalStep::SwitchProfile { profile_id }) => Some(profile_id.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Whether the steps type or click into the focused window.
pub fn steps_send_input(steps: &[Step]) -> bool {
    steps.iter().any(|step| {
        matches!(
            step,
            Step::Shortcut { .. } | Step::Text { .. } | Step::Date { .. } | Step::Pointer(_)
        )
    })
}

/// A fresh configuration, including eight useful ring assignments.
pub fn default_config() -> Config {
    let preferred = std::env::var("TERMINAL").unwrap_or_default();
    config_with_terminal(terminal_argv(&preferred, |program| {
        which(program).is_some()
    }))
}

fn terminal_argv(preferred: &str, installed: impl Fn(&str) -> bool) -> Vec<String> {
    if let Ok(argv) = split_command(preferred)
        && valid_argv(&Value::from(argv.clone()), false)
        && installed(&argv[0])
    {
        return argv;
    }
    let known = [
        "kitty",
        "foot",
        "alacritty",
        "gnome-terminal",
        "konsole",
        "x-terminal-emulator",
        "xterm",
    ];
    let found = known.into_iter().find(|program| installed(program));
    vec![found.unwrap_or("x-terminal-emulator").to_owned()]
}

fn config_with_terminal(argv: Vec<String>) -> Config {
    let niri = |action: &str| Step::Niri {
        action: action.to_owned(),
        args: Some(Vec::new()),
    };
    let control = |key: &str| Step::Shortcut {
        keys: vec!["CTRL".to_owned(), key.to_owned()],
    };
    let actions: IndexMap<String, Action> = [
        ("overview", "Overview", niri("toggle-overview")),
        ("screenshot", "Screenshot", niri("screenshot")),
        ("terminal", "Terminal", Step::Command { argv }),
        (
            "workspace-next",
            "Next workspace",
            niri("focus-workspace-down"),
        ),
        ("paste", "Paste", control("V")),
        ("copy", "Copy", control("C")),
        ("undo", "Undo", control("Z")),
        (
            "workspace-previous",
            "Previous workspace",
            niri("focus-workspace-up"),
        ),
    ]
    .into_iter()
    .map(|(id, label, step)| {
        let action = Action {
            label: label.to_owned(),
            icon: None,
            steps: vec![step],
            adjustment: None,
            toggle_steps: None,
            app_id: None,
        };
        (id.to_owned(), action)
    })
    .collect();
    Config {
        version: 1,
        ring: actions.keys().cloned().collect(),
        actions,
        button_bindings: IndexMap::new(),
        ring_button: Some(416),
        haptic_feedback: true,
        ring_groups: None,
        assignment_profiles: None,
        active_profiles: None,
        ring_scale: None,
        ring_motion_gain: None,
        ring_deadzone: None,
        haptic_events: None,
        haptic_waveforms: None,
        haptic_power_save: None,
        appearance: None,
        autostart: None,
        background: None,
        resume_integration: None,
        adapt_to_app: None,
        thumb_wheel: None,
    }
}

/// The path of an executable, searched on `$PATH` unless `program` has a directory.
pub fn which(program: &str) -> Option<PathBuf> {
    let executable = |path: &Path| {
        fs::metadata(path)
            .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return Some(PathBuf::from(program)).filter(|path| executable(path));
    }
    if program.is_empty() {
        return None;
    }
    let directories = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    std::env::split_paths(&directories)
        .map(|directory| directory.join(program))
        .find(|path| executable(path))
}

/// Split a command line into arguments with POSIX quoting, without any expansion.
pub fn split_command(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (None, '\'' | '"') => {
                quote = Some(character);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => {
                let Some(next) = characters.next() else {
                    bail!("No escaped character");
                };
                let word = word.get_or_insert_default();
                if quote.is_some() && !matches!(next, '\\' | '"') {
                    word.push('\\');
                }
                word.push(next);
            }
            (None, ' ' | '\t' | '\r' | '\n') => words.extend(word.take()),
            _ => word.get_or_insert_default().push(character),
        }
    }
    ensure!(quote.is_none(), "No closing quotation");
    words.extend(word);
    Ok(words)
}

/// Quote text for a message like Python's `repr`, which the messages of 0.2 used.
pub fn quoted(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            _ if character == quote => result.extend(['\\', character]),
            _ if printable(character) => result.push(character),
            _ => match u32::from(character) {
                code @ 0..=0xff => result += &format!("\\x{code:02x}"),
                code @ 0x100..=0xffff => result += &format!("\\u{code:04x}"),
                code => result += &format!("\\U{code:08x}"),
            },
        }
    }
    result.push(quote);
    result
}

/// Not a control, format, private-use or separator character, except for the space.
///
/// Python also refused characters that its Unicode version did not know yet. A table of those
/// would only age, and the standard library's own (behind `{:?}`) refuses combining marks.
fn printable(character: char) -> bool {
    character == ' '
        || !(character.is_control()
            || character.is_whitespace()
            || matches!(character,
                '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
                | '\u{890}'..='\u{891}' | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{e000}'..='\u{f8ff}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'
                | '\u{f0000}'..='\u{10ffff}'))
}

/// Whether text can be shown on one line and has `1..=maximum` characters.
pub fn plain_string(text: &str, maximum: usize) -> bool {
    (1..=maximum).contains(&text.chars().count()) && text.chars().all(printable)
}

/// 1-64 lowercase letters, digits, hyphens or underscores, beginning with a letter or digit.
pub fn valid_action_id(id: &str) -> bool {
    id.len() <= 64
        && !id.starts_with(['-', '_'])
        && !id.is_empty()
        && id
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// The ID of an installed application: a `.desktop` file name without a directory.
pub fn valid_desktop_id(id: &str) -> bool {
    id.chars().count() > ".desktop".len()
        && plain_string(id, 256)
        && id.ends_with(".desktop")
        && !id.contains(['/', '\\'])
}

fn valid_theme_icon(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn valid_niri_action(name: &str) -> bool {
    name.len() <= 80
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// The Linux key codes of a shortcut's 1-8 key names, in order.
pub fn key_codes<S: AsRef<str>>(keys: &[S]) -> Result<Vec<u16>> {
    ensure!(
        (1..=8).contains(&keys.len()),
        "A shortcut needs 1–8 key names, such as [\"CTRL\", \"C\"]."
    );
    let mut result = Vec::new();
    for key in keys {
        let key = key.as_ref();
        let Some(code) = key_code(key) else {
            bail!(
                "Unknown shortcut key {}; use Linux KEY_* names or CTRL, ALT, SHIFT, SUPER.",
                quoted(key)
            );
        };
        ensure!(
            !result.contains(&code),
            "A shortcut cannot contain the same key twice."
        );
        result.push(code);
    }
    Ok(result)
}

/// The code of a Linux `KEY_*` name, with or without the prefix, or of a common alias.
pub fn key_code(key: &str) -> Option<u16> {
    let upper = key.to_uppercase();
    let name = upper.strip_prefix("KEY_").unwrap_or(&upper);
    let name = match name {
        "CTRL" | "CONTROL" => "LEFTCTRL",
        "SHIFT" => "LEFTSHIFT",
        "ALT" => "LEFTALT",
        "SUPER" | "META" | "WIN" => "LEFTMETA",
        "RETURN" => "ENTER",
        "PGUP" => "PAGEUP",
        "PGDN" => "PAGEDOWN",
        "DEL" => "DELETE",
        "RESERVED" | "UNKNOWN" => return None,
        _ => name,
    };
    if let Ok(code) = format!("KEY_{name}").parse::<KeyCode>() {
        return Some(code.code());
    }
    // Numbered families and names of newer kernels, which the evdev crate does not know.
    let numbered = |prefix: &str, last: u16, base: u16| {
        let digits = name.strip_prefix(prefix)?;
        let number: u16 = digits.parse().ok()?;
        ((1..=last).contains(&number) && digits == number.to_string()).then_some(base + number)
    };
    numbered("MACRO", 30, 655)
        .or_else(|| numbered("MACRO_PRESET", 3, 690))
        .or_else(|| numbered("KBD_LCD_MENU", 5, 695))
        .or_else(|| {
            let other = OTHER_KEYS.iter().find(|(other, _)| *other == name);
            other.map(|(_, code)| *code)
        })
}

const OTHER_KEYS: [(&str, u16); 44] = [
    ("MIN_INTERESTING", 113),
    ("HANGUEL", 122),
    ("SCREENLOCK", 152),
    ("ALL_APPLICATIONS", 204),
    ("BRIGHTNESS_ZERO", 244),
    ("WIMAX", 246),
    ("ASPECT_RATIO", 375),
    ("BRIGHTNESS_TOGGLE", 431),
    ("NOTIFICATION_CENTER", 444),
    ("LINK_PHONE", 447),
    ("FN_RIGHT_SHIFT", 485),
    ("ROTATE_LOCK_TOGGLE", 561),
    ("REFRESH_RATE_TOGGLE", 562),
    ("EMOJI_PICKER", 585),
    ("DICTATE", 586),
    ("CAMERA_ACCESS_ENABLE", 587),
    ("CAMERA_ACCESS_DISABLE", 588),
    ("CAMERA_ACCESS_TOGGLE", 589),
    ("ACCESSIBILITY", 590),
    ("DO_NOT_DISTURB", 591),
    ("EPRIVACY_SCREEN_ON", 594),
    ("EPRIVACY_SCREEN_OFF", 595),
    ("ACTION_ON_SELECTION", 596),
    ("CONTEXTUAL_INSERT", 597),
    ("CONTEXTUAL_QUERY", 598),
    ("NEXT_ELEMENT", 635),
    ("PREVIOUS_ELEMENT", 636),
    ("AUTOPILOT_ENGAGE_TOGGLE", 637),
    ("MARK_WAYPOINT", 638),
    ("SOS", 639),
    ("NAV_CHART", 640),
    ("FISHING_CHART", 641),
    ("SINGLE_RANGE_RADAR", 642),
    ("DUAL_RANGE_RADAR", 643),
    ("RADAR_OVERLAY", 644),
    ("TRADITIONAL_SONAR", 645),
    ("CLEARVU_SONAR", 646),
    ("SIDEVU_SONAR", 647),
    ("NAV_INFO", 648),
    ("BRIGHTNESS_MENU", 649),
    ("MACRO_RECORD_START", 688),
    ("MACRO_RECORD_STOP", 689),
    ("MACRO_PRESET_CYCLE", 690),
    ("PERFORMANCE", 701),
];

fn invalid(message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("Invalid desktop configuration: {message}")
}

fn check(valid: bool, message: impl FnOnce() -> String) -> Result<()> {
    if valid {
        Ok(())
    } else {
        Err(invalid(message()))
    }
}

/// The object `value`, if it has all `required` fields and no other than the `optional` ones.
fn fields<'a>(
    value: &'a Value,
    required: &[&str],
    optional: &[&str],
    location: &str,
) -> Result<&'a Map<String, Value>> {
    let Some(object) = value
        .as_object()
        .filter(|object| required.iter().all(|name| object.contains_key(*name)))
    else {
        return Err(invalid(format!(
            "{location} requires {}.",
            required.join(", ")
        )));
    };
    let mut extra: Vec<&str> = object.keys().map(String::as_str).collect();
    extra.retain(|name| !required.contains(name) && !optional.contains(name));
    extra.sort_unstable();
    check(extra.is_empty(), || {
        format!("unknown field in {location}: {}.", extra.join(", "))
    })?;
    Ok(object)
}

fn valid_argv(value: &Value, allow_empty: bool) -> bool {
    let Some(parts) = value.as_array() else {
        return false;
    };
    // Python's `strip` also removes the four information separators.
    let blank = |text: &str| {
        text.chars()
            .all(|c| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
    };
    parts.len() <= 64
        && parts.iter().all(|part| {
            part.as_str()
                .is_some_and(|part| part.chars().count() <= 4096 && !part.contains('\0'))
        })
        && (allow_empty
            || parts
                .first()
                .and_then(Value::as_str)
                .is_some_and(|p| !blank(p)))
}

fn plain_value(value: &Value, maximum: usize) -> bool {
    value
        .as_str()
        .is_some_and(|text| plain_string(text, maximum))
}

/// Whether the text of `value` names a unit variant of `T`.
fn names<T: for<'de> Deserialize<'de>>(value: &Value) -> bool {
    value.is_string() && T::deserialize(value).is_ok()
}

fn within(value: &Value, minimum: i64, maximum: i64) -> bool {
    value
        .as_i64()
        .is_some_and(|value| (minimum..=maximum).contains(&value))
}

fn validate_steps(steps: &Value, action_id: &str) -> Result<()> {
    let steps = steps
        .as_array()
        .filter(|steps| (1..=MAX_STEPS).contains(&steps.len()))
        .ok_or_else(|| invalid(format!("action {action_id} needs 1–{MAX_STEPS} steps.")))?;
    let mut delay = 0;
    for (index, step) in steps.iter().enumerate() {
        let index = index + 1;
        let Some(kind) = step.get("type").and_then(Value::as_str) else {
            return Err(invalid(format!(
                "step {index} of {action_id} needs a type."
            )));
        };
        let location = &format!("{kind} step {index} of {action_id}");
        match kind {
            "niri" => {
                let step = fields(step, &["type", "action"], &["args"], location)?;
                let action = step["action"].as_str().unwrap_or_default();
                check(
                    valid_niri_action(action) && !matches!(action, "spawn" | "spawn-sh"),
                    || {
                        format!(
                            "{location} needs a niri action name; use an application or command step to launch applications."
                        )
                    },
                )?;
                check(
                    step.get("args").is_none_or(|args| valid_argv(args, true)),
                    || format!("{location} args must be an array of strings."),
                )?;
            }
            "command" => {
                let step = fields(step, &["type", "argv"], &[], location)?;
                check(valid_argv(&step["argv"], false), || {
                    format!("{location} argv must be a nonempty array of at most 64 arguments.")
                })?;
            }
            "application" => {
                let step = fields(step, &["type", "desktop_id"], &[], location)?;
                check(
                    step["desktop_id"].as_str().is_some_and(valid_desktop_id),
                    || {
                        format!(
                            "{location} needs an installed application ID ending in .desktop, without a directory path."
                        )
                    },
                )?;
            }
            "shortcut" => {
                let step = fields(step, &["type", "keys"], &[], location)?;
                // Anything but an array of strings gets the message for an empty shortcut.
                let keys: Option<Vec<&str>> = step["keys"]
                    .as_array()
                    .and_then(|keys| keys.iter().map(Value::as_str).collect());
                key_codes(&keys.unwrap_or_default())
                    .map_err(|error| invalid(format!("{location}: {error}")))?;
            }
            "text" => {
                let step = fields(step, &["type", "text"], &[], location)?;
                check(
                    step["text"].as_str().is_some_and(|text| {
                        (1..=65_536).contains(&text.chars().count()) && !text.contains('\0')
                    }),
                    || format!("{location} needs 1–65536 characters without NUL bytes."),
                )?;
            }
            "date" => {
                let step = fields(step, &["type", "format"], &[], location)?;
                check(names::<DateFormat>(&step["format"]), || {
                    format!("{location} needs a supported date format.")
                })?;
            }
            "pointer" => validate_pointer(step)?,
            "clipboard" => {
                let step = fields(step, &["type", "operation"], &[], location)?;
                check(names::<ClipboardOperation>(&step["operation"]), || {
                    format!("{location} needs a supported clipboard operation.")
                })?;
            }
            "local" => match step.get("operation").and_then(Value::as_str) {
                Some("switch-profile") => {
                    let step = fields(step, &["type", "operation", "profile_id"], &[], location)?;
                    check(
                        step["profile_id"].as_str().is_some_and(valid_action_id),
                        || format!("{location} needs a profile ID."),
                    )?;
                }
                Some("adapt-to-app") => {
                    let step = fields(step, &["type", "operation", "enabled"], &[], location)?;
                    check(step["enabled"].is_boolean(), || {
                        format!("{location} enabled must be true or false.")
                    })?;
                }
                Some("stopwatch" | "tap-tempo" | "bell") => {
                    fields(step, &["type", "operation"], &[], location)?;
                }
                _ => {
                    return Err(invalid(format!(
                        "{location} needs a supported local operation."
                    )));
                }
            },
            "delay" => {
                let step = fields(step, &["type", "milliseconds"], &[], location)?;
                let value = &step["milliseconds"];
                check(within(value, 0, MAX_DELAY_MS.into()), || {
                    format!("{location} must be 0–{MAX_DELAY_MS} milliseconds.")
                })?;
                delay += value.as_i64().unwrap_or_default();
            }
            _ => {
                return Err(invalid(format!("unsupported step type {}.", quoted(kind))));
            }
        }
    }
    check(delay <= MAX_TOTAL_DELAY_MS.into(), || {
        format!("action {action_id} has more than {MAX_TOTAL_DELAY_MS} milliseconds of delays.")
    })
}

fn validate_pointer(step: &Value) -> Result<()> {
    let operation = step.get("operation").and_then(Value::as_str);
    let names = match operation {
        Some("click") => ["button", "count"],
        Some("move") => ["dx", "dy"],
        Some("scroll") => ["horizontal", "vertical"],
        _ => [""; 2],
    };
    let values = names.map(|name| step.get(name));
    let (Some(operation), [Some(first), Some(second)], Some(4)) =
        (operation, values, step.as_object().map(Map::len))
    else {
        bail!("Pointer steps need a finite click, move or scroll operation with its exact fields.");
    };
    if operation == "click" {
        ensure!(
            self::names::<PointerButton>(first) && within(second, 1, 2),
            "Pointer clicks need left, right or middle and count 1 or 2."
        );
        return Ok(());
    }
    let bound = if operation == "move" { 4096 } else { 20 };
    ensure!(
        within(first, -bound, bound)
            && within(second, -bound, bound)
            && (first.as_i64() != Some(0) || second.as_i64() != Some(0)),
        "Pointer {operation} needs nonzero bounded integer values (±{bound})."
    );
    Ok(())
}

/// The trigger in a valid `ring_button` field.
fn validate_trigger(value: &Value) -> Result<Option<u16>> {
    let cid = BUTTON_IDS
        .into_iter()
        .find(|cid| value.as_i64() == Some((*cid).into()));
    check(value.is_null() || cid.is_some(), || {
        "ring_button must be null or one of 82, 83, 86, 195, 196 or 416.".to_owned()
    })?;
    Ok(cid)
}

/// The assignments of the document or of one profile.
fn validate_assignments(
    config: &Map<String, Value>,
    actions: &Map<String, Value>,
    trigger: Option<u16>,
) -> Result<()> {
    let known = |id: &Value| id.as_str().is_some_and(|id| actions.contains_key(id));
    // The listener never reports thumb rotation to the controller, so an assignment would silently do nothing.
    check(config.get("thumb_wheel").is_none_or(Value::is_null), || {
        "thumb_wheel assignments are not supported yet; set thumb_wheel to null or remove it."
            .to_owned()
    })?;
    check(
        config["ring"]
            .as_array()
            .is_some_and(|ring| ring.len() == 8 && ring.iter().all(known)),
        || "ring must contain exactly eight existing action IDs.".to_owned(),
    )?;
    if let Some(groups) = config.get("ring_groups") {
        let groups = groups.as_object().ok_or_else(|| {
            invalid("ring_groups must map ring positions 0–7 to lists of action IDs.")
        })?;
        for (position, children) in groups {
            check(matches!(position.as_bytes(), [b'0'..=b'7']), || {
                "ring_groups positions must be decimal strings from 0 to 7.".to_owned()
            })?;
            let children = children
                .as_array()
                .filter(|children| {
                    (1..=MAX_GROUP_ACTIONS).contains(&children.len()) && children.iter().all(known)
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "ring group {position} needs 1–{MAX_GROUP_ACTIONS} existing action IDs."
                    ))
                })?;
            let distinct: HashSet<_> = children.iter().filter_map(Value::as_str).collect();
            check(distinct.len() == children.len(), || {
                format!("ring group {position} cannot repeat an action ID.")
            })?;
        }
    }
    let bindings = config["button_bindings"]
        .as_object()
        .ok_or_else(|| invalid("button_bindings must map decimal button IDs to action IDs."))?;
    for (button, action_id) in bindings {
        let supported = BUTTON_IDS
            .into_iter()
            .any(|cid| Some(cid) != trigger && *button == cid.to_string());
        check(supported && known(action_id), || {
            "button_bindings must use an existing action and a supported button distinct from ring_button."
                .to_owned()
        })?;
    }
    Ok(())
}

fn validate_action(document: &Map<String, Value>, action_id: &str, action: &Value) -> Result<()> {
    check(valid_action_id(action_id), || {
        "action IDs must be 1–64 lowercase letters, numbers, hyphens or underscores.".to_owned()
    })?;
    let action = fields(
        action,
        &["label", "steps"],
        &["app_id", "icon", "adjustment", "toggle_steps"],
        &format!("action {action_id}"),
    )?;
    check(plain_value(&action["label"], 80), || {
        format!("action {action_id} needs a label of 1–80 printable characters.")
    })?;
    check(
        action.get("app_id").is_none_or(|id| plain_value(id, 256)),
        || format!("action {action_id} needs a nonempty exact app_id condition."),
    )?;
    check(
        action
            .get("icon")
            .is_none_or(|icon| icon.as_str().is_some_and(valid_theme_icon)),
        || {
            format!(
                "action {action_id} needs a theme icon name of 1–128 letters, digits, dots, hyphens or underscores."
            )
        },
    )?;
    let mut branches = vec![&action["steps"]];
    let toggles = action.get("toggle_steps");
    let toggles = toggles.map_or(Some(&[][..]), |value| {
        let lists = value.as_array()?;
        (1..=7).contains(&lists.len()).then_some(&lists[..])
    });
    let toggles = toggles.ok_or_else(|| {
        invalid(format!(
            "action {action_id} needs 1–7 extra toggle step lists."
        ))
    })?;
    if let Some(adjustment) = action.get("adjustment") {
        let location = format!("adjustment of {action_id}");
        branches.extend(fields(adjustment, &["increase", "decrease"], &[], &location)?.values());
    }
    branches.extend(toggles);
    for steps in &branches {
        validate_steps(steps, action_id)?;
    }
    let profiles = document.get("assignment_profiles");
    let missing = branches
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter(|step| step["type"] == "local")
        .filter_map(|step| step.get("profile_id")?.as_str())
        .any(|id| profiles.and_then(|profiles| profiles.get(id)).is_none());
    check(!missing, || {
        format!("action {action_id} references a missing assignment profile.")
    })
}

fn validate_preferences(document: &Map<String, Value>) -> Result<()> {
    for flag in [
        "haptic_feedback",
        "haptic_power_save",
        "autostart",
        "background",
        "resume_integration",
        "adapt_to_app",
    ] {
        check(document.get(flag).is_none_or(Value::is_boolean), || {
            format!("{flag} must be true or false.")
        })?;
    }
    check(
        document
            .get("ring_scale")
            .is_none_or(|scale| within(scale, 75, 150)),
        || "ring_scale must be an integer from 75 to 150.".to_owned(),
    )?;
    for (field, minimum, maximum, range) in [
        ("ring_motion_gain", 0.1, 2.0, "0.1 to 2.0"),
        ("ring_deadzone", 8.0, 80.0, "8 to 80"),
    ] {
        let valid = |value: &Value| {
            value
                .as_f64()
                .is_some_and(|value| (minimum..=maximum).contains(&value))
        };
        check(document.get(field).is_none_or(valid), || {
            format!("{field} must be a finite number from {range}.")
        })?;
    }
    check(
        document.get("appearance").is_none_or(names::<Appearance>),
        || "appearance must be system, light or dark.".to_owned(),
    )?;
    for (field, valid, message) in [
        (
            "haptic_events",
            Value::is_boolean as fn(&Value) -> bool,
            "values must be true or false.",
        ),
        (
            "haptic_waveforms",
            |value| within(value, 0, 255),
            "values must be integers from 0 to 255.",
        ),
    ] {
        let Some(values) = document.get(field) else {
            continue;
        };
        let values = values
            .as_object()
            .filter(|values| {
                let known =
                    |key: &String| matches!(key.as_str(), "open" | "hover" | "select" | "complete");
                values.keys().all(known)
            })
            .ok_or_else(|| {
                invalid(format!(
                    "{field} must map open, hover, select or complete to values."
                ))
            })?;
        check(values.values().all(valid), || format!("{field} {message}"))?;
    }
    Ok(())
}

fn validate_profiles(
    document: &Map<String, Value>,
    actions: &Map<String, Value>,
    root_trigger: Option<u16>,
) -> Result<()> {
    let bounded = |value: &Value| {
        value
            .as_object()
            .is_some_and(|map| map.len() <= MAX_ASSIGNMENT_PROFILES)
    };
    let profiles = document.get("assignment_profiles");
    check(profiles.is_none_or(bounded), || {
        format!("assignment_profiles must contain at most {MAX_ASSIGNMENT_PROFILES} profiles.")
    })?;
    for (profile_id, profile) in profiles.and_then(Value::as_object).into_iter().flatten() {
        check(valid_action_id(profile_id), || {
            "assignment profile IDs must use the action ID syntax.".to_owned()
        })?;
        let profile = fields(
            profile,
            &["label", "app_id", "ring", "button_bindings"],
            &["ring_groups", "ring_button", "thumb_wheel"],
            &format!("profile {profile_id}"),
        )?;
        check(
            plain_value(&profile["label"], 80) && plain_value(&profile["app_id"], 256),
            || {
                format!(
                    "profile {profile_id} needs a printable label of 1–80 and app_id of 1–256 characters."
                )
            },
        )?;
        let trigger = match profile.get("ring_button") {
            Some(value) => validate_trigger(value)?,
            None => root_trigger,
        };
        validate_assignments(profile, actions, trigger)?;
    }
    let Some(active) = document.get("active_profiles") else {
        return Ok(());
    };
    let profiles =
        profiles.ok_or_else(|| invalid("active_profiles requires assignment_profiles."))?;
    check(bounded(active), || {
        format!(
            "active_profiles must map at most {MAX_ASSIGNMENT_PROFILES} exact app IDs to profile IDs."
        )
    })?;
    for (app_id, profile_id) in active.as_object().into_iter().flatten() {
        let profile = profile_id.as_str().and_then(|id| profiles.get(id));
        check(
            plain_string(app_id, 256)
                && profile.is_some_and(|profile| profile["app_id"] == app_id.as_str()),
            || {
                "active_profiles must reference an existing profile with the same exact app_id."
                    .to_owned()
            },
        )?;
    }
    Ok(())
}

/// Bytes that Python's `", "` and `": "` separators add to compact JSON. The size limit has
/// always counted them, and 0.2 must accept every document that this version saves.
fn separator_spaces(value: &Value) -> usize {
    match value {
        Value::Array(items) => {
            items.len().saturating_sub(1) + items.iter().map(separator_spaces).sum::<usize>()
        }
        Value::Object(items) => {
            (2 * items.len()).saturating_sub(1)
                + items.values().map(separator_spaces).sum::<usize>()
        }
        _ => 0,
    }
}

/// Validate an entire plain JSON document before it is saved or any action is run.
pub fn validate_document(document: &Value) -> Result<()> {
    let config = fields(
        document,
        &[
            "version",
            "ring",
            "actions",
            "button_bindings",
            "ring_button",
            "haptic_feedback",
        ],
        &[
            "ring_groups",
            "assignment_profiles",
            "active_profiles",
            "ring_scale",
            "ring_motion_gain",
            "ring_deadzone",
            "haptic_events",
            "haptic_waveforms",
            "haptic_power_save",
            "appearance",
            "autostart",
            "background",
            "resume_integration",
            "adapt_to_app",
            "thumb_wheel",
        ],
        "document",
    )?;
    check(within(&config["version"], 1, 1), || {
        "only version 1 is supported.".to_owned()
    })?;
    let actions = config["actions"]
        .as_object()
        .filter(|actions| (1..=MAX_ACTIONS).contains(&actions.len()))
        .ok_or_else(|| invalid(format!("actions must contain 1–{MAX_ACTIONS} entries.")))?;
    for (action_id, action) in actions {
        validate_action(config, action_id, action)?;
    }
    let trigger = validate_trigger(&config["ring_button"])?;
    validate_assignments(config, actions, trigger)?;
    validate_preferences(config)?;
    validate_profiles(config, actions, trigger)?;
    let size = serde_json::to_vec(document)?.len() + separator_spaces(document);
    check(size as u64 <= MAX_CONFIG_BYTES, || {
        "document exceeds 1 MiB.".to_owned()
    })
}

/// Validate a document that was changed in memory.
pub fn validate_config(config: &Config) -> Result<()> {
    validate_document(&serde_json::to_value(config).map_err(invalid)?)
}

/// The profile that is active for an application, else the General one; `None` is the document's
/// own assignments. This is an explicit editing scope, independent of runtime adaptation.
pub fn assignment_scope<'a>(
    config: &'a Config,
    app_id: Option<&str>,
) -> Option<(&'a str, &'a Profile)> {
    let active = config.active_profiles.as_ref()?;
    let id = app_id
        .and_then(|app_id| active.get(app_id))
        .or_else(|| active.get("*"))?;
    let profiles = config.assignment_profiles.as_ref()?;
    profiles
        .get_key_value(id)
        .map(|(id, profile)| (id.as_str(), profile))
}

/// Run a `switch-profile` or `adapt-to-app` step on the document (the caller holds the lock).
/// `app_id` is the application that had the focus when the action started.
pub fn apply_local_assignment(
    document: &mut Config,
    step: &LocalStep,
    app_id: Option<&str>,
) -> Result<()> {
    let profile_id = match step {
        LocalStep::AdaptToApp { enabled } => {
            document.adapt_to_app = Some(*enabled);
            return Ok(());
        }
        LocalStep::SwitchProfile { profile_id } => profile_id,
        _ => bail!("This local operation does not change the assignments."),
    };
    let scope = document
        .assignment_profiles
        .as_ref()
        .and_then(|profiles| profiles.get(profile_id))
        .map(|profile| profile.app_id.clone())
        .context("The assignment profile no longer exists.")?;
    let adapting = document.adapt_to_app.unwrap_or(true);
    let exact = app_id.is_some_and(|app_id| !app_id.is_empty() && app_id == scope);
    let active = document.active_profiles.as_ref();
    let has_own = app_id
        .zip(active)
        .is_some_and(|(app_id, active)| active.contains_key(app_id));
    ensure!(
        (adapting && exact) || (scope == "*" && !(adapting && has_own)),
        "This assignment profile is incompatible with the originating application context."
    );
    document
        .active_profiles
        .get_or_insert_default()
        .insert(scope, profile_id.clone());
    Ok(())
}

/// What a button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonAssignment {
    /// Its own function.
    Default,
    ShowRing,
    /// An action ID.
    Action(String),
}

/// Where an assignment is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignmentTarget<'a> {
    /// The document itself, whatever profile is active.
    Root,
    /// The scope that [`assignment_scope`] selects for this application.
    App(Option<&'a str>),
}

/// Change one scope. An invalid result leaves the document as it was.
pub fn set_button_assignment(
    document: &mut Config,
    cid: u16,
    assignment: ButtonAssignment,
    target: AssignmentTarget,
) -> Result<()> {
    check(BUTTON_IDS.contains(&cid), || {
        "unsupported assignment button.".to_owned()
    })?;
    let mut candidate = document.clone();
    let profile_id = match target {
        AssignmentTarget::Root => None,
        AssignmentTarget::App(app_id) => {
            assignment_scope(document, app_id).map(|(id, _)| id.to_owned())
        }
    };
    let root_trigger = candidate.ring_button;
    let profile = profile_id.and_then(|id| candidate.assignment_profiles.as_mut()?.get_mut(&id));
    let trigger = match &profile {
        Some(profile) => profile.ring_button.unwrap_or(root_trigger),
        None => root_trigger,
    };
    let new_trigger = if assignment == ButtonAssignment::ShowRing {
        Some(cid)
    } else {
        trigger.filter(|trigger| *trigger != cid)
    };
    let bindings = match profile {
        Some(profile) => {
            // Keep inheriting the document's trigger unless this change needs another one.
            if new_trigger != trigger || assignment == ButtonAssignment::ShowRing {
                profile.ring_button = Some(new_trigger);
            }
            &mut profile.button_bindings
        }
        None => {
            candidate.ring_button = new_trigger;
            &mut candidate.button_bindings
        }
    };
    match assignment {
        ButtonAssignment::Action(action_id) => {
            bindings.insert(cid, action_id);
        }
        ButtonAssignment::Default | ButtonAssignment::ShowRing => {
            bindings.shift_remove(&cid);
        }
    }
    validate_config(&candidate)?;
    *document = candidate;
    Ok(())
}

/// A copy of the document whose own assignments are those in effect for an application.
/// `for_editing` ignores that adaptation to applications may be off.
pub fn resolve_config(config: &Config, app_id: Option<&str>, for_editing: bool) -> Result<Config> {
    validate_config(config)?;
    let mut resolved = config.clone();
    let adapting = for_editing || config.adapt_to_app.unwrap_or(true);
    let Some((_, profile)) = assignment_scope(config, app_id.filter(|_| adapting)) else {
        return Ok(resolved);
    };
    // Other profiles must still inherit the persisted root in this detached
    // complete document when its effective root takes a profile override.
    for value in resolved
        .assignment_profiles
        .iter_mut()
        .flat_map(IndexMap::values_mut)
    {
        value.ring_button.get_or_insert(config.ring_button);
        value.thumb_wheel = Some(());
    }
    resolved.ring = profile.ring.clone();
    resolved.button_bindings = profile.button_bindings.clone();
    resolved.ring_button = profile.ring_button.unwrap_or(config.ring_button);
    resolved.thumb_wheel = Some(());
    resolved.ring_groups = profile.ring_groups.clone();
    Ok(resolved)
}

/// `desktop.json`. Every change is made under a lock that 0.2 shares.
#[derive(Clone, Debug)]
pub struct DesktopConfigStore {
    pub path: PathBuf,
}

impl Default for DesktopConfigStore {
    fn default() -> Self {
        Self::new(storage::config_dir().join("desktop.json"))
    }
}

impl DesktopConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The saved document, or the defaults if there is none.
    pub fn read(&self) -> Result<Config> {
        let read = || {
            let file = match File::open(&self.path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(default_config());
                }
                Err(error) => return Err(error.into()),
            };
            let raw = storage::read_bounded(file, MAX_CONFIG_BYTES)?
                .context("Desktop configuration exceeds 1 MiB.")?;
            Config::from_json(&raw)
        };
        read().map_err(|error| anyhow!("Cannot read {}: {error}", self.path.display()))
    }

    pub fn save(&self, config: &Config) -> Result<()> {
        validate_config(config)?;
        let _lock = self.lock()?;
        self.write(config)
    }

    /// Change the latest document under its file lock and return the saved copy.
    ///
    /// An error from `mutate`, an invalid result or an unreadable document leaves the existing
    /// file intact. `mutate` must not call `save` or `update` for the same file.
    pub fn update(&self, mutate: impl FnOnce(&mut Config) -> Result<()>) -> Result<Config> {
        let _lock = self.lock()?;
        let mut config = self.read()?;
        mutate(&mut config)?;
        validate_config(&config)?;
        self.write(&config)?;
        Ok(config)
    }

    fn lock(&self) -> Result<storage::FileLock> {
        if let Some(directory) = self.path.parent() {
            storage::create_dir(directory).map_err(|error| self.cannot_save(error))?;
        }
        let mut path = self.path.clone().into_os_string();
        path.push(".lock");
        storage::file_lock(&storage::link_target(Path::new(&path)), true)
            .map_err(|error| self.cannot_save(error))
    }

    fn write(&self, config: &Config) -> Result<()> {
        let mut text = serde_json::to_string_pretty(config)?;
        // Validation measured the compact form; `read` limits the file with its final newline.
        if text.len() as u64 >= MAX_CONFIG_BYTES {
            text = serde_json::to_string(config)?;
        }
        storage::atomic_write(&storage::link_target(&self.path), &text)
            .map_err(|error| self.cannot_save(error))
    }

    fn cannot_save(&self, error: impl std::fmt::Display) -> anyhow::Error {
        anyhow!("Cannot save {}: {error}", self.path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_is_split_into_literal_arguments() {
        let all = |_: &str| true;
        assert_eq!(
            terminal_argv("kitty --title \"hello $(touch nope)\"", all),
            ["kitty", "--title", "hello $(touch nope)"]
        );
        let only = |known: &'static str| move |program: &str| program == known;
        for preferred in ["", "\"unclosed", "'  '", "missing --flag"] {
            assert_eq!(terminal_argv(preferred, only("foot")), ["foot"]);
        }
        assert_eq!(terminal_argv("", |_| false), ["x-terminal-emulator"]);
    }
}

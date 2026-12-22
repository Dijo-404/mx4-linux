//! Keys, text and the clipboard for the focused window.
//!
//! On compatible Wayland desktops `wtype` sends shortcuts and Unicode text without a privileged
//! device. Other desktops, and desktop-level keys such as Super or volume, use one uinput keyboard
//! that is created when it is first needed.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode};

use crate::config::{self, ClipboardOperation, key_codes};
use crate::execute::Guard;
use crate::utilities;

/// Find the optional Wayland typing helper, on `$PATH` or beside this program.
pub fn find_wtype() -> Option<PathBuf> {
    env::var_os("WAYLAND_DISPLAY").filter(|display| !display.is_empty())?;
    config::which("wtype").or_else(|| wtype_beside(&env::current_exe().ok()?))
}

fn wtype_beside(program: &Path) -> Option<PathBuf> {
    config::which(program.with_file_name("wtype").to_str()?)
}

trait Keyboard: Send {
    /// Press (true) or release one key and report it.
    fn key(&mut self, code: u16, pressed: bool) -> io::Result<()>;
}

impl Keyboard for VirtualDevice {
    fn key(&mut self, code: u16, pressed: bool) -> io::Result<()> {
        self.emit(&[InputEvent::new(EventType::KEY.0, code, pressed.into())])
    }
}

/// Every key that a shortcut can name. Buttons would make the desktop see a mouse or joystick.
fn keyboard_keys() -> AttributeSet<KeyCode> {
    (1..0x2ff)
        .filter(|code| !matches!(code, 0x100..=0x15f | 0x220..=0x22f | 0x2c0..=0x2e7))
        .map(KeyCode::new)
        .collect()
}

fn open_keyboard() -> io::Result<Box<dyn Keyboard>> {
    let device = VirtualDevice::builder()?
        .name("MX4 Linux Smart Actions Keyboard")
        .with_keys(&keyboard_keys())?
        .build()?;
    Ok(Box::new(device))
}

/// The ways to send input. Dropping it, or [`Input::close`], removes the virtual keyboard.
pub struct Input {
    wtype: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    open: Box<dyn Fn() -> io::Result<Box<dyn Keyboard>> + Send + Sync>,
    /// Where wl-copy and wl-paste are; empty for `$PATH`.
    helpers: PathBuf,
    /// Kept between actions: a new device per press can lose its first key.
    keyboard: Mutex<Option<Box<dyn Keyboard>>>,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            wtype: Box::new(find_wtype),
            open: Box::new(open_keyboard),
            helpers: PathBuf::new(),
            keyboard: Mutex::new(None),
        }
    }
}

impl Input {
    pub fn close(&self) {
        *self.keyboard.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Press the keys in order and release them in reverse.
    pub fn shortcut(&self, keys: &[String], guard: &Guard) -> Result<()> {
        let codes = key_codes(keys)?;
        let wtype = (self.wtype)();
        if let Some(program) = &wtype
            && let Some(arguments) = wtype_arguments(&codes)
        {
            guard.check()?;
            utilities::run(
                "wtype",
                Command::new(program).args(arguments),
                guard.timeout(),
            )?;
            return guard.check();
        }

        let mut slot = self.keyboard.lock().unwrap_or_else(PoisonError::into_inner);
        let keyboard = match &mut *slot {
            Some(keyboard) => keyboard,
            None => {
                let keyboard = (self.open)().map_err(|_| no_keyboard(keys, wtype.is_some()))?;
                let keyboard = slot.insert(keyboard);
                // A new keyboard needs to reach the compositor before its first key.
                guard.delay(Duration::from_millis(200))?;
                keyboard
            }
        };
        let mut pressed = 0;
        let mut press = || {
            for code in &codes {
                guard.check()?;
                pressed += 1; // Even if this fails: the key may have gone out before its report.
                keyboard.key(*code, true)?;
            }
            guard.delay(Duration::from_millis(25))
        };
        let result = press();
        let mut released = true;
        for code in codes[..pressed].iter().rev() {
            released &= keyboard.key(*code, false).is_ok();
        }
        if !released {
            *slot = None; // Removing the virtual device clears any stuck keys.
            bail!("The virtual keyboard disconnected while releasing keys.");
        }
        result
    }

    /// Type text, or paste it where wtype is unavailable.
    pub fn text(&self, text: &str, guard: &Guard) -> Result<()> {
        let Some(program) = (self.wtype)() else {
            utilities::copy_text(&self.helpers, text, guard)?;
            guard.check()?;
            return self.shortcut(&["CTRL".to_owned(), "V".to_owned()], guard);
        };
        // Small chunks bound the cancellation latency and avoid the kernel's limit for one
        // argument. Each helper's virtual keyboard is released when its process exits.
        let mut rest = text;
        while !rest.is_empty() {
            guard.check()?;
            let end = rest
                .char_indices()
                .nth(256)
                .map_or(rest.len(), |(at, _)| at);
            let (chunk, others) = rest.split_at(end);
            utilities::run(
                "wtype",
                Command::new(&program).args(["--", chunk]),
                guard.timeout(),
            )?;
            rest = others;
        }
        guard.check()
    }

    pub fn clipboard(&self, operation: ClipboardOperation, guard: &Guard) -> Result<()> {
        utilities::clipboard_operation(&self.helpers, operation, guard)
    }
}

fn no_keyboard(keys: &[String], has_wtype: bool) -> anyhow::Error {
    if has_wtype {
        anyhow!(
            "wtype cannot send {} to the desktop; this shortcut needs access to /dev/uinput. \
             Run scripts/install-input-access.sh, or use a niri or command step instead.",
            keys.join(" + ")
        )
    } else {
        anyhow!(
            "Keyboard shortcuts need wtype on a supported Wayland desktop or access to /dev/uinput. \
             Run scripts/setup-wtype.sh (or install wtype), or install the bundled input-access rule and refresh the app."
        )
    }
}

/// The wtype arguments for a chord, or `None` for the uinput path.
///
/// Every key is mapped before anything is sent. A helper failure must never be retried through
/// uinput, because an application may already have received the chord. wtype's keys reach only the
/// focused window, never compositor bindings, so desktop-level chords (Super, media, brightness,
/// Print) are unmapped.
fn wtype_arguments(codes: &[u16]) -> Option<Vec<String>> {
    let codes: Vec<KeyCode> = codes.iter().copied().map(KeyCode::new).collect();
    let has = |keys: &[KeyCode]| codes.iter().any(|code| keys.contains(code));
    // shortcut: covers standard desktop chords only; custom Niri binds need a niri step.
    if has(&[KeyCode::KEY_LEFTALT, KeyCode::KEY_RIGHTALT])
        && has(&[KeyCode::KEY_TAB, KeyCode::KEY_GRAVE, KeyCode::KEY_F4])
    {
        return None;
    }
    let modifiers: Vec<_> = codes.iter().copied().filter_map(modifier).collect();
    let only_shift = !modifiers.is_empty() && modifiers.iter().all(|name| *name == "shift");

    let mut arguments = Vec::new();
    let mut releases = Vec::new();
    for code in codes {
        let (press, release, name) = match modifier(code) {
            Some(name) => ("-M", "-m", name.to_owned()),
            None => ("-P", "-p", key_symbol(code, only_shift)?),
        };
        arguments.extend([press.to_owned(), name.clone()]);
        releases.push([release.to_owned(), name]);
    }
    arguments.extend(["-s".to_owned(), "25".to_owned()]);
    arguments.extend(releases.into_iter().rev().flatten());
    Some(arguments)
}

fn modifier(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => "ctrl",
        KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => "shift",
        KeyCode::KEY_LEFTALT => "alt",
        KeyCode::KEY_RIGHTALT => "altgr",
        _ => return None,
    })
}

/// The XKB symbol of a key. wtype's keymap has one level per key, so Shift cannot select the
/// US-shifted symbol itself. It also ignores case in names: "G" would type "g", but U0047 types "G".
fn key_symbol(code: KeyCode, shifted: bool) -> Option<String> {
    let name = format!("{code:?}");
    let name = name.strip_prefix("KEY_")?;
    let (plain, with_shift) = match name {
        "1" => ("1", "exclam"),
        "2" => ("2", "at"),
        "3" => ("3", "numbersign"),
        "4" => ("4", "dollar"),
        "5" => ("5", "percent"),
        "6" => ("6", "asciicircum"),
        "7" => ("7", "ampersand"),
        "8" => ("8", "asterisk"),
        "9" => ("9", "parenleft"),
        "0" => ("0", "parenright"),
        "MINUS" => ("minus", "underscore"),
        "EQUAL" => ("equal", "plus"),
        "LEFTBRACE" => ("bracketleft", "braceleft"),
        "RIGHTBRACE" => ("bracketright", "braceright"),
        "BACKSLASH" => ("backslash", "bar"),
        "SEMICOLON" => ("semicolon", "colon"),
        "APOSTROPHE" => ("apostrophe", "quotedbl"),
        "GRAVE" => ("grave", "asciitilde"),
        "COMMA" => ("comma", "less"),
        "DOT" => ("period", "greater"),
        "SLASH" => ("slash", "question"),
        "ENTER" => ("Return", "Return"),
        "ESC" => ("Escape", "Escape"),
        "BACKSPACE" => ("BackSpace", "BackSpace"),
        "TAB" => ("Tab", "Tab"),
        "SPACE" => ("space", "space"),
        "LEFT" => ("Left", "Left"),
        "RIGHT" => ("Right", "Right"),
        "UP" => ("Up", "Up"),
        "DOWN" => ("Down", "Down"),
        "HOME" => ("Home", "Home"),
        "END" => ("End", "End"),
        "PAGEUP" => ("Prior", "Prior"),
        "PAGEDOWN" => ("Next", "Next"),
        "INSERT" => ("Insert", "Insert"),
        "DELETE" => ("Delete", "Delete"),
        "CAPSLOCK" => ("Caps_Lock", "Caps_Lock"),
        "NUMLOCK" => ("Num_Lock", "Num_Lock"),
        "SCROLLLOCK" => ("Scroll_Lock", "Scroll_Lock"),
        "PAUSE" => ("Pause", "Pause"),
        "COMPOSE" => ("Multi_key", "Multi_key"),
        "MENU" => ("Menu", "Menu"),
        "KPASTERISK" => ("KP_Multiply", "KP_Multiply"),
        "KPMINUS" => ("KP_Subtract", "KP_Subtract"),
        "KPPLUS" => ("KP_Add", "KP_Add"),
        "KPDOT" => ("KP_Decimal", "KP_Decimal"),
        "KPSLASH" => ("KP_Divide", "KP_Divide"),
        "KPENTER" => ("KP_Enter", "KP_Enter"),
        "KPEQUAL" => ("KP_Equal", "KP_Equal"),
        "KPCOMMA" => ("KP_Separator", "KP_Separator"),
        _ => {
            let digits = |text: &str| text.parse::<u8>().is_ok();
            return match name.as_bytes() {
                [letter @ b'A'..=b'Z'] if shifted => Some(format!("U{letter:04X}")),
                [b'A'..=b'Z'] => Some(name.to_lowercase()),
                [b'F', ..] if digits(&name[1..]) => Some(name.to_owned()),
                [b'K', b'P', digit @ b'0'..=b'9'] => Some(format!("KP_{}", char::from(*digit))),
                _ => None,
            };
        }
    };
    Some(if shifted { with_shift } else { plain }.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::niri::tests::script;

    /// What the fake keyboard was told, and which code fails when it is pressed or released.
    #[derive(Default)]
    pub(crate) struct Keys {
        pub(crate) events: Vec<(u16, bool)>,
        pub(crate) opened: usize,
        pub(crate) closed: usize,
        pub(crate) broken: Option<(u16, bool)>,
        pub(crate) denied: bool,
    }

    struct FakeKeyboard(Arc<Mutex<Keys>>);

    impl Keyboard for FakeKeyboard {
        fn key(&mut self, code: u16, pressed: bool) -> io::Result<()> {
            let mut keys = self.0.lock().unwrap();
            keys.events.push((code, pressed));
            if keys.broken == Some((code, pressed)) {
                return Err(io::Error::other("device failed"));
            }
            Ok(())
        }
    }

    impl Drop for FakeKeyboard {
        fn drop(&mut self) {
            self.0.lock().unwrap().closed += 1;
        }
    }

    /// An input without any access to the desktop; its helpers are in `directory`.
    pub(crate) fn fake_input(directory: &Path) -> (Input, Arc<Mutex<Keys>>) {
        let keys = Arc::new(Mutex::new(Keys::default()));
        let (shared, wtype) = (keys.clone(), directory.join("wtype"));
        let input = Input {
            wtype: Box::new(move || config::which(wtype.to_str()?)),
            open: Box::new(move || {
                let mut keys = shared.lock().unwrap();
                if keys.denied {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                keys.opened += 1;
                Ok(Box::new(FakeKeyboard(shared.clone())))
            }),
            helpers: directory.to_owned(),
            keyboard: Mutex::new(None),
        };
        (input, keys)
    }

    #[test]
    fn chords_are_mapped_like_in_python() {
        let cases = include_str!("../tests/golden/wtype_arguments.json");
        let cases: Vec<(Vec<u16>, Option<Vec<String>>)> = serde_json::from_str(cases).unwrap();
        let mut mapped = Vec::new();
        for (codes, expected) in cases {
            assert_eq!(wtype_arguments(&codes), expected, "{codes:?}");
            mapped.extend(codes);
        }
        // The fixture has every key that Python maps.
        for code in (1..0x300).filter(|code| !mapped.contains(code)) {
            assert_eq!(wtype_arguments(&[code]), None, "{code}");
        }
    }

    #[test]
    fn the_keyboard_has_all_keys_but_no_buttons() {
        let keys = keyboard_keys();
        for name in [
            "LEFTMETA",
            "VOLUMEUP",
            "PROG1",
            "OK",
            "MACRO30",
            "ALS_TOGGLE",
        ] {
            let code = config::key_code(name).unwrap();
            assert!(keys.contains(KeyCode::new(code)), "{name}");
        }
        for button in [
            KeyCode::BTN_LEFT,
            KeyCode::BTN_SOUTH,
            KeyCode::BTN_TOUCH,
            KeyCode::BTN_DPAD_UP,
            KeyCode::BTN_TRIGGER_HAPPY1,
        ] {
            assert!(!keys.contains(button), "{button:?}");
        }
    }

    #[test]
    fn wtype_can_be_beside_the_program() {
        let directory = tempfile::tempdir().unwrap();
        let (program, helper) = (
            directory.path().join("mx4-linux"),
            directory.path().join("wtype"),
        );
        assert_eq!(wtype_beside(&program), None);
        std::fs::write(&helper, "").unwrap();
        assert_eq!(wtype_beside(&program), None); // Not executable.
        script(&helper, "exit 0");
        assert_eq!(wtype_beside(&program), Some(helper));
    }
}

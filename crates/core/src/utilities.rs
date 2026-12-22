//! Helper processes, finite date and clipboard text operations, and the clocks of the small
//! utility windows.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Error, Result, anyhow, bail, ensure};
use chrono::{DateTime, Datelike, FixedOffset};

use crate::config::{ClipboardOperation, DateFormat};
use crate::execute::Guard;

const POLL: Duration = Duration::from_millis(5);
const CLIPBOARD_BYTES: usize = 262_144;
const CLIPBOARD_CHARACTERS: usize = 65_536;
const CLIPBOARD_MIMES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

/// A command that becomes the leader of its own session: it has no part in this terminal, and its
/// whole process group can be signalled.
pub(crate) fn own_session(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    // SAFETY: setsid is async-signal-safe and touches no memory of the forked process.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

pub(crate) fn no_response(name: &str, timeout: Duration) -> Error {
    let seconds = (timeout.as_secs_f64() * 10.0).round() / 10.0;
    anyhow!("{name} did not respond within {seconds} seconds.")
}

/// Run a helper to its end. `name` is what messages call it.
pub(crate) fn run(name: &str, command: &mut Command, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => anyhow!("{name} is not installed or is not on PATH."),
            _ => anyhow!("Cannot run {name}: {error}"),
        })?;
    let status = loop {
        let status = child.try_wait();
        match status.map_err(|error| anyhow!("Cannot run {name}: {error}"))? {
            Some(status) => break status,
            None if Instant::now() < deadline => thread::sleep(POLL),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(no_response(name, timeout));
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    // One read that never waits: it has ended, so its message is in the pipe, and a descendant may
    // hold that open.
    let mut message = [0; 4096];
    let length = child
        .stderr
        .take()
        .and_then(|mut stderr| {
            set_nonblocking(stderr.as_raw_fd()).ok()?;
            stderr.read(&mut message).ok()
        })
        .unwrap_or(0);
    let message = String::from_utf8_lossy(&message[..length]);
    let message: String = message.trim().chars().take(600).collect();
    match (message.is_empty(), status.code()) {
        (false, _) => bail!("{name} failed: {message}"),
        (true, Some(code)) => bail!("{name} failed: exit code {code}"),
        (true, None) => bail!("{name} failed: {status}"),
    }
}

/// End a failed helper with all its descendants. A successful wl-copy leaves its clipboard owner
/// running, so this must not be used for one.
fn stop_group(child: &mut Child) {
    let group = child.id() as libc::pid_t;
    // SAFETY: killpg has no memory effects. The group is the helper's own session, and its ID
    // cannot be reused while any member is left.
    let signal = |signal| unsafe { libc::killpg(group, signal) } == 0;
    'signals: for stop in [libc::SIGTERM, libc::SIGKILL] {
        if !signal(stop) {
            break;
        }
        let finish = Instant::now() + Duration::from_millis(200);
        while Instant::now() < finish {
            let _ = child.try_wait(); // Reap the leader even if a descendant keeps its pipes.
            if !signal(0) {
                break 'signals;
            }
            thread::sleep(POLL);
        }
    }
    let _ = child.wait();
}

/// Run a clipboard helper with bounded output, time and cancellation, and return its output of at
/// most `limit` bytes. Its output never appears in an error.
fn clipboard_process(
    program: &Path,
    arguments: &[&str],
    guard: &Guard,
    payload: Option<&[u8]>,
    limit: usize,
) -> Result<Vec<u8>> {
    const FAILED: &str = "Clipboard helper is unavailable or failed.";
    guard.check()?;
    let finish = Instant::now() + Duration::from_secs(2);
    let pipe = |wanted: bool| {
        if wanted {
            Stdio::piped()
        } else {
            Stdio::null()
        }
    };
    let mut child = own_session(program)
        .args(arguments)
        .stdin(pipe(payload.is_some()))
        .stdout(pipe(limit > 0))
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| anyhow!(FAILED))?;
    let mut input = child.stdin.take().zip(payload);
    let mut output = child.stdout.take();
    let mut received = Vec::new();
    let mut communicate = || {
        for pipe in [
            input.as_ref().map(|(pipe, _)| pipe.as_raw_fd()),
            output.as_ref().map(AsRawFd::as_raw_fd),
        ] {
            pipe.map_or(Ok(()), set_nonblocking).context(FAILED)?;
        }
        let mut chunk = [0; 8192];
        loop {
            if input.is_none() && output.is_none() {
                match child.try_wait().context(FAILED)? {
                    Some(status) if status.success() => return Ok(()),
                    Some(_) => bail!("Clipboard helper failed."),
                    None => {}
                }
            }
            guard.check()?;
            ensure!(Instant::now() < finish, "Clipboard helper timed out.");
            let mut moved = 0;
            if let Some((pipe, rest)) = &mut input {
                let written = if rest.is_empty() {
                    Ok(0)
                } else {
                    pipe.write(rest)
                };
                moved += unless_blocked(written).context(FAILED)?.unwrap_or(0);
                *rest = &rest[moved..];
                if rest.is_empty() {
                    input = None; // Close the pipe: the text is complete.
                }
            }
            if let Some(pipe) = &mut output
                && let Some(length) = unless_blocked(pipe.read(&mut chunk)).context(FAILED)?
            {
                received.extend_from_slice(&chunk[..length]);
                ensure!(
                    received.len() <= limit,
                    "Clipboard helper output exceeds the limit."
                );
                if length == 0 {
                    output = None;
                }
                moved += length;
            }
            if moved == 0 {
                thread::sleep(POLL);
            }
        }
    };
    // A zero exit has committed: from then on wl-copy's forked clipboard owner must live.
    let result = communicate();
    if result.is_err() {
        stop_group(&mut child);
    }
    result.map(|()| received)
}

fn set_nonblocking(pipe: RawFd) -> io::Result<()> {
    // SAFETY: the caller owns the open pipe, and fcntl with these commands has no memory effects.
    let result = unsafe {
        let flags = libc::fcntl(pipe, libc::F_GETFL);
        libc::fcntl(pipe, libc::F_SETFL, flags | libc::O_NONBLOCK)
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn unless_blocked(result: io::Result<usize>) -> io::Result<Option<usize>> {
    match result {
        Ok(length) => Ok(Some(length)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(None),
        Err(error) => Err(error),
    }
}

/// Change the text on the regular clipboard. `helpers` is where wl-copy and wl-paste are.
pub(crate) fn clipboard_operation(
    helpers: &Path,
    operation: ClipboardOperation,
    guard: &Guard,
) -> Result<()> {
    if operation == ClipboardOperation::Clear {
        clipboard_process(&helpers.join("wl-copy"), &["--clear"], guard, None, 0)?;
        return Ok(());
    }
    let paste = helpers.join("wl-paste");
    let offered = clipboard_process(&paste, &["--list-types"], guard, None, 8192)?;
    let offered: Vec<&[u8]> = offered
        .split(|byte| matches!(byte, b'\n' | b'\r'))
        .collect();
    let mime = CLIPBOARD_MIMES
        .into_iter()
        .find(|mime| offered.contains(&mime.as_bytes()))
        .context("Clipboard does not offer supported plain text.")?;
    let arguments = ["--no-newline", "--type", mime];
    let text = clipboard_process(&paste, &arguments, guard, None, CLIPBOARD_BYTES)?;
    let text = transform_clipboard(operation, &text)?;
    // The commit: never restore an older clipboard after this write.
    copy_text(helpers, &text, guard)
}

pub(crate) fn copy_text(helpers: &Path, text: &str, guard: &Guard) -> Result<()> {
    let arguments = ["--type", CLIPBOARD_MIMES[0]];
    let copy = helpers.join("wl-copy");
    clipboard_process(&copy, &arguments, guard, Some(text.as_bytes()), 0)?;
    Ok(())
}

fn check_clipboard_text(text: &str) -> Result<()> {
    ensure!(
        !text.contains('\0')
            && text.len() <= CLIPBOARD_BYTES
            && text.chars().count() <= CLIPBOARD_CHARACTERS,
        "Clipboard text contains NUL or exceeds the text limit."
    );
    Ok(())
}

/// The new clipboard text. Its content never appears in an error.
pub fn transform_clipboard(operation: ClipboardOperation, payload: &[u8]) -> Result<String> {
    ensure!(
        payload.len() <= CLIPBOARD_BYTES,
        "Clipboard text exceeds the byte limit."
    );
    let text = str::from_utf8(payload).ok();
    let text = text.context("Clipboard text is not valid UTF-8.")?;
    check_clipboard_text(text)?;
    let result = match operation {
        ClipboardOperation::Clear => String::new(),
        ClipboardOperation::Plain => text.to_owned(),
        ClipboardOperation::Lower => text.to_lowercase(),
        ClipboardOperation::Upper => text.to_uppercase(),
        ClipboardOperation::Swapcase => swap_case(text),
        ClipboardOperation::Title => title_case(text),
        ClipboardOperation::SentenceCase => sentence_case(text),
        ClipboardOperation::UrlEncode => url_encode(text),
        ClipboardOperation::UrlDecode => url_decode(text)?,
        ClipboardOperation::HtmlEncode => text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#x27;"),
        ClipboardOperation::HtmlDecode => html_decode(text)?,
    };
    check_clipboard_text(&result)?;
    Ok(result)
}

fn swap_case(text: &str) -> String {
    // Lowercasing the whole text gives a final sigma its form.
    let lower = text.to_lowercase();
    let mut lower = lower.chars();
    let mut result = String::with_capacity(text.len());
    for character in text.chars() {
        let lower = lower.by_ref().take(character.to_lowercase().count());
        if character.is_uppercase() {
            result.extend(lower);
        } else {
            lower.for_each(drop);
            if character.is_lowercase() {
                result.extend(character.to_uppercase());
            } else {
                result.push(character);
            }
        }
    }
    result
}

/// Capitalize every word, but not the letter after an apostrophe.
fn title_case(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(is_letter) {
        result.push_str(&rest[..start]);
        rest = &rest[start..];
        let mut end = rest.len();
        for (at, character) in rest.char_indices() {
            let joins = matches!(character, '\'' | '\u{2019}')
                && rest[at + character.len_utf8()..].starts_with(is_letter);
            if !is_letter(character) && !joins {
                end = at;
                break;
            }
        }
        let word = &rest[..end];
        if let Some(first) = word.chars().next() {
            result.push_str(&title_character(first));
            // Lowercase with its context, for a final sigma.
            let lower = word.to_lowercase();
            let skipped: usize = first.to_lowercase().map(char::len_utf8).sum();
            result.push_str(&lower[skipped..]);
        }
        rest = &rest[end..];
    }
    result.push_str(rest);
    result
}

/// A letter, or a superscript, fraction or similar number that is written into a word. The decimal
/// digits of any script are none, so that `1st` becomes `1St`, as it always did.
fn is_letter(character: char) -> bool {
    character.is_alphabetic()
        || character.is_numeric()
            && matches!(character, '\u{b2}'..='\u{be}' | '\u{2070}'..='\u{2bff}')
}

/// Lowercase, but with a capital at the start and after `.`, `!` or `?` with a space.
fn sentence_case(text: &str) -> String {
    #[derive(PartialEq)]
    enum After {
        Start,
        Stop,
        Space,
        Text,
    }
    let mut after = After::Start;
    let mut result = String::with_capacity(text.len());
    for character in text.to_lowercase().chars() {
        if matches!(after, After::Start | After::Space) && is_letter(character) {
            result.extend(character.to_uppercase());
        } else {
            result.push(character);
        }
        after = match character {
            '.' | '!' | '?' => After::Stop,
            _ if character.is_whitespace() && matches!(after, After::Stop | After::Space) => {
                After::Space
            }
            _ => After::Text,
        };
    }
    result
}

/// The form for the start of a word: `ß` becomes `Ss` and `ǆ` becomes `ǅ`.
fn title_character(character: char) -> String {
    match character {
        '\u{1c4}'..='\u{1c6}' => "\u{1c5}".to_owned(),
        '\u{1c7}'..='\u{1c9}' => "\u{1c8}".to_owned(),
        '\u{1ca}'..='\u{1cc}' => "\u{1cb}".to_owned(),
        '\u{1f1}'..='\u{1f3}' => "\u{1f2}".to_owned(),
        '\u{149}' => "\u{2bc}N".to_owned(),
        // Greek letters with an iota below have a capital of the same kind.
        '\u{1f80}'..='\u{1faf}' => char::from_u32(u32::from(character) | 8)
            .into_iter()
            .collect(),
        '\u{1fb3}' | '\u{1fbc}' => "\u{1fbc}".to_owned(),
        '\u{1fc3}' | '\u{1fcc}' => "\u{1fcc}".to_owned(),
        '\u{1ff3}' | '\u{1ffc}' => "\u{1ffc}".to_owned(),
        // Georgian has capitals only for text that is all in capitals.
        '\u{10d0}'..='\u{10ff}' => character.to_string(),
        _ => {
            let mut upper = character.to_uppercase();
            let first = upper.next().map(String::from).unwrap_or_default();
            first + &upper.collect::<String>().to_lowercase()
        }
    }
}

fn url_encode(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) {
            result.push(byte.into());
        } else {
            result += &format!("%{byte:02X}");
        }
    }
    result
}

fn url_decode(text: &str) -> Result<String> {
    let mut parts = text.split('%');
    let mut bytes = parts.next().unwrap_or_default().as_bytes().to_owned();
    for part in parts {
        let digits = part.as_bytes().first_chunk::<2>();
        let digits = digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        let byte = digits
            .and_then(|digits| u8::from_str_radix(str::from_utf8(digits).ok()?, 16).ok())
            .context("Clipboard URL escapes are invalid.")?;
        bytes.push(byte);
        bytes.extend_from_slice(&part.as_bytes()[2..]);
    }
    String::from_utf8(bytes).map_err(|_| anyhow!("Clipboard URL text is not valid UTF-8."))
}

/// `name codepoint...` lines: the named character references of HTML 5.
const HTML_ENTITIES: &str = include_str!("html_entities.txt");

/// Decode character references; unlike a browser, refuse an `&` that begins none.
fn html_decode(text: &str) -> Result<String> {
    const INVALID: &str = "Clipboard HTML escapes are invalid.";
    let mut parts = text.split('&');
    let mut result = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (entity, rest) = part.split_once(';').context(INVALID)?;
        if let Some(number) = entity.strip_prefix('#') {
            let (digits, radix) = match number.strip_prefix(['x', 'X']) {
                Some(digits) => (digits, 16),
                None => (number, 10),
            };
            ensure!(
                !digits.is_empty() && digits.chars().all(|digit| digit.is_digit(radix)),
                INVALID
            );
            let character = u32::from_str_radix(digits, radix).ok();
            let character = character.and_then(char::from_u32);
            let character = character.filter(|character| *character != '\0');
            result.extend(referenced(
                character.context("Clipboard HTML character is invalid.")?,
            ));
        } else {
            let codes = HTML_ENTITIES.lines().find_map(|line| {
                let (name, codes) = line.split_once(' ')?;
                (name == entity).then_some(codes)
            });
            let codes = codes.context(INVALID)?.split(' ');
            result.extend(
                codes.filter_map(|code| char::from_u32(u32::from_str_radix(code, 16).ok()?)),
            );
        }
        result.push_str(rest);
    }
    Ok(result)
}

/// HTML reads references to C1 controls as Windows-1252; other controls and noncharacters vanish.
fn referenced(character: char) -> Option<char> {
    const WINDOWS_1252: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match u32::from(character) {
        code @ 0x80..=0x9f => Some(WINDOWS_1252[code as usize - 0x80]),
        0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f | 0xfdd0..=0xfdef => None,
        code if code & 0xfffe == 0xfffe => None,
        _ => Some(character),
    }
}

/// The text that a date step types.
pub fn date_text(format: DateFormat, now: DateTime<FixedOffset>) -> String {
    match format {
        DateFormat::IsoDate => now.format("%Y-%m-%d").to_string(),
        DateFormat::IsoTime => now.format("%H:%M:%S").to_string(),
        DateFormat::IsoDatetime => now.format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        DateFormat::DayOfYear => format!("{:03}", now.ordinal()),
        DateFormat::IsoWeek => format!("{:02}", now.iso_week().week()),
        DateFormat::MoonPhase => moon_phase(now).to_owned(),
    }
}

/// Mean-lunation approximation; not an ephemeris or a prediction of phase times.
fn moon_phase(now: DateTime<FixedOffset>) -> &'static str {
    const NAMES: [&str; 8] = [
        "New Moon",
        "Waxing Crescent",
        "First Quarter",
        "Waxing Gibbous",
        "Full Moon",
        "Waning Gibbous",
        "Last Quarter",
        "Waning Crescent",
    ];
    const NEW_MOON: i64 = 947_182_440; // 2000-01-06 18:14 UTC
    let seconds =
        (now.timestamp() - NEW_MOON) as f64 + f64::from(now.timestamp_subsec_micros()) / 1e6;
    let phase = (seconds / (29.530589 * 86400.0)).rem_euclid(1.0);
    NAMES[(phase * 8.0 + 0.5) as usize % 8]
}

/// The clock of the stopwatch window.
#[derive(Debug, Default)]
pub struct Stopwatch {
    started: Option<Instant>,
    total: Duration,
}

impl Stopwatch {
    pub fn running(&self) -> bool {
        self.started.is_some()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        let current = self
            .started
            .map(|started| now.saturating_duration_since(started));
        self.total + current.unwrap_or_default()
    }

    pub fn toggle(&mut self, now: Instant) {
        if self.running() {
            self.pause(now);
        } else {
            self.started = Some(now);
        }
    }

    pub fn pause(&mut self, now: Instant) {
        self.total = self.elapsed(now);
        self.started = None;
    }

    /// Start again at zero, without stopping.
    pub fn reset(&mut self, now: Instant) {
        self.total = Duration::ZERO;
        self.started = self.started.map(|_| now);
    }

    /// `mm:ss.t`, after an hour `hh:mm:ss.t`. Rounded down, so that it never shows 60 seconds.
    pub fn text(&self, now: Instant) -> String {
        let tenths = self.elapsed(now).as_millis() / 100;
        let (hours, minutes) = (tenths / 36000, tenths / 600 % 60);
        let hours = if hours > 0 {
            format!("{hours:02}:")
        } else {
            String::new()
        };
        format!(
            "{hours}{minutes:02}:{:02}.{}",
            tenths / 10 % 60,
            tenths % 10
        )
    }
}

/// The tempo of the last eight taps.
#[derive(Debug, Default)]
pub struct TapTempo(VecDeque<Instant>);

impl TapTempo {
    /// Count a tap and return the beats per minute, or `None` for the first tap. A pause of more
    /// than three seconds starts again.
    pub fn tap(&mut self, now: Instant) -> Option<f64> {
        if let Some(last) = self.0.back()
            && (now <= *last || now - *last > Duration::from_secs(3))
        {
            self.0.clear();
        }
        if self.0.len() == 8 {
            self.0.pop_front();
        }
        self.0.push_back(now);
        let first = self.0.front().filter(|first| **first < now)?;
        Some(60.0 * (self.0.len() - 1) as f64 / (now - *first).as_secs_f64())
    }

    pub fn reset(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;

    use serde_json::Value;

    use super::*;

    const NEVER: &dyn Fn() -> bool = &|| false;

    fn guard() -> Guard<'static> {
        Guard::new(NEVER, Duration::from_secs(60))
    }

    fn sh(script: &str, payload: Option<&[u8]>, limit: usize) -> Result<Vec<u8>> {
        let arguments = ["-c", script];
        clipboard_process(Path::new("sh"), &arguments, &guard(), payload, limit)
    }

    fn message<T: std::fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn clipboard_text_is_changed_like_in_python() {
        let cases = include_str!("../tests/golden/clipboard.json");
        let cases: Vec<(ClipboardOperation, String, Value)> = serde_json::from_str(cases).unwrap();
        for (operation, text, expected) in cases {
            let result = match transform_clipboard(operation, text.as_bytes()) {
                Ok(result) => Value::from(result),
                Err(error) => serde_json::json!({"error": error.to_string()}),
            };
            assert_eq!(result, expected, "{operation:?} {text:?}");
        }
    }

    #[test]
    fn clipboard_text_is_bounded_and_private() {
        use ClipboardOperation::{HtmlDecode, HtmlEncode, Plain};
        let long_escape = format!("&#{};", "9".repeat(5000));
        for (operation, payload) in [
            (Plain, b"\xffsecret".to_vec()),
            (Plain, b"secret\0".to_vec()),
            (Plain, b"a".repeat(65537)),
            (Plain, "€".repeat(65536 * 2).into_bytes()),
            (HtmlEncode, b"&".repeat(65536)),
            (HtmlDecode, long_escape.into_bytes()),
        ] {
            let error = message(transform_clipboard(operation, &payload));
            assert!(error.starts_with("Clipboard "), "{error}");
            assert!(!error.contains("secret") && error.len() < 80);
        }
        assert!(transform_clipboard(Plain, "€".repeat(65536).as_bytes()).is_ok());
        let zeros = format!("&#{}65;", "0".repeat(5000));
        assert_eq!(
            transform_clipboard(HtmlDecode, zeros.as_bytes()).unwrap(),
            "A"
        );
    }

    #[test]
    fn dates_are_written_like_in_python() {
        let cases = include_str!("../tests/golden/dates.json");
        let cases: Vec<(String, serde_json::Map<String, Value>)> =
            serde_json::from_str(cases).unwrap();
        for (now, texts) in cases {
            let now = DateTime::parse_from_rfc3339(&now).unwrap();
            for (format, expected) in texts {
                let format = serde_json::from_value(format.into()).unwrap();
                assert_eq!(date_text(format, now), expected, "{format:?} {now}");
            }
        }
    }

    #[test]
    fn a_helper_gets_its_text_and_returns_its_exact_output() {
        let text = "private ✓\n\n".repeat(20_000);
        let output = sh("cat", Some(text.as_bytes()), text.len()).unwrap();
        assert!(output == text.as_bytes());
        assert_eq!(sh("cat; echo done", Some(b""), 10).unwrap(), b"done\n");
    }

    #[test]
    fn a_failing_helper_is_reported_without_its_output() {
        assert_eq!(
            message(sh("echo 123456789; sleep 30", None, 8)),
            "Clipboard helper output exceeds the limit."
        );
        assert_eq!(
            message(sh("echo secret >&2; exit 3", None, 8)),
            "Clipboard helper failed."
        );
        let missing = Path::new("/not/a/clipboard/helper");
        assert_eq!(
            message(clipboard_process(missing, &[], &guard(), None, 0)),
            "Clipboard helper is unavailable or failed."
        );
        // A helper that does not read its text.
        let text = b"x".repeat(200_000);
        assert_eq!(
            message(sh("exec <&-; exit 0", Some(&text), 0)),
            "Clipboard helper is unavailable or failed."
        );
        let checks = Cell::new(0);
        let cancelled = || checks.replace(checks.get() + 1) > 2;
        let guard = Guard::new(&cancelled, Duration::from_secs(60));
        let begin = Instant::now();
        let result = clipboard_process(Path::new("sleep"), &["30"], &guard, None, 0);
        assert_eq!(message(result), "cancelled.");
        assert!(begin.elapsed() < Duration::from_secs(20));
    }

    fn alive(pid: libc::pid_t) -> bool {
        let state = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        !state.is_empty() && !state.contains(") Z ")
    }

    fn written_pid(path: &Path) -> libc::pid_t {
        fs::read_to_string(path).unwrap().trim().parse().unwrap()
    }

    #[test]
    fn a_hung_helper_ends_with_its_descendants() {
        // The descendant ignores SIGTERM and holds the output open; the leader waits or has ended.
        for leader in ["exit 0", "wait"] {
            let directory = tempfile::tempdir().unwrap();
            let pid = directory.path().join("pid");
            let script = format!(
                "(trap '' TERM; sh -c 'echo $PPID' > {0}.new; mv {0}.new {0}; while :; do sleep 0.05; done) &
                 while [ ! -e {0} ]; do sleep 0.01; done; {leader}",
                pid.display()
            );
            assert_eq!(
                message(sh(&script, None, 128)),
                "Clipboard helper timed out."
            );
            assert!(!alive(written_pid(&pid)), "{leader}");
        }
    }

    #[test]
    fn the_clipboard_owner_of_a_successful_helper_survives() {
        let directory = tempfile::tempdir().unwrap();
        let pid = directory.path().join("pid");
        sh(&format!("sleep 30 & echo $! > {}", pid.display()), None, 0).unwrap();
        let pid = written_pid(&pid);
        assert!(alive(pid));
        // SAFETY: a signal to the `sleep` that this test started.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    #[test]
    fn a_cancel_after_a_successful_exit_leaves_the_clipboard_owner() {
        let directory = tempfile::tempdir().unwrap();
        let [owner, leader] = ["owner", "leader"].map(|name| directory.path().join(name));
        let script = format!(
            "sleep 30 & echo $! > {}; echo $$ > {1}.new; mv {1}.new {1}",
            owner.display(),
            leader.display()
        );
        let cancelled = || leader.exists() && !alive(written_pid(&leader));
        let guard = Guard::new(&cancelled, Duration::from_secs(60));
        let result = clipboard_process(Path::new("sh"), &["-c", &script], &guard, None, 0);
        let owner = written_pid(&owner);
        let survived = alive(owner);
        if survived {
            // SAFETY: a signal to the `sleep` that this test started.
            unsafe { libc::kill(owner, libc::SIGKILL) };
        }
        result.unwrap();
        assert!(survived);
    }

    #[test]
    fn helper_errors_are_actionable() {
        let run = |script: &str, timeout| {
            let mut command = Command::new("sh");
            message(run(
                "tool",
                command.args(["-c", script]),
                Duration::from_millis(timeout),
            ))
        };
        assert_eq!(
            run("echo; echo ' no display ' >&2; exit 1", 20_000),
            "tool failed: no display"
        );
        assert_eq!(run("exit 4", 20_000), "tool failed: exit code 4");
        // The descendant holds stderr open.
        let start = Instant::now();
        assert_eq!(run("sleep 8 & exit 4", 20_000), "tool failed: exit code 4");
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(
            run("sleep 30", 200),
            "tool did not respond within 0.2 seconds."
        );
        let missing = super::run("tool", &mut Command::new("/no/such/tool"), Duration::ZERO);
        assert_eq!(message(missing), "tool is not installed or is not on PATH.");
    }

    #[test]
    fn the_stopwatch_keeps_its_time_while_paused() {
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        let mut watch = Stopwatch::default();
        watch.toggle(at(10.0));
        assert_eq!(watch.elapsed(at(12.5)), Duration::from_millis(2500));
        watch.toggle(at(12.5));
        assert!(!watch.running());
        assert_eq!(watch.text(at(20.0)), "00:02.5");
        watch.toggle(at(20.0));
        watch.reset(at(21.0));
        assert!(watch.running());
        for (seconds, text) in [
            (0.0, "00:00.0"),
            (59.96, "00:59.9"),
            (60.0, "01:00.0"),
            (3599.97, "59:59.9"),
            (3600.0, "01:00:00.0"),
        ] {
            assert_eq!(watch.text(at(21.0 + seconds)), text);
        }
        watch.pause(at(22.0));
        watch.reset(at(23.0));
        assert_eq!(watch.elapsed(at(30.0)), Duration::ZERO);
    }

    #[test]
    fn the_tempo_uses_the_last_eight_taps() {
        let start = Instant::now();
        let mut tempo = TapTempo::default();
        assert_eq!(tempo.tap(start), None);
        assert_eq!(tempo.tap(start), None); // Not a division by zero.
        let mut bpm = None;
        for tap in 1..=20 {
            bpm = tempo.tap(start + Duration::from_millis(tap * 500));
        }
        assert_eq!((bpm, tempo.0.len()), (Some(120.0), 8));
        assert_eq!(tempo.tap(start + Duration::from_secs(20)), None);
        assert_eq!(tempo.0.len(), 1);
    }
}

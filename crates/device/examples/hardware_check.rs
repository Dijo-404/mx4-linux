//! A guided test of the device process with a real MX Master 4.
//!
//!     cargo run -p mx4-device --example hardware_check [-- --read-only]
//!
//! It changes one setting at a time and puts it back at once, also after an error or Ctrl+C. It
//! never switches the mouse to another computer. Every report goes to a log file for diagnosis.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    env, fmt,
    fs::{self, File},
    io::{self, Read, Write},
    os::fd::{AsFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    process::ExitCode,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use mx4_core::reporting::{self, OWNED_BITS, Ownership};
use mx4_device::{
    engine::{self, Engine},
    features::{self, Capability, Setting},
    hidpp::{DIRECT, Device},
    hidraw::{Hardware, Hidraw, SYSTEM_CLASS, Transport},
    receiver, thumb_wheel,
};
use serde_json::{Value as Json, json};

/// Its own HID++ software ID, so that a one-shot command started meanwhile cannot answer the feature
/// lookups of this check.
pub const SOFTWARE_ID: u8 = 0x08;
const BUTTONS: [(u16, &str); 6] = [
    (82, "middle button (press the main wheel)"),
    (83, "back button"),
    (86, "forward button"),
    (195, "gesture button (the small extra button at the thumb)"),
    (196, "wheel mode button (behind the main wheel)"),
    (416, "haptic panel (press the thumb rest)"),
];
const PANEL: u16 = 416;
/// These settings do not show everything the mouse stores: a threshold above 50 reads as 50, and
/// haptics that are off hide their level.
const STORED: [(Setting, u16); 2] = [
    (Setting::SmartShift, features::SMART_SHIFT_ENHANCED),
    (Setting::HapticLevel, features::HAPTIC),
];
/// For something the user has to do.
const PATIENCE: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let mut read_only = false;
    for argument in env::args().skip(1) {
        if argument != "--read-only" {
            eprintln!("Usage: hardware_check [--read-only]");
            return ExitCode::from(2);
        }
        read_only = true;
    }
    let passed = prepare().and_then(|mut guide| guide.run(read_only));
    match passed {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("hardware_check: {error}");
            ExitCode::FAILURE
        }
    }
}

fn prepare() -> Result<Guide> {
    let signals = engine::signals()?;
    let (log, path) = tempfile::Builder::new()
        .prefix("mx4-hardware-check-")
        .suffix(".log")
        .tempfile()?
        .keep()?;
    let log = Rc::new(RefCell::new(log));
    let started = Instant::now();
    let hardware = Hardware::new(SYSTEM_CLASS, move |path| {
        Ok(Box::new(Logged {
            device: Hidraw::open(path)?,
            log: log.clone(),
            started,
        }))
    })
    .with_software_id(SOFTWARE_ID);
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut guide = Guide::new(
        hardware,
        reporting::reporting_dir(),
        input,
        signals,
        io::stdout(),
    );
    guide.log = Some(path);
    guide.proc = Some("/proc".into());
    Ok(guide)
}

/// Writes every report to the log.
struct Logged {
    device: Hidraw,
    log: Rc<RefCell<File>>,
    started: Instant,
}

impl Logged {
    fn note(&self, direction: &str, text: impl fmt::Display) {
        // The log is only a help; the test goes on without it.
        let time = self.started.elapsed().as_millis();
        let _ = writeln!(self.log.borrow_mut(), "{time:>8} {direction} {text}");
    }
}

fn hex(report: &[u8]) -> String {
    report.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Transport for Logged {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        self.note(">", hex(report));
        self.device
            .write(report)
            .inspect_err(|error| self.note("!", error))
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let report = self.device.read(timeout);
        match &report {
            Ok(Some(report)) => self.note("<", hex(report)),
            Ok(None) if timeout.is_zero() => {}
            Ok(None) => self.note("-", format_args!("nothing for {} ms", timeout.as_millis())),
            Err(error) => self.note("!", error),
        }
        report
    }

    fn fd(&self) -> Option<RawFd> {
        self.device.fd()
    }
}

/// Ctrl+C, a closed terminal or the end of the input.
#[derive(Debug)]
struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Interrupted")
    }
}

impl std::error::Error for Interrupted {}

/// Collects the events of the engine.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<u8>>>);

impl Write for Events {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Events {
    fn take(&self) -> Vec<Json> {
        let bytes = std::mem::take(&mut *self.0.borrow_mut());
        bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect()
    }
}

/// A setting as the user had it.
#[derive(Clone, Debug)]
struct Original {
    setting: Setting,
    /// The button of a button assignment.
    key: Option<u16>,
    value: Json,
}

/// What ended a wait for events.
enum Waited {
    Done,
    Skipped,
    TimedOut,
}

impl Waited {
    /// Fail with the problem, and say whether the user gave up or the time did.
    fn done(self, problem: impl fmt::Display) -> Result<()> {
        match self {
            Self::Done => Ok(()),
            Self::Skipped => bail!("{problem} (you skipped it)"),
            Self::TimedOut => bail!(
                "{problem} (nothing more within {} seconds)",
                PATIENCE.as_secs()
            ),
        }
    }
}

pub struct Guide {
    engine: Engine,
    events: Events,
    journals: PathBuf,
    input: File,
    signals: OwnedFd,
    screen: Box<dyn Write>,
    log: Option<PathBuf>,
    /// Where running programs are looked up.
    pub proc: Option<PathBuf>,
    /// The user was asked to stop the installed version.
    service_stopped: bool,
    summary: Vec<String>,
    failed: usize,
    /// Whether the buttons were given back, once the session has ended.
    stopped: Option<bool>,
    /// The mouse was off, so it may have forgotten settings.
    was_off: bool,
    /// The mouse before the first change; null until it was found.
    before: Json,
    /// What the mouse stored before the first change, for each of `STORED` that could be read.
    stored: Vec<(Setting, u16, [u8; 2])>,
    /// Could not be put back yet.
    unrestored: Vec<Original>,
    device_id: String,
    identity: String,
}

impl Guide {
    pub fn new(
        hardware: Hardware,
        journals: impl Into<PathBuf>,
        input: File,
        signals: OwnedFd,
        screen: impl Write + 'static,
    ) -> Self {
        let events = Events::default();
        let journals = journals.into();
        Self {
            engine: Engine::new(hardware, journals.clone(), events.clone()),
            events,
            journals,
            input,
            signals,
            screen: Box::new(screen),
            log: None,
            proc: None,
            service_stopped: false,
            summary: Vec::new(),
            failed: 0,
            stopped: None,
            was_off: false,
            before: Json::Null,
            stored: Vec::new(),
            unrestored: Vec::new(),
            device_id: String::new(),
            identity: String::new(),
        }
    }

    /// The whole test. `true` if everything passed.
    pub fn run(&mut self, read_only: bool) -> Result<bool> {
        self.say("MX4 Linux hardware check");
        self.say("It tests the Rust version with your mouse, step by step.");
        self.say(if read_only {
            "This run only reads; nothing is changed."
        } else {
            "Each setting is changed for a moment and then put back. Ctrl+C stops at any time and puts everything back."
        });
        let mut result = self.steps(read_only);
        if result.is_err() && !self.before.is_null() {
            // A mouse that does not answer makes this slow.
            self.say("Putting everything back...");
        }
        // Always: end the session, put back what is left and look once more.
        self.engine.stop();
        self.take_events();
        // An older journal is no reason to change anything in a run that only reads.
        if !read_only {
            let compared = self.restore_rest();
            self.restore_stored();
            let before = self.before.clone();
            // Also after Ctrl+C: it says whether the mouse is as before.
            if !before.is_null() && (compared || result.is_ok()) {
                let checked = self.step("All settings are as before", |guide| {
                    ensure!(guide.unrestored.is_empty(), "see NOT PUT BACK");
                    let after = guide.scan()?;
                    let (mut changed, mut unread) = (Vec::new(), Vec::new());
                    for setting in Setting::ALL {
                        let old = &descriptor(&before, setting)["value"];
                        if old.is_null() || *old == descriptor(&after, setting)["value"] {
                            continue;
                        }
                        // One lost reply hides a setting from the scan.
                        match guide.read(setting, None) {
                            Ok(now) if now == *old => {}
                            Ok(_) => changed.push(setting.name()),
                            Err(_) => unread.push(setting.name()),
                        }
                    }
                    ensure!(changed.is_empty(), "different now: {}", changed.join(", "));
                    ensure!(
                        unread.is_empty(),
                        "could not be read again: {}",
                        unread.join(", ")
                    );
                    Ok(String::new())
                });
                result = result.and(checked.map(drop));
            }
        }
        if let Err(error) = &result {
            self.failed += 1;
            self.summary.push(format!("STOPPED: {error}"));
        }
        self.print_summary();
        Ok(self.failed == 0)
    }

    fn steps(&mut self, read_only: bool) -> Result<()> {
        self.other_programs(read_only)?;
        let mouse = self.find_mouse()?;
        self.inspect(&mouse)?;
        if read_only {
            return Ok(());
        }
        self.before = mouse.clone();
        for (setting, feature) in STORED {
            match self.read_stored(feature) {
                Ok(stored) => self.stored.push((setting, feature, stored)),
                Err(error) => self.summary.push(format!(
                    "NOTE  {}: what the mouse stores is unknown, so only the value shown above is put back ({error})",
                    setting.name()
                )),
            }
        }
        self.ask(
            "Next: every setting is changed and put back. You may feel the wheel change or the panel vibrate. Press [Enter] to start.",
        )?;
        self.awake()?;
        // Button assignments are refused while this is pending.
        if self.reporting_pending() {
            self.step("Give back buttons from an earlier run", |guide| {
                guide.request(json!({"op": "recover"}))?;
                Ok(String::new())
            })?;
        }
        self.wheel_mode(&mouse)?;
        for setting in [
            Setting::Dpi,
            Setting::ScrollRatchetTorque,
            Setting::HiresInvert,
            Setting::HiresResolution,
            Setting::ThumbInvert,
            Setting::ReprogrammableKeys,
            Setting::ForceSensing,
        ] {
            self.step(setting.name(), |guide| guide.change(&mouse, setting))?;
        }
        self.haptics(&mouse)?;
        self.listening(&mouse)
    }

    // The conversation

    fn say(&mut self, text: &str) {
        let _ = writeln!(self.screen, "{text}");
        let _ = self.screen.flush();
    }

    /// Run one step and note how it went. Only an interruption is returned as an error.
    fn step(&mut self, name: &str, body: impl FnOnce(&mut Self) -> Result<String>) -> Result<bool> {
        // Many steps ask nothing, so this is where they notice Ctrl+C.
        let result = self.wait(Duration::ZERO).and_then(|_| body(self));
        let (word, detail) = match &result {
            Ok(detail) => ("PASS", detail.clone()),
            Err(error) if error.is::<Interrupted>() => ("STOP", String::new()),
            Err(error) => ("FAIL", error.to_string()),
        };
        let line = if detail.is_empty() {
            format!("{word}  {name}")
        } else {
            format!("{word}  {name}: {detail}")
        };
        self.say(&line);
        self.summary.push(line);
        self.failed += usize::from(word == "FAIL");
        match result {
            Err(error) if error.is::<Interrupted>() => Err(error),
            result => Ok(result.is_ok()),
        }
    }

    /// Say what to do next. An Enter from before that is no answer to it.
    fn instruct(&mut self, text: &str) -> Result<()> {
        while let [true, false] = self.wait(Duration::ZERO)? {
            self.read_line()?;
        }
        self.say(&format!("\n{text}"));
        Ok(())
    }

    /// Ask something and wait for a line. The session goes on meanwhile.
    fn ask(&mut self, question: &str) -> Result<String> {
        self.instruct(question)?;
        loop {
            self.engine.tick();
            if self.wait(Duration::from_secs(1))?[0] {
                return self.read_line();
            }
        }
    }

    fn confirm(&mut self, question: &str) -> Result<()> {
        loop {
            let answer = self.ask(&format!("{question} Type y or n, then press [Enter]."))?;
            match answer.trim().to_lowercase().chars().next() {
                Some('y') => return Ok(()),
                Some('n') => bail!("you answered no"),
                _ => {}
            }
        }
    }

    fn wait(&self, limit: Duration) -> Result<[bool; 2]> {
        let ready = self
            .engine
            .wait([self.input.as_fd(), self.signals.as_fd()], Some(limit))?;
        ensure!(!ready[1], Interrupted);
        Ok(ready)
    }

    fn read_line(&mut self) -> Result<String> {
        let mut line = [0; 256];
        let length = self.input.read(&mut line)?;
        ensure!(length > 0, Interrupted);
        Ok(String::from_utf8_lossy(&line[..length]).into_owned())
    }

    /// Pass events to `done` until it returns true. Enter skips the wait.
    fn wait_for(&mut self, mut done: impl FnMut(&mut Self, &Json) -> bool) -> Result<Waited> {
        let started = Instant::now();
        loop {
            self.engine.tick();
            let mut problem = String::new();
            // Noticed by an earlier wait that had already seen what it wanted.
            let ended = self.stopped.is_some();
            for event in self.take_events() {
                if done(self, &event) {
                    return Ok(Waited::Done);
                }
                match event["type"].as_str() {
                    Some("error") => problem = text(&event["message"]),
                    Some("stopped") => bail!("the session ended: {problem}"),
                    _ => {}
                }
            }
            ensure!(!ended, "the session has already ended");
            if self.wait(Duration::from_millis(100))?[0] {
                self.read_line()?;
                return Ok(Waited::Skipped);
            }
            if started.elapsed() > PATIENCE {
                return Ok(Waited::TimedOut);
            }
        }
    }

    /// The new events. Remembers how the session ended.
    fn take_events(&mut self) -> Vec<Json> {
        let events = self.events.take();
        if let Some(stopped) = events.iter().find(|event| event["type"] == "stopped") {
            // Null: it ended before anything was touched.
            self.stopped = Some(stopped["restored"] != false);
        }
        events
    }

    // The mouse

    fn request(&mut self, mut request: Json) -> Result<Json> {
        request["id"] = 1.into();
        request["device_id"] = self.device_id.as_str().into();
        request["expected_stable_id"] = self.identity.as_str().into();
        let reply = self.engine.handle(&request);
        ensure!(reply["ok"] == true, "{}", text(&reply["error"]));
        Ok(reply)
    }

    fn write(&mut self, setting: Setting, key: Option<u16>, value: &Json) -> Result<()> {
        let mut request = json!({"op": "write", "setting": setting.name(), "value": value});
        if let Some(key) = key {
            request["key"] = key.into();
        }
        self.request(request).map(drop)
    }

    fn device(&self) -> Result<Device> {
        receiver::devices(
            self.engine.hardware(),
            Some(&self.device_id),
            &mut Vec::new(),
        )
        .pop()
        .filter(Device::online)
        .context("the mouse does not answer")
    }

    /// Ask the mouse itself, independently of the reply to a change.
    fn read(&self, setting: Setting, key: Option<u16>) -> Result<Json> {
        let mut dev = self.device()?;
        let capability =
            Capability::discover(&mut dev, setting)?.context("the setting is unavailable")?;
        let value = json!(capability.read(&mut dev)?);
        Ok(match key {
            Some(key) => value[key.to_string()].clone(),
            None => value,
        })
    }

    /// The mouse to test. Its connection can be another one after it was unplugged.
    fn scan(&mut self) -> Result<Json> {
        let reply = self.engine.handle(&json!({"id": 1, "op": "scan"}));
        let problems: Vec<_> = list(&reply["diagnostics"])
            .iter()
            .map(|problem| text(&problem["message"]))
            .collect();
        for problem in &problems {
            self.say(&format!("      Problem: {problem}"));
        }
        let mouse = list(&reply["devices"]).iter().find(|mouse| {
            mouse["online"] == true
                && (self.identity.is_empty() || mouse["stable_id"] == self.identity.as_str())
        });
        let Some(mouse) = mouse else {
            let reason = if problems.is_empty() {
                "it is off, asleep or not connected".to_owned()
            } else {
                problems.join("; ")
            };
            bail!("no MX Master 4 answered ({reason})");
        };
        self.device_id = text(&mouse["id"]);
        Ok(mouse.clone())
    }

    fn read_stored(&self, feature: u16) -> Result<[u8; 2]> {
        let mut dev = self.device()?;
        let mut read = || dev.call(feature, 0x10, &[]);
        // One lost reply is no reason to give up.
        let [first, second] = read().or_else(|_| read())?;
        // The wheel mode is a setting of its own; 0 leaves it as it is.
        let mode = feature == features::SMART_SHIFT_ENHANCED;
        Ok([if mode { 0 } else { first }, second])
    }

    /// Put back what the settings do not show. Comes after the settings, which may change it.
    fn restore_stored(&mut self) {
        for (setting, feature, old) in std::mem::take(&mut self.stored) {
            if let Err(error) = self.write_stored(feature, old) {
                let name = setting.name();
                self.failed += 1;
                self.summary.push(if self.device().is_ok() {
                    format!("NOT EXACTLY AS BEFORE  {name}: the mouse stored {old:?}: {error}")
                } else {
                    format!("NOT CHECKED  {name}: the mouse does not answer; it stored {old:?}")
                });
            }
        }
    }

    fn write_stored(&self, feature: u16, old: [u8; 2]) -> Result<()> {
        let mut now = self.read_stored(feature)?;
        for _ in 0..2 {
            if now == old {
                break;
            }
            let mut dev = self.device()?;
            dev.require_identity(Some(&self.identity))?;
            // Whether it worked is read from the mouse, also when only the reply was lost.
            let _ = dev.call::<0>(feature, 0x20, &old);
            now = self.read_stored(feature)?;
        }
        ensure!(now == old, "now it stores {now:?}");
        Ok(())
    }

    fn put_back(&mut self, original: &Original) -> Result<()> {
        let Original {
            setting,
            key,
            value,
        } = original;
        // Free spin hides the threshold and refuses to change it.
        let wheel = Setting::ScrollRatchet;
        if *setting == Setting::SmartShift && self.read(wheel, None).is_ok_and(|mode| mode == 1) {
            let free_spin = Original {
                setting: wheel,
                key: None,
                value: json!(1),
            };
            return self.restoring(free_spin, |guide| {
                guide.write(wheel, None, &json!(2))?;
                guide.put_back(original)
            });
        }
        if self.read(*setting, *key).is_ok_and(|now| now == *value) {
            return Ok(());
        }
        self.write(*setting, *key, value)?;
        let now = self.read(*setting, *key)?;
        ensure!(now == *value, "it is {now} instead of {value}");
        Ok(())
    }

    /// Do something with a setting and put it back, whatever happens.
    fn restoring<T>(
        &mut self,
        original: Original,
        body: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let result = body(self);
        if let Err(error) = self.put_back(&original) {
            let name = original.setting.name();
            self.say(&format!("      {name} could not be put back yet: {error}"));
            self.keep(original);
            if result.is_ok() {
                bail!("could not be put back at once: {error}");
            }
        }
        result
    }

    /// Remember to put this back. The value noted first is that of the user.
    fn keep(&mut self, original: Original) {
        let known = |item: &Original| (item.setting, item.key) == (original.setting, original.key);
        if !self.unrestored.iter().any(known) {
            self.unrestored.push(original);
        }
    }

    /// The buttons or the thumb wheel were not given back yet, by this run or an earlier one.
    fn reporting_pending(&self) -> bool {
        Ownership::acquire(&self.identity, &self.journals)
            .and_then(|journal| journal.read())
            .is_ok_and(|record| record.is_some())
    }

    /// Settings that differ from the start although nobody failed to put them back. The mouse can
    /// lose them while it is switched off.
    fn find_lost(&mut self, now: &Json) {
        let before = self.before.clone();
        let free_spin = descriptor(&before, Setting::ScrollRatchet)["value"] == 1;
        for setting in Setting::ALL {
            // In free spin the threshold reads as 1, which is not the real one.
            if setting == Setting::SmartShift && free_spin {
                continue;
            }
            let old = &descriptor(&before, setting)["value"];
            let new = &descriptor(now, setting)["value"];
            let values: Vec<_> = match old.as_object() {
                Some(map) => map
                    .iter()
                    .filter_map(|(key, old)| Some((Some(key.parse().ok()?), old, &new[key])))
                    .collect(),
                None => vec![(None, old, new)],
            };
            for (key, old, new) in values {
                let known = |item: &Original| (item.setting, item.key) == (setting, key);
                if old == new || old.is_null() || self.unrestored.iter().any(known) {
                    continue;
                }
                // What this scan could not see is only checked again.
                let hidden = setting == Setting::SmartShift
                    && descriptor(now, Setting::ScrollRatchet)["value"] == 1;
                if !new.is_null() && !hidden {
                    let word = if self.was_off { "NOTE" } else { "FAIL" };
                    self.failed += usize::from(!self.was_off);
                    let key = key.map_or(String::new(), |key| format!(" of button {key}"));
                    self.summary.push(format!(
                        "{word}  {}{key} changed from {old} to {new} during the test; it is put back now",
                        setting.name()
                    ));
                }
                self.unrestored.push(Original {
                    setting,
                    key,
                    value: old.clone(),
                });
            }
        }
    }

    /// Give back the buttons and put back every setting, also those that the mouse has lost. `false`
    /// if the mouse could not be compared with the start.
    fn restore_rest(&mut self) -> bool {
        // A Ctrl+C has done its work; the next one ends the questions below.
        if self
            .engine
            .wait([self.signals.as_fd()], Some(Duration::ZERO))
            .is_ok_and(|[ready]| ready)
            && let Ok(signals) = self.signals.try_clone()
        {
            let _ = File::from(signals).read(&mut [0; 128]);
        }
        let mut may_ask = true;
        // Without a start there is nothing to compare with, and nothing was changed.
        let mut compared = self.before.is_null();
        for attempt in 1..=5 {
            if compared && self.unrestored.is_empty() && !self.reporting_pending() {
                return true;
            }
            if attempt > 1 {
                if may_ask {
                    may_ask = self
                        .ask("Not everything is back yet. Move the mouse to wake it (switch it on if it is off), then press [Enter].")
                        .is_ok();
                } else {
                    thread::sleep(Duration::from_secs(1));
                }
            }
            // It may have another connection now.
            let now = self.scan();
            if !compared && let Ok(now) = now {
                self.find_lost(&now);
                compared = true;
            }
            // Before the settings: button assignments are refused while this is pending.
            if self.reporting_pending()
                && let Err(error) = self.request(json!({"op": "recover"}))
            {
                self.say(&format!("      buttons: {error}"));
            }
            // The user's wheel mode first: the threshold changes it for a moment and then puts back
            // the mode that it found.
            let mut rest = std::mem::take(&mut self.unrestored);
            rest.sort_by_key(|original| original.setting != Setting::ScrollRatchet);
            for original in rest {
                if let Err(error) = self.put_back(&original) {
                    self.say(&format!("      {}: {error}", original.setting.name()));
                    self.keep(original);
                }
            }
        }
        if !compared {
            self.summary.push(
                "NOT COMPARED  The mouse did not answer at the end, so its settings may have changed."
                    .to_owned(),
            );
        }
        if self.reporting_pending() {
            self.failed += 1;
            self.summary.push(
                "BUTTONS NOT GIVEN BACK  Switch the mouse off and on, then start MX4 Linux; it finishes this."
                    .to_owned(),
            );
        }
        let free_spin = descriptor(&self.before, Setting::ScrollRatchet)["value"] == 1;
        for original in &self.unrestored {
            let key = original
                .key
                .map_or(String::new(), |key| format!(" --key {key}"));
            let set = |setting: Setting, value: &Json| {
                let name = setting.name();
                format!(
                    "cargo run -p mx4-linux -- set '{}' {name} {value}{key}",
                    self.device_id
                )
            };
            let mut command = set(original.setting, &original.value);
            // The threshold is refused in free spin.
            if original.setting == Setting::SmartShift && free_spin {
                let mode = |value: u8| set(Setting::ScrollRatchet, &json!(value));
                command = format!("{} && {command} && {}", mode(2), mode(1));
            }
            self.failed += 1;
            self.summary.push(format!(
                "NOT PUT BACK  Run this when the mouse is awake: {command}"
            ));
        }
        if !self.unrestored.is_empty() {
            self.summary.push(
                "      If it says to select a mouse, take the ID from `cargo run -p mx4-linux -- devices --json`."
                    .to_owned(),
            );
        }
        compared
    }

    // The steps

    /// Two programs that talk to the mouse at the same time disturb each other.
    fn other_programs(&mut self, read_only: bool) -> Result<()> {
        let Some(proc) = self.proc.clone() else {
            return Ok(());
        };
        for attempt in 1..=3 {
            let running = running(&proc);
            if running.is_empty() {
                return Ok(());
            }
            let service = running.contains("MX4 Linux");
            if attempt == 3 && service && !read_only {
                self.service_stopped = false;
                bail!("MX4 Linux is still running; stop it and start this check again");
            }
            self.service_stopped |= service;
            let names = running.into_iter().collect::<Vec<_>>().join(" and ");
            if attempt == 3 {
                self.summary
                    .push(format!("NOTE  {names} was running during the test"));
                return Ok(());
            }
            let (state, hint) = match attempt {
                1 => ("is running", ""),
                _ => ("is still running", " Closing the window is not enough."),
            };
            self.ask(&format!(
                "{names} {state} and uses the mouse too.{hint} In another terminal run\n    \
                 systemctl --user stop mx4-linux.service\n\
                 and quit Solaar if you use it (also its tray icon). Then press [Enter].",
            ))?;
        }
        Ok(())
    }

    /// Scan, and ask to wake the mouse if it does not answer.
    fn awake(&mut self) -> Result<Json> {
        let mut result = self.scan();
        for _ in 0..2 {
            let Err(error) = &result else {
                break;
            };
            let question = format!(
                "{error}.\nMove the mouse to wake it (switch it on if it is off), then press [Enter]."
            );
            self.ask(&question)?;
            result = self.scan();
        }
        result
    }

    fn find_mouse(&mut self) -> Result<Json> {
        self.say("\nLooking for the mouse. This only reads.");
        let result = self.awake();
        let started = Instant::now();
        let result = result.and_then(|_| self.scan());
        let elapsed = started.elapsed().as_millis();
        let mut mouse = Json::Null;
        let found = self.step("Find the mouse", |_| {
            mouse = result?;
            let connection = if mouse["number"] == DIRECT {
                "Bluetooth".to_owned()
            } else {
                format!("Bolt receiver, slot {}", mouse["number"])
            };
            Ok(format!(
                "{} on {connection}, read in {elapsed} ms",
                text(&mouse["name"])
            ))
        })?;
        ensure!(found, "without a mouse there is nothing to test");
        self.identity = text(&mouse["stable_id"]);
        Ok(mouse)
    }

    fn inspect(&mut self, mouse: &Json) -> Result<()> {
        let identified = self.step("Identity", |_| {
            ensure!(
                mouse["stable_id"].is_string(),
                "the mouse did not tell its unit ID"
            );
            Ok("the mouse tells its unit ID".to_owned())
        })?;
        self.step("Battery", |_| {
            ensure!(mouse["battery"].is_string(), "no battery information");
            Ok(text(&mouse["battery"]))
        })?;
        self.step("Easy-Switch channels (only read)", |_| {
            let channels = &mouse["easy_switch"];
            ensure!(channels["supported"] == true, "not reported");
            let paired = list(&channels["hosts"])
                .iter()
                .filter(|host| host["paired"] == true)
                .count();
            Ok(format!("{} channels, {paired} paired", channels["count"]))
        })?;
        self.step("Settings", |guide| {
            let found: Vec<_> = settings(mouse).collect();
            let mut lines = Vec::new();
            for (name, value) in &found {
                lines.push(format!("      {name}: {value}"));
            }
            for line in lines {
                guide.say(&line);
                guide.summary.push(line);
            }
            let missing: Vec<_> = Setting::ALL
                .iter()
                .map(|setting| setting.name())
                .filter(|name| found.iter().all(|(found, _)| found != name))
                .collect();
            ensure!(missing.is_empty(), "missing: {}", missing.join(", "));
            Ok(format!("all {} are readable", found.len()))
        })?;
        self.step("Technical details", |guide| {
            let mut dev = guide.device()?;
            let firmware: Vec<_> = dev
                .firmware()?
                .iter()
                .map(|part| format!("{} {} {}", part.kind, part.name, part.version))
                .collect();
            let assignments = list(&descriptor(mouse, Setting::ReprogrammableKeys)["keys"])
                .iter()
                .map(|key| {
                    let own = &key["choices"][0]["label"];
                    format!("{} {} = {}", key["value"], text(&key["label"]), text(own))
                })
                .collect::<Vec<_>>();
            Ok(format!(
                "{}; buttons: {}",
                firmware.join(", "),
                assignments.join(", ")
            ))
        })?;
        ensure!(
            identified,
            "without an identity nothing may be changed on this mouse"
        );
        Ok(())
    }

    /// Change a setting to another value that the mouse offers, and back.
    fn change(&mut self, mouse: &Json, setting: Setting) -> Result<String> {
        let (original, other) = plan(descriptor(mouse, setting), setting)?;
        let (key, before) = (original.key, original.value.clone());
        self.restoring(original, |guide| {
            guide.write(setting, key, &other)?;
            let now = guide.read(setting, key)?;
            ensure!(now == other, "wrote {other} but the mouse has {now}");
            Ok(())
        })?;
        Ok(format!("{before} to {other} and back"))
    }

    /// The wheel mode, SmartShift in both modes, and the refusal in free spin.
    fn wheel_mode(&mut self, mouse: &Json) -> Result<()> {
        let (setting, shift) = (Setting::ScrollRatchet, Setting::SmartShift);
        let original = Original {
            setting,
            key: None,
            value: descriptor(mouse, setting)["value"].clone(),
        };
        if original.value.is_null() {
            return Ok(());
        }
        self.restoring(original, |guide| {
            let mode = |guide: &mut Self, value: u8| {
                guide.write(setting, None, &json!(value))?;
                let now = guide.read(setting, None)?;
                ensure!(now == value, "wrote {value} but the mouse has {now}");
                Ok(())
            };
            let free_spin = guide.step("scroll-ratchet to free spin", |guide| {
                mode(guide, 1)?;
                Ok(String::new())
            })?;
            // A ratcheted wheel would rightly accept it.
            if free_spin {
                guide.step("SmartShift is refused in free spin", |guide| {
                    match guide.write(shift, None, &json!(25)) {
                        Err(error) if error.to_string().contains("free spin") => Ok(String::new()),
                        Err(error) => Err(error),
                        Ok(()) => bail!("it was accepted"),
                    }
                })?;
            }
            let ratcheted = guide.step("scroll-ratchet to ratcheted", |guide| {
                mode(guide, 2)?;
                Ok(String::new())
            })?;
            if ratcheted {
                guide.step(shift.name(), |guide| {
                    // Only now the real threshold is visible.
                    let mouse = guide.scan()?;
                    guide.change(&mouse, shift)
                })?;
            }
            Ok(())
        })
        .or_else(|error| {
            // Without an interruption the steps above have already noted what went wrong.
            if error.is::<Interrupted>() {
                return Err(error);
            }
            self.step("scroll-ratchet back to your mode", |_| Err(error))
                .map(drop)
        })
    }

    fn haptics(&mut self, mouse: &Json) -> Result<()> {
        let level = descriptor(mouse, Setting::HapticLevel);
        let original = Original {
            setting: Setting::HapticLevel,
            key: None,
            value: level["value"].clone(),
        };
        // Some mice only have a few levels.
        let loud = if level["kind"] == "range" { 60 } else { 50 };
        let choices = list(&descriptor(mouse, Setting::HapticPlay)["choices"]);
        // COMPLETED is easy to feel.
        let waveform = choices
            .iter()
            .map(|choice| &choice["value"])
            .find(|value| **value == 7)
            .or(choices.first().map(|choice| &choice["value"]))
            .cloned();
        self.step("haptic-level off, then on with a pulse", |guide| {
            let waveform = waveform.context("the mouse offers no waveform")?;
            ensure!(
                !original.value.is_null(),
                "your level is unknown, so it is not changed"
            );
            guide.restoring(original, |guide| {
                guide.write(Setting::HapticLevel, None, &json!(0))?;
                let now = guide.read(Setting::HapticLevel, None)?;
                ensure!(now == 0, "wrote 0 but the mouse has {now}");
                match guide.write(Setting::HapticPlay, None, &waveform) {
                    Err(error) if error.to_string().contains("Haptics are off") => {}
                    Err(error) => return Err(error),
                    Ok(()) => bail!("a pulse was accepted while haptics are off"),
                }
                guide.write(Setting::HapticLevel, None, &json!(loud))?;
                let now = guide.read(Setting::HapticLevel, None)?;
                ensure!(now == loud, "wrote {loud} but the mouse has {now}");
                guide.ask("Put your hand on the mouse and press [Enter] to feel a pulse.")?;
                guide.awake()?;
                guide.write(Setting::HapticPlay, None, &waveform)?;
                guide.confirm("Did you feel it?")?;
                guide.awake()?;
                Ok(format!("0, then {loud}; you felt the pulse"))
            })
        })?;
        Ok(())
    }

    fn listening(&mut self, mouse: &Json) -> Result<()> {
        self.ask(
            "Next: the buttons report to this program for a while instead of doing their normal work. They are given back afterwards. Press [Enter] to start.",
        )?;
        self.awake()?;
        let mut native = None;
        let ready = self.step("Listen to the buttons", |guide| {
            native = Some(guide.owned_reporting()?);
            guide.listen()
        })?;
        if native.is_none() {
            // No session was started, so there is nothing to stop or compare.
            return Ok(());
        }
        if ready {
            self.press_everything(mouse)?;
            self.panel_motion()?;
            self.thumb_wheel()?;
            // Before the next steps hide or excuse a setting that changed by itself.
            if let Ok(now) = self.scan() {
                self.find_lost(&now);
            }
            self.step("Change a setting while listening", |guide| {
                guide.request(json!({"op": "battery"}))?;
                guide.change(mouse, Setting::Dpi)
            })?;
            self.off_and_on(mouse["number"] == DIRECT)?;
        }
        self.step("Stop listening", |guide| {
            guide.engine.stop();
            let events = guide.take_events();
            let error = events.iter().find(|event| event["type"] == "error");
            if let Some(error) = error {
                bail!("{}", text(&error["message"]));
            }
            ensure!(
                guide.stopped == Some(true),
                "no confirmation that the buttons were given back"
            );
            Ok(String::new())
        })?;
        self.step("The buttons are native again", |guide| {
            let now = guide.owned_reporting()?;
            let before = native.context("the state before is unknown")?;
            // Switching off also clears a diversion that another program had left behind.
            let given_back = now
                .iter()
                .zip(&before)
                .all(|((_, now), (_, before))| now & !before == 0);
            ensure!(
                given_back,
                "before {before:x?}, now {now:x?} (control or 0 for the thumb wheel, flags)"
            );
            let journal = Ownership::acquire(&guide.identity, &guide.journals)?;
            ensure!(
                journal.read()?.is_none(),
                "the ownership record was not cleared"
            );
            guide.confirm(
                "In a browser or file manager, try the back and forward buttons and the thumb wheel. Do they do their normal work again? (Actions that you assigned in MX4 Linux do not run while it is stopped; a function assigned in the mouse itself stays.)",
            )?;
            Ok(String::new())
        })?;
        Ok(())
    }

    /// The temporary reporting flags of every button we use, and of the thumb wheel as control 0.
    fn owned_reporting(&self) -> Result<Vec<(u16, u16)>> {
        let mut dev = self.device()?;
        let mut flags = Vec::new();
        for (cid, _) in BUTTONS {
            let reporting = features::reporting(&mut dev, cid)?;
            flags.push((cid, reporting.flags & OWNED_BITS));
        }
        let thumb = thumb_wheel::read_status(&mut dev)?;
        flags.push((0, thumb.is_diverted().into()));
        Ok(flags)
    }

    fn listen(&mut self) -> Result<String> {
        self.stopped = None;
        let controls = BUTTONS.map(|(cid, _)| cid);
        self.request(
            json!({"op": "listen", "controls": controls, "ring_button": PANEL, "raw_xy": true,
            "thumb_wheel": true}),
        )?;
        let events = self.take_events();
        let find = |kind: &str| events.iter().find(|event| event["type"] == kind);
        if let Some(error) = find("error") {
            bail!("{}", text(&error["message"]));
        }
        let ready = find("ready").context("no confirmation")?;
        let wheel = &ready["thumb_wheel"];
        Ok(format!(
            "ready, thumb wheel resolution {} (native {})",
            wheel["diverted_resolution"], wheel["native_resolution"]
        ))
    }

    fn press_everything(&mut self, mouse: &Json) -> Result<()> {
        self.instruct(
            "Press and release each of these once, in any order. The mouse may pulse at each press. You have 60 seconds ([Enter] skips the rest):",
        )?;
        for (_, name) in BUTTONS {
            self.say(&format!("    - {name}"));
        }
        let mut pressed = BTreeSet::new();
        let mut missing: Vec<_> = BUTTONS.to_vec();
        // The last word about the pulses; nothing is said while they work.
        let mut pulses = None;
        let result = self.wait_for(|guide, event| {
            if event["source"] == "haptic" {
                pulses = Some(text(&event["message"]));
            }
            if event["type"] != "button" {
                return false;
            }
            let control = event["control"].as_u64().unwrap_or(0);
            if event["pressed"] == true {
                pressed.insert(control);
                // The pulse that the Actions Ring gives.
                let pulse = json!({"id": 1, "op": "haptic", "waveform": 0});
                guide.engine.handle(&pulse);
            } else if pressed.remove(&control)
                && let Some(at) = missing
                    .iter()
                    .position(|(cid, _)| u64::from(*cid) == control)
            {
                let (_, name) = missing.remove(at);
                guide.say(&format!("      seen: {name}"));
            }
            missing.is_empty()
        });
        self.step("Every button reports", |_| {
            let names: Vec<_> = missing.iter().map(|(_, name)| *name).collect();
            result?.done(format_args!("not seen: {}", names.join(", ")))?;
            Ok(String::new())
        })?;
        // The answer to the last pulse.
        for event in self.take_events() {
            if event["source"] == "haptic" {
                pulses = Some(text(&event["message"]));
            }
        }
        if let Some(problem) = pulses.filter(|text| !text.contains("available again")) {
            if descriptor(mouse, Setting::HapticLevel)["value"] == 0 {
                self.summary
                    .push(format!("NOTE  Pulses while listening: {problem}"));
            } else {
                self.step("Pulses while listening", |_| bail!(problem))?;
            }
        }
        Ok(())
    }

    fn panel_motion(&mut self) -> Result<()> {
        self.instruct(
            "Hold the haptic panel down, move the mouse a little, then let go. You have 60 seconds ([Enter] skips).",
        )?;
        let (mut held, mut steps) = (false, 0);
        let result = self.wait_for(|_, event| {
            match event["type"].as_str() {
                Some("button") if event["control"] == PANEL => held = event["pressed"] == true,
                Some("motion") if held => steps += 1,
                _ => {}
            }
            !held && steps > 0
        });
        self.step("Movement while the panel is held", |_| {
            result?.done("no movement was reported")?;
            Ok(format!("{steps} steps"))
        })?;
        Ok(())
    }

    fn thumb_wheel(&mut self) -> Result<()> {
        self.instruct("Turn the thumb wheel a little forward, then backward. You have 60 seconds ([Enter] skips).")?;
        let (mut up, mut down) = (false, false);
        let result = self.wait_for(|_, event| {
            if event["type"] == "thumb" {
                let rotation = event["rotation"].as_i64().unwrap_or(0);
                up |= rotation > 0;
                down |= rotation < 0;
            }
            up && down
        });
        self.step("Thumb wheel in both directions", |_| {
            result?.done(format_args!("seen: one way {up}, other way {down}"))?;
            Ok(String::new())
        })?;
        Ok(())
    }

    fn off_and_on(&mut self, bluetooth: bool) -> Result<()> {
        self.instruct("Switch the mouse OFF with the switch on its bottom and wait. This can take 15 seconds. You have 60 seconds ([Enter] skips).")?;
        let (mut lost, mut disconnected, mut back) = (false, false, false);
        let result = self.wait_for(|_, event| {
            // Over Bluetooth the whole device disappears, which ends the session. Any other end is a
            // fault, which `wait_for` reports.
            lost |= event["type"] == "error"
                && text(&event["message"]).starts_with("The connection to the mouse was lost");
            disconnected = bluetooth && lost && event["type"] == "stopped";
            // Switched on again before the listener looked.
            back = event["reconnected"] == true;
            disconnected || event["type"] == "warning" && event["source"].is_null()
        });
        // Also after a skip: it may be off without being noticed yet.
        self.was_off = true;
        let noticed = self.step("Switching off is noticed", |_| {
            result?.done("nothing was noticed")?;
            let detail = if back {
                "it was back before the check"
            } else {
                ""
            };
            Ok(detail.to_owned())
        })?;
        if !noticed {
            self.ask("Make sure the mouse is switched ON and move it, then press [Enter].")?;
            // Over Bluetooth the session ends once the program notices.
            self.engine.tick();
            self.take_events();
            if self.stopped.is_some() {
                self.step("Listen to the buttons again", |guide| {
                    guide.awake()?;
                    guide.listen()
                })?;
            }
            return Ok(());
        }
        self.step("The buttons come back after switching on", |guide| {
            if disconnected {
                guide.ask(
                    "Switch the mouse ON, wait until the pointer moves, then press [Enter].",
                )?;
                guide.awake()?;
                guide.listen()?;
            } else if !back {
                guide.instruct(
                    "Switch the mouse ON again and move it. You have 60 seconds ([Enter] skips).",
                )?;
                guide
                    .wait_for(|_, event| event["reconnected"] == true)?
                    .done("the mouse did not come back")?;
            }
            guide.instruct(
                "Press and release the back button once more. You have 60 seconds ([Enter] skips).",
            )?;
            let pressed = guide.wait_for(|_, event| {
                event["type"] == "button" && event["control"] == 83 && event["pressed"] == false
            })?;
            pressed.done("the back button did not report")?;
            Ok(String::new())
        })?;
        Ok(())
    }

    fn print_summary(&mut self) {
        let mut lines = vec![format!(
            "\n===== Summary, please paste this =====\nMX4 Linux {} hardware check",
            env!("CARGO_PKG_VERSION")
        )];
        lines.append(&mut self.summary);
        lines.push(match self.failed {
            0 => "RESULT: everything passed".to_owned(),
            failed => format!("RESULT: {failed} failed"),
        });
        if let Some(log) = &self.log {
            lines.push(format!("Log of all reports: {}", log.display()));
        }
        lines.push("===== End =====".to_owned());
        self.say(&lines.join("\n"));
        if self.service_stopped {
            self.say("Start the installed version again: systemctl --user start mx4-linux.service");
        }
    }
}

fn text(value: &Json) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn list(value: &Json) -> &[Json] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn settings(mouse: &Json) -> impl Iterator<Item = (&str, &Json)> {
    list(&mouse["settings"])
        .iter()
        .filter_map(|setting| Some((setting["name"].as_str()?, &setting["value"])))
}

/// The scanned setting, or null.
fn descriptor(mouse: &Json, setting: Setting) -> &Json {
    list(&mouse["settings"])
        .iter()
        .find(|found| found["name"] == setting.name())
        .unwrap_or(&Json::Null)
}

/// The value a setting has now, and another one that the mouse offers.
fn plan(descriptor: &Json, setting: Setting) -> Result<(Original, Json)> {
    let other_choice = |choices: &Json, now: &Json| {
        let values: Vec<_> = list(choices)
            .iter()
            .map(|choice| &choice["value"])
            .collect();
        let at = values.iter().position(|value| *value == now)?;
        let before = at.checked_sub(1);
        let other = values
            .get(at + 1)
            .or(before.and_then(|at| values.get(at)))?;
        Some((*other).clone())
    };
    let mut key = None;
    let mut value = descriptor["value"].clone();
    let other = match descriptor["kind"].as_str() {
        Some("toggle") => value.as_bool().map(|on| json!(!on)),
        Some("range") => value.as_i64().map(|now| {
            let below_maximum = descriptor["maximum"].as_i64().is_some_and(|max| now < max);
            json!(if below_maximum { now + 1 } else { now - 1 })
        }),
        Some("choice") => other_choice(&descriptor["choices"], &value),
        Some("map_choice") => list(&descriptor["keys"])
            .iter()
            .find(|key| key["value"] == 83)
            .and_then(|back| {
                key = Some(83);
                value = value["83"].clone();
                // Forward is easier on the user than a left click.
                let forward = list(&back["choices"])
                    .iter()
                    .map(|choice| &choice["value"])
                    .find(|choice| **choice == 86 && **choice != value);
                forward
                    .cloned()
                    .or_else(|| other_choice(&back["choices"], &value))
            }),
        _ => bail!("the mouse does not offer this setting"),
    };
    let other = other.ok_or_else(|| anyhow!("no other value is available"))?;
    let original = Original {
        setting,
        key,
        value,
    };
    Ok((original, other))
}

/// Other programs that use the mouse.
pub fn running(proc: &Path) -> BTreeSet<&'static str> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(command) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let command = String::from_utf8_lossy(&command);
        let mut names = command
            .split('\0')
            .map(|argument| argument.rsplit('/').next().unwrap_or_default());
        let mut name = names.next().unwrap_or_default();
        // The script or module that it runs, after options such as -m.
        if name.starts_with("python") {
            name = names
                .find(|name| !name.starts_with('-'))
                .unwrap_or_default();
        }
        if name == "solaar" {
            found.insert("Solaar");
        } else if name == "mx4-linux" || name.split('.').next() == Some("mx4_linux") {
            found.insert("MX4 Linux");
        }
    }
    found
}

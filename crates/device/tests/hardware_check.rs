//! The guided hardware test against the simulated mouse, with a simulated user.

mod support;

#[allow(dead_code)] // Its `main` and the log of the real device.
#[path = "../examples/hardware_check.rs"]
mod hardware_check;

use std::{
    fs::{self, File},
    io::{self, PipeWriter, Write},
    os::fd::OwnedFd,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::Result;
use hardware_check::Guide;
use mx4_device::hidraw::Connection::Bolt;
use serde_json::Value as Json;
use support::{Fault, Sim, Sleep};

#[derive(Clone, Default)]
struct Screen(Arc<Mutex<String>>);

impl Screen {
    fn text(&self) -> String {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Write for Screen {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut text = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        text.push_str(&String::from_utf8_lossy(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Do what a line on the screen asks for.
fn obey(line: &str, sim: &Sim, keyboard: &mut PipeWriter) -> io::Result<()> {
    if line.contains("[y/n]") {
        return keyboard.write_all(b"y\n");
    }
    if line.contains("press [Enter]") || line.contains("Press [Enter]") {
        return keyboard.write_all(b"\n");
    }
    let mut state = sim.lock();
    let mut click = |cid| {
        state.press(cid);
        state.release(cid);
    };
    if line.starts_with("Press and release each") {
        [416, 82, 83, 86, 195, 196].into_iter().for_each(click);
    } else if line.starts_with("Press and release the back button") {
        click(83);
    } else if line.starts_with("Hold the haptic panel") {
        state.press(416);
        state.raw_xy(5, -3);
        state.release(416);
    } else if line.starts_with("Turn the thumb wheel") {
        state.turn_thumb_wheel(4, 1, 1, 0);
        state.turn_thumb_wheel(-4, 2, 2, 0);
    } else if line.starts_with("Switch the mouse OFF") {
        state.sleep(Sleep::Refused(8));
        state.link(true); // Virtual time stands still here, so the next heartbeat has to be triggered.
    } else if line.starts_with("Switch the mouse ON") {
        state.wake();
        state.link(true);
    }
    Ok(())
}

struct Outcome {
    passed: bool,
    screen: String,
    before: Json,
    after: Json,
    journal_left: bool,
}

/// Run the test. The user presses Ctrl+C at the line that contains `interrupt`.
fn check(sim: &Sim, read_only: bool, interrupt: Option<&'static str>) -> Result<Outcome> {
    // The back button already has its own function; putting it back writes just that.
    sim.lock().mouse.control(83).mapping = 83;
    let before = sim.lock().mouse.to_recording();
    let journals = tempfile::tempdir()?;
    let (input, mut keyboard) = io::pipe()?;
    let (signals, mut signal) = io::pipe()?;
    let screen = Screen::default();
    let done = AtomicBool::new(false);
    let passed = thread::scope(|scope| {
        let user = || -> io::Result<()> {
            let mut read = 0;
            while !done.load(Ordering::Relaxed) {
                let text = screen.text();
                while let Some(length) = text[read..].find('\n') {
                    let line = &text[read..read + length];
                    read += length + 1;
                    if interrupt.is_some_and(|interrupt| line.contains(interrupt)) {
                        signal.write_all(b"x")?;
                    } else {
                        obey(line, sim, &mut keyboard)?;
                    }
                }
                thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        let user = scope.spawn(user);
        let mut guide = Guide::new(
            sim.hardware(),
            journals.path(),
            File::from(OwnedFd::from(input)),
            signals.into(),
            screen.clone(),
        );
        let passed = guide.run(read_only);
        done.store(true, Ordering::Relaxed);
        user.join().expect("simulated user")?;
        passed
    })?;
    let mut journal_left = false;
    for entry in fs::read_dir(journals.path())? {
        journal_left |= entry?.path().extension().is_some_and(|kind| kind == "json");
    }
    let after = sim.lock().mouse.to_recording();
    Ok(Outcome {
        passed,
        screen: screen.text(),
        before,
        after,
        journal_left,
    })
}

#[test]
fn the_whole_test_passes_and_leaves_the_mouse_as_it_was() -> Result<()> {
    let sim = Sim::new(Bolt);
    let outcome = check(&sim, false, None)?;
    let screen = &outcome.screen;
    assert!(outcome.passed, "{screen}");
    assert_eq!(outcome.after, outcome.before, "{screen}");
    assert!(!outcome.journal_left);
    let (_, summary) = screen.split_once("===== Summary").expect("summary");
    assert!(summary.contains("RESULT: everything passed"), "{summary}");
    assert_eq!(summary.matches("PASS").count(), 28, "{summary}");
    assert!(!summary.contains("workstation") && !summary.contains("5e1f0d3c"));
    assert!(summary.contains("reprogrammable-keys: 83 to 86 and back"));
    let switched = sim.writes().iter().any(|report| report[2] == 10);
    assert!(!switched, "the mouse was sent to another computer");
    assert_eq!(sim.lock().mouse.played.first(), Some(&7));
    Ok(())
}

#[test]
fn the_read_only_part_sends_no_change() -> Result<()> {
    let sim = Sim::new(Bolt);
    let outcome = check(&sim, true, None)?;
    assert!(outcome.passed, "{}", outcome.screen);
    assert_eq!(sim.writes(), Vec::<Vec<u8>>::new());
    // Without a mouse it asks to wake it and then gives up.
    let sim = Sim::new(Bolt);
    sim.lock().asleep = Some(Sleep::Refused(9));
    let outcome = check(&sim, true, None)?;
    assert!(!outcome.passed);
    assert_eq!(
        outcome.screen.matches("Move the mouse to wake it").count(),
        2
    );
    Ok(())
}

#[test]
fn ctrl_c_puts_everything_back() -> Result<()> {
    for (line, setup) in [
        ("Put your hand on the mouse", None),
        ("PASS  scroll-ratchet to free spin", None),
        ("Turn the thumb wheel", None),
        // While the panel is used, one restoring write is lost as well.
        ("Hold the haptic panel", Some(Fault::LoseRequest)),
    ] {
        let sim = Sim::new(Bolt);
        sim.lock().mouse.haptic[1] = 40;
        if let Some(fault) = setup {
            sim.lock().fail(0x19B0, 0x20, 2, 1, fault);
        }
        let outcome = check(&sim, false, Some(line))?;
        assert!(!outcome.passed);
        assert!(outcome.screen.contains("STOPPED: Interrupted"), "{line}");
        assert_eq!(outcome.after, outcome.before, "{line}: {}", outcome.screen);
        assert!(!outcome.journal_left, "{line}");
    }
    Ok(())
}

#[test]
fn a_setting_that_does_not_go_back_is_tried_again_and_then_named() -> Result<()> {
    let sim = Sim::new(Bolt);
    // The first write of the resolution works, the next two are lost.
    sim.lock().fail(0x2201, 0x30, 1, 2, Fault::LoseRequest);
    let outcome = check(&sim, false, None)?;
    assert!(!outcome.passed);
    assert_eq!(outcome.after, outcome.before, "{}", outcome.screen);
    assert!(
        outcome
            .screen
            .contains("FAIL  dpi: could not be put back at once")
    );

    let sim = Sim::new(Bolt);
    sim.lock().fail(0x2201, 0x30, 1, 99, Fault::LoseRequest);
    let outcome = check(&sim, false, None)?;
    let command = r#"mx4-linux set '["/dev/hidraw7",2]' dpi 1000"#;
    assert!(outcome.screen.contains(command), "{}", outcome.screen);
    Ok(())
}

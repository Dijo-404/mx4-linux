//! The guided hardware test against the simulated mouse, with a simulated user.

mod support;

#[allow(dead_code)] // Its `main` and the log of the real device.
#[path = "../examples/hardware_check.rs"]
mod hardware_check;

use std::{
    fs::{self, File},
    io::{self, PipeWriter, Write},
    os::fd::OwnedFd,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::Result;
use hardware_check::Guide;
use mx4_core::reporting::Ownership;
use mx4_device::hidraw::Connection::Bolt;
use serde_json::Value as Json;
use support::{Fault, IDENTITY, Sim, Sleep, State};

/// What was printed, and the keyboard of a user who presses Enter once more after every step.
#[derive(Clone)]
struct Screen(Arc<Mutex<String>>, Arc<PipeWriter>);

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
        let new = String::from_utf8_lossy(bytes);
        text.push_str(&new);
        if new.starts_with("PASS") {
            (&*self.1).write_all(b"\n")?;
        }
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

/// What happens at the line that contains the text, instead of what the line asks for.
struct Twist {
    line: &'static str,
    action: fn(&mut State),
    ctrl_c: bool,
}

fn ctrl_c(line: &'static str) -> Option<Twist> {
    Some(Twist {
        line,
        action: |_| {},
        ctrl_c: true,
    })
}

fn check(sim: &Sim, read_only: bool, twist: Option<Twist>) -> Result<Outcome> {
    check_in(tempfile::tempdir()?.path(), sim, read_only, twist)
}

/// Run the test.
fn check_in(journals: &Path, sim: &Sim, read_only: bool, twist: Option<Twist>) -> Result<Outcome> {
    // The back button already has its own function; putting it back writes just that.
    sim.lock().mouse.control(83).mapping = 83;
    let before = sim.lock().mouse.to_recording();
    let (input, mut keyboard) = io::pipe()?;
    let (signals, mut signal) = io::pipe()?;
    let screen = Screen(Arc::default(), Arc::new(keyboard.try_clone()?));
    let done = AtomicBool::new(false);
    let passed = thread::scope(|scope| {
        let user = || -> io::Result<()> {
            let mut read = 0;
            while !done.load(Ordering::Relaxed) {
                let text = screen.text();
                while let Some(length) = text[read..].find('\n') {
                    let line = &text[read..read + length];
                    read += length + 1;
                    match &twist {
                        Some(twist) if line.contains(twist.line) => {
                            (twist.action)(&mut sim.lock());
                            if twist.ctrl_c {
                                signal.write_all(b"x")?;
                            }
                        }
                        _ => obey(line, sim, &mut keyboard)?,
                    }
                }
                thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        let user = scope.spawn(user);
        let mut guide = Guide::new(
            sim.hardware(),
            journals,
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
    for entry in fs::read_dir(journals)? {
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
    assert!(outcome.screen.contains("This run only reads"));
    assert!(!outcome.screen.contains("is changed for a moment"));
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
        let outcome = check(&sim, false, ctrl_c(line))?;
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

#[test]
fn an_unknown_haptic_level_is_not_changed() -> Result<()> {
    let sim = Sim::new(Bolt);
    sim.lock().mouse.haptic[1] = 40;
    // The second scan does not see the level.
    sim.lock().fail(0x19B0, 0x10, 2, 1, Fault::LoseReply);
    let outcome = check(&sim, false, None)?;
    let screen = &outcome.screen;
    assert_eq!(outcome.after, outcome.before, "{screen}");
    let reason = "your level is unknown, so it is not changed";
    assert!(screen.contains(reason), "{screen}");
    assert!(!screen.contains("NOT PUT BACK"), "{screen}");
    Ok(())
}

#[test]
fn stored_values_that_the_settings_do_not_show_are_put_back() -> Result<()> {
    for (mode, stop) in [(2, None), (1, None), (2, Some("Turn the thumb wheel"))] {
        let sim = Sim::new(Bolt);
        {
            let mouse = &mut sim.lock().mouse;
            (mouse.mode, mouse.threshold) = (mode, 100);
            mouse.haptic[..2].copy_from_slice(&[0, 30]);
        }
        let outcome = check(&sim, false, stop.and_then(ctrl_c))?;
        assert_eq!(outcome.passed, stop.is_none(), "{}", outcome.screen);
        assert_eq!(outcome.after, outcome.before, "{}", outcome.screen);
    }

    let sim = Sim::new(Bolt);
    sim.lock().mouse.haptic[..2].copy_from_slice(&[0, 30]);
    let twist = Twist {
        line: "Do they work as usual?",
        action: |state| state.fail(0x19B0, 0x20, 0, 99, Fault::LoseRequest),
        ctrl_c: true,
    };
    let screen = check(&sim, false, Some(twist))?.screen;
    let warning = "NOT EXACTLY AS BEFORE  haptic-level: the mouse stored [0, 30]";
    assert!(screen.contains(warning), "{screen}");
    assert!(screen.contains("RESULT: 2 failed"), "{screen}");
    Ok(())
}

#[test]
fn one_lost_reply_at_the_end_is_no_changed_setting() -> Result<()> {
    let twists: [fn(&mut State); 6] = [
        |state| state.fail(0x19B0, 0x10, 0, 1, Fault::LoseReply),
        |state| state.fail(0x19B0, 0x10, 1, 1, Fault::LoseReply),
        |state| state.fail(0x19B0, 0x10, 2, 1, Fault::LoseReply),
        |state| state.fail(0x19B0, 0x10, 3, 1, Fault::LoseReply),
        |state| state.fail(0x19B0, 0x10, 4, 1, Fault::LoseReply),
        |state| state.fail(0x19B0, 0x10, 5, 1, Fault::LoseReply),
    ];
    for (skip, action) in twists.into_iter().enumerate() {
        let sim = Sim::new(Bolt);
        let twist = Twist {
            line: "PASS  Stop listening",
            action,
            ctrl_c: false,
        };
        let outcome = check(&sim, false, Some(twist))?;
        assert!(outcome.passed, "{skip}: {}", outcome.screen);
    }
    Ok(())
}

#[test]
fn a_threshold_is_put_back_although_the_wheel_is_in_free_spin() -> Result<()> {
    // The writes: free spin, ratcheted, another threshold, and the old one, which is lost.
    for (lost, commands) in [(1, 0), (99, 1)] {
        let sim = Sim::new(Bolt);
        sim.lock().mouse.mode = 1;
        sim.lock().fail(0x2111, 0x20, 3, lost, Fault::LoseRequest);
        let outcome = check(&sim, false, None)?;
        let screen = &outcome.screen;
        assert!(!outcome.passed);
        assert_eq!(outcome.after == outcome.before, lost == 1, "{screen}");
        let set = r#"mx4-linux set '["/dev/hidraw7",2]'"#;
        let command =
            format!("{set} scroll-ratchet 2 && {set} smart-shift 18 && {set} scroll-ratchet 1");
        assert_eq!(screen.matches(&command).count(), commands, "{screen}");
        let last = "FAIL  All settings are as before: see NOT PUT BACK";
        assert_eq!(screen.contains(last), lost == 99, "{screen}");
    }
    Ok(())
}

#[test]
fn settings_lost_by_switching_off_are_put_back() -> Result<()> {
    let sim = Sim::new(Bolt);
    sim.lock().mouse.dpi = 2400;
    sim.lock().forget = |mouse| {
        mouse.dpi = mouse.dpi_default;
        (mouse.mode, mouse.threshold) = (1, 10);
    };
    let outcome = check(&sim, false, None)?;
    let screen = &outcome.screen;
    assert!(outcome.passed, "{screen}");
    assert_eq!(outcome.after, outcome.before, "{screen}");
    for note in [
        "NOTE  dpi changed from 2400 to 1000",
        "NOTE  scroll-ratchet changed from 2 to 1",
    ] {
        assert!(screen.contains(note), "{note}: {screen}");
    }
    assert_eq!(screen.matches("NOTE").count(), 2, "{screen}");

    // A lost button assignment also ends the session, because the listener takes it for a change by
    // another program.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.control(86).mapping = 82;
    sim.lock().forget = |mouse| mouse.control(86).mapping = 0;
    let outcome = check(&sim, false, None)?;
    let note = "NOTE  reprogrammable-keys of button 86 changed from 82 to 86";
    assert!(outcome.screen.contains(note), "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before, "{}", outcome.screen);

    // Without switching off, a changed setting is a fault, but it is put back too.
    let sim = Sim::new(Bolt);
    let twist = Twist {
        line: "Turn the thumb wheel",
        action: |state| state.mouse.dpi = 3000,
        ctrl_c: true,
    };
    let outcome = check(&sim, false, Some(twist))?;
    let line = "FAIL  dpi changed from 1000 to 3000";
    assert!(outcome.screen.contains(line), "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before);
    Ok(())
}

#[test]
fn buttons_that_are_not_given_back_are_tried_again_and_then_named() -> Result<()> {
    let warning = "BUTTONS NOT GIVEN BACK";
    // The end of the session gives up, a later attempt succeeds.
    let sim = Sim::new(Bolt);
    let twist = Twist {
        line: "Turn the thumb wheel",
        action: |state| state.fail(0x1B04, 0x20, 0, 6, Fault::LoseRequest),
        ctrl_c: true,
    };
    let outcome = check(&sim, false, Some(twist))?;
    assert!(!outcome.journal_left, "{}", outcome.screen);
    assert!(!outcome.screen.contains(warning), "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before, "{}", outcome.screen);

    // The mouse stays off.
    let sim = Sim::new(Bolt);
    let outcome = check(&sim, false, ctrl_c("Switch the mouse ON again"))?;
    assert!(!outcome.passed && outcome.journal_left);
    let (_, summary) = outcome.screen.split_once("===== Summary").expect("summary");
    assert!(summary.contains(warning), "{summary}");
    assert!(summary.contains("NOT COMPARED"), "{summary}");
    Ok(())
}

#[test]
fn buttons_of_an_earlier_run_are_given_back_first() -> Result<()> {
    let journals = tempfile::tempdir()?;
    Ownership::acquire(IDENTITY, journals.path())?.touch(83, 0, 83, 1)?;
    let sim = Sim::new(Bolt);
    sim.lock().mouse.control(83).reporting = 1;
    let outcome = check_in(journals.path(), &sim, true, None)?;
    assert!(outcome.passed && outcome.journal_left, "{}", outcome.screen);
    assert!(sim.writes().is_empty(), "the read-only part recovered");

    let outcome = check_in(journals.path(), &sim, false, None)?;
    assert!(outcome.passed, "{}", outcome.screen);
    assert!(!outcome.journal_left);
    assert_eq!(sim.lock().mouse.control(83).reporting, 0);
    Ok(())
}

#[test]
fn a_session_that_ended_is_reported_once() -> Result<()> {
    // Another program has diverted the thumb wheel, so nothing is touched.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.thumb[0] = 1;
    let outcome = check(&sim, false, None)?;
    let screen = &outcome.screen;
    assert!(screen.contains("FAIL  Listen to the buttons"), "{screen}");
    assert!(screen.contains("RESULT: 1 failed"), "{screen}");

    // The session ends together with the last button that is waited for.
    let sim = Sim::new(Bolt);
    let twist = Twist {
        line: "Press and release each",
        action: |state| {
            for cid in [416, 82, 83, 86, 195, 196] {
                state.press(cid);
                state.release(cid);
            }
            state.mouse.control(416).reporting = 1;
            state.link(true);
        },
        ctrl_c: false,
    };
    let outcome = check(&sim, false, Some(twist))?;
    let screen = &outcome.screen;
    assert!(screen.contains("PASS  Every button reports"), "{screen}");
    let ended = "FAIL  Thumb wheel in both directions: the session has already ended";
    assert!(screen.contains(ended), "{screen}");
    assert!(screen.contains("PASS  Stop listening"), "{screen}");
    Ok(())
}

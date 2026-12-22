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
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::Result;
use hardware_check::Guide;
use mx4_core::reporting::Ownership;
use mx4_device::{
    hidpp::{ONE_SHOT_SOFTWARE_ID, SOFTWARE_ID},
    hidraw::Connection::{Bluetooth, Bolt},
};
use serde_json::Value as Json;
use support::{Fault, IDENTITY, Sim, Sleep, State};

/// What was printed, and the keyboard of a user who presses Enter once more after every step.
/// The number counts the bytes that the user has read and reacted to.
#[derive(Clone)]
struct Screen(Arc<Mutex<String>>, Arc<PipeWriter>, Arc<AtomicUsize>);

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

    /// Go on when the user has reacted, so that no test depends on who is faster.
    fn flush(&mut self) -> io::Result<()> {
        let length = self.text().len();
        for _ in 0..5000 {
            if self.2.load(Ordering::Acquire) >= length {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

/// Do what a line on the screen asks for.
fn obey(line: &str, sim: &Sim, keyboard: &mut PipeWriter) -> io::Result<()> {
    if line.contains("Type y or n") {
        return keyboard.write_all(b"y\n");
    }
    if line.starts_with("Switch the mouse ON") {
        wake(&mut sim.lock());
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
        if state.connection == Bluetooth {
            state.unplugged = true;
        } else {
            state.sleep(Sleep::Refused(8));
            state.link(true); // Virtual time stands still here, so the next heartbeat has to be triggered.
        }
    }
    Ok(())
}

fn wake(state: &mut State) {
    state.unplugged = false;
    state.wake();
    state.link(true);
}

struct Outcome {
    passed: bool,
    screen: String,
    before: Json,
    after: Json,
    journal_left: bool,
}

/// What happens once, at the first line that contains the text, instead of what the line asks for.
struct Twist {
    line: &'static str,
    action: fn(&mut State),
    /// Typed after that.
    keys: &'static str,
    ctrl_c: bool,
}

fn ctrl_c(line: &'static str) -> Option<Twist> {
    Some(Twist {
        line,
        action: |_| {},
        keys: "",
        ctrl_c: true,
    })
}

fn answer(line: &'static str, action: fn(&mut State), keys: &'static str) -> Twist {
    Twist {
        line,
        action,
        keys,
        ctrl_c: false,
    }
}

fn check(sim: &Sim, read_only: bool, twists: impl IntoIterator<Item = Twist>) -> Result<Outcome> {
    check_in(tempfile::tempdir()?.path(), sim, read_only, twists)
}

/// Run the test.
fn check_in(
    journals: &Path,
    sim: &Sim,
    read_only: bool,
    twists: impl IntoIterator<Item = Twist>,
) -> Result<Outcome> {
    let mut twists: Vec<_> = twists.into_iter().collect();
    // The back button already has its own function; putting it back writes just that.
    sim.lock().mouse.control(83).mapping = 83;
    let before = sim.lock().mouse.to_recording();
    let (input, mut keyboard) = io::pipe()?;
    let (signals, mut signal) = io::pipe()?;
    let screen = Screen(
        Arc::default(),
        Arc::new(keyboard.try_clone()?),
        Arc::default(),
    );
    let done = AtomicBool::new(false);
    let passed = thread::scope(|scope| {
        let user = || -> io::Result<()> {
            let mut read = 0;
            while !done.load(Ordering::Relaxed) {
                let text = screen.text();
                while let Some(length) = text[read..].find('\n') {
                    let line = &text[read..read + length];
                    read += length + 1;
                    match twists.iter().position(|twist| line.contains(twist.line)) {
                        Some(at) => {
                            let twist = twists.remove(at);
                            (twist.action)(&mut sim.lock());
                            keyboard.write_all(twist.keys.as_bytes())?;
                            if twist.ctrl_c {
                                signal.write_all(b"x")?;
                            }
                        }
                        None => obey(line, sim, &mut keyboard)?,
                    }
                    screen.2.store(read, Ordering::Release);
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
        guide.proc = Some(journals.join("proc"));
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
        let restored = "PASS  All settings are as before";
        assert!(outcome.screen.contains(restored), "{}", outcome.screen);
        if line.starts_with("PASS") {
            let next = "STOP  SmartShift is refused in free spin";
            assert!(outcome.screen.contains(next), "{}", outcome.screen);
            assert!(!outcome.screen.contains("PASS  dpi"), "{}", outcome.screen);
        }
    }
    Ok(())
}

#[test]
fn the_check_has_a_software_id_of_its_own() {
    let own = hardware_check::SOFTWARE_ID;
    assert!(![SOFTWARE_ID, ONE_SHOT_SOFTWARE_ID].contains(&own));
    assert!(
        (8..16).contains(&own),
        "without the high bit it is a notification"
    );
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
    let command = r#"cargo run -p mx4-linux -- set '["/dev/hidraw7",2]' dpi 1000"#;
    assert!(outcome.screen.contains(command), "{}", outcome.screen);
    let hint = "take the ID from `cargo run -p mx4-linux -- devices --json`";
    assert_eq!(outcome.screen.matches(hint).count(), 1);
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
        line: "Do they do their normal work again?",
        action: |state| state.fail(0x19B0, 0x20, 0, 99, Fault::LoseRequest),
        keys: "",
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
            keys: "",
            ctrl_c: false,
        };
        let outcome = check(&sim, false, Some(twist))?;
        assert!(outcome.passed, "{skip}: {}", outcome.screen);
    }
    Ok(())
}

#[test]
fn a_failed_step_does_not_blame_the_mouse_for_what_depends_on_it() -> Result<()> {
    let losses: [(fn(&mut State), _, _); 3] = [
        (
            |state| state.fail(0x2111, 0x20, 0, 1, Fault::LoseRequest),
            "FAIL  scroll-ratchet to free spin",
            "SmartShift is refused in free spin",
        ),
        (
            |state| state.fail(0x2111, 0x10, 10, 1, Fault::LoseReply),
            "FAIL  scroll-ratchet to free spin",
            "SmartShift is refused in free spin",
        ),
        (
            |state| state.fail(0x1B04, 0x20, 84, 1, Fault::LoseReply),
            "FAIL  Listen to the buttons",
            "Stop listening",
        ),
    ];
    for (lose, failed, skipped) in losses {
        let sim = Sim::new(Bolt);
        lose(&mut sim.lock());
        let outcome = check(&sim, false, None)?;
        let screen = &outcome.screen;
        assert!(screen.contains(failed), "{screen}");
        assert!(!screen.contains(skipped), "{screen}");
        assert!(screen.contains("RESULT: 1 failed"), "{screen}");
        assert_eq!(outcome.after, outcome.before, "{screen}");
        assert!(!outcome.journal_left, "{screen}");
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
        let set = r#"cargo run -p mx4-linux -- set '["/dev/hidraw7",2]'"#;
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

    // Also a button assignment, which the listener must not take for a change by another program.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.control(86).mapping = 82;
    sim.lock().forget = |mouse| mouse.control(86).mapping = 0;
    let outcome = check(&sim, false, None)?;
    assert!(outcome.passed, "{}", outcome.screen);
    let note = "NOTE  reprogrammable-keys of button 86 changed from 82 to 86";
    assert!(outcome.screen.contains(note), "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before, "{}", outcome.screen);

    // Without switching off, a changed setting is a fault, but it is put back too.
    let sim = Sim::new(Bolt);
    let twist = Twist {
        line: "Turn the thumb wheel",
        action: |state| state.mouse.dpi = 3000,
        keys: "",
        ctrl_c: true,
    };
    let outcome = check(&sim, false, Some(twist))?;
    let line = "FAIL  dpi changed from 1000 to 3000";
    assert!(outcome.screen.contains(line), "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before);

    // Also in a complete run, where a later step writes the resolution and the mouse is switched off.
    let sim = Sim::new(Bolt);
    let twist = answer("PASS  force-sensing", |state| state.mouse.dpi = 2000, "");
    let outcome = check(&sim, false, [twist])?;
    let screen = &outcome.screen;
    let line = "FAIL  dpi changed from 1000 to 2000";
    assert!(screen.contains(line), "{screen}");
    assert!(screen.contains("RESULT: 1 failed"), "{screen}");
    assert_eq!(outcome.after, outcome.before, "{screen}");
    Ok(())
}

#[test]
fn a_diversion_left_by_another_program_may_be_gone_afterwards() -> Result<()> {
    let sim = Sim::new(Bolt);
    sim.lock().mouse.control(82).reporting = 1;
    let outcome = check(&sim, false, None)?;
    assert!(outcome.passed, "{}", outcome.screen);
    assert_eq!(sim.lock().mouse.control(82).reporting, 0);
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
        keys: "",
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
    let unknown = "NOT CHECKED  smart-shift: the mouse does not answer; it stored [0, 18]";
    assert!(summary.contains(unknown), "{summary}");
    assert!(!summary.contains("NOT EXACTLY AS BEFORE"), "{summary}");
    Ok(())
}

#[test]
fn ctrl_c_while_the_mouse_is_off_asks_to_switch_it_on() -> Result<()> {
    for connection in [Bolt, Bluetooth] {
        let sim = Sim::new(connection);
        sim.lock().mouse.dpi = 2400;
        sim.lock().forget = |mouse| mouse.dpi = mouse.dpi_default;
        let twists = [
            Twist {
                line: "Switch the mouse ON",
                action: |_| {},
                keys: "",
                ctrl_c: true,
            },
            answer("Not everything is back yet", wake, "\n"),
        ];
        let outcome = check(&sim, false, twists)?;
        let screen = &outcome.screen;
        assert!(screen.contains("Putting everything back..."), "{screen}");
        assert!(screen.contains("STOPPED: Interrupted"), "{screen}");
        assert!(screen.contains("RESULT: 1 failed"), "{screen}");
        assert_eq!(outcome.after, outcome.before, "{screen}");
        assert!(!outcome.journal_left, "{screen}");
    }
    Ok(())
}

#[test]
fn a_session_that_dies_while_the_mouse_is_switched_off_is_a_failure() -> Result<()> {
    // The mouse comes back and rejects the first or a later diversion.
    let actions: [fn(&mut State); 2] = [
        |state| {
            state.fail(0x1B04, 0x30, 0, 1, Fault::Reject(5));
            wake(state);
        },
        |state| {
            state.fail(0x1B04, 0x30, 3, 1, Fault::Reject(5));
            wake(state);
        },
    ];
    for action in actions {
        let sim = Sim::new(Bolt);
        let outcome = check(&sim, false, [answer("Switch the mouse OFF", action, "")])?;
        let screen = &outcome.screen;
        let line = "FAIL  Switching off is noticed: the session ended: The mouse rejected";
        assert!(screen.contains(line), "{screen}");
        assert!(!outcome.passed);
        assert_eq!(outcome.after, outcome.before, "{screen}");
        assert!(!outcome.journal_left, "{screen}");
    }
    Ok(())
}

#[test]
fn rejected_pulses_while_listening_are_reported() -> Result<()> {
    let sim = Sim::new(Bolt);
    let twist = answer(
        "PASS  Listen to the buttons",
        |state| state.fail(0x19B0, 0x40, 0, 99, Fault::Reject(5)),
        "",
    );
    let outcome = check(&sim, false, [twist])?;
    let screen = &outcome.screen;
    let line = "FAIL  Pulses while listening: Haptic feedback is unavailable.";
    assert!(screen.contains(line), "{screen}");
    assert!(screen.contains("PASS  Every button reports"), "{screen}");
    assert!(screen.contains("RESULT: 1 failed"), "{screen}");

    // The user has turned haptics off.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.haptic[..2].copy_from_slice(&[0, 30]);
    let outcome = check(&sim, false, None)?;
    let screen = &outcome.screen;
    let line = "NOTE  Pulses while listening: Haptic feedback is unavailable.";
    assert!(screen.contains(line), "{screen}");
    assert!(outcome.passed, "{screen}");
    Ok(())
}

/// The program that a process runs, as `/proc` shows it.
fn process(proc: &Path, command: &[&str]) -> io::Result<()> {
    fs::create_dir_all(proc.join("1"))?;
    fs::write(proc.join("1/cmdline"), command.join("\0") + "\0")
}

#[test]
fn only_a_program_that_uses_the_mouse_counts_as_one() -> Result<()> {
    let proc = tempfile::tempdir()?;
    let module = "mx4_linux.event_worker";
    for (command, expected) in [
        (&["code", "/home/me/mx4-linux"][..], None),
        (&["vim", "/x/src/mx4_linux"], None),
        (&["nvim", "/src/solaar"], None),
        (&["python3", "/x/tool.py", "/src/solaar"], None),
        (
            &["/x/.venv/bin/python", "/x/.venv/bin/mx4-linux", "gui"],
            Some("MX4 Linux"),
        ),
        (&["python3", "-m", "mx4_linux", "gui"], Some("MX4 Linux")),
        (&["/usr/bin/python3.14", "-m", module], Some("MX4 Linux")),
        (&["/usr/bin/mx4-linux", "device"], Some("MX4 Linux")),
        (
            &["/usr/bin/python3", "-sP", "/usr/bin/solaar"],
            Some("Solaar"),
        ),
    ] {
        process(proc.path(), command)?;
        let found: Vec<_> = hardware_check::running(proc.path()).into_iter().collect();
        assert_eq!(found, Vec::from_iter(expected), "{command:?}");
    }
    Ok(())
}

#[test]
fn nothing_is_changed_while_the_installed_service_runs() -> Result<()> {
    let journals = tempfile::tempdir()?;
    let proc = journals.path().join("proc");
    process(&proc, &["python", "-m", "mx4_linux.event_worker"])?;
    let sim = Sim::new(Bolt);
    let outcome = check_in(journals.path(), &sim, false, None)?;
    let screen = &outcome.screen;
    assert!(!outcome.passed);
    assert!(sim.writes().is_empty(), "{screen}");
    let still =
        "MX4 Linux is still running and uses the mouse too. Closing the window is not enough.";
    assert_eq!(screen.matches(still).count(), 1, "{screen}");
    let stopped = "STOPPED: MX4 Linux is still running; stop it and start this check again";
    assert!(screen.contains(stopped), "{screen}");
    assert!(!screen.contains("Start the installed version again"));

    // Reading does not disturb it much, and Solaar may be needed for something else.
    let outcome = check_in(journals.path(), &sim, true, None)?;
    assert!(outcome.passed, "{}", outcome.screen);
    process(&proc, &["python", "/usr/bin/solaar"])?;
    let outcome = check_in(journals.path(), &sim, false, None)?;
    let note = "NOTE  Solaar was running during the test";
    assert!(outcome.passed, "{}", outcome.screen);
    assert!(outcome.screen.contains(note), "{}", outcome.screen);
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
        keys: "",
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

#[test]
fn a_mouse_that_was_switched_off_unnoticed_is_switched_on_again() -> Result<()> {
    let off = "Switch the mouse OFF";
    // Enter came too early, so the listener has not looked at the mouse yet.
    let sim = Sim::new(Bolt);
    sim.lock().mouse.dpi = 2400;
    sim.lock().forget = |mouse| mouse.dpi = mouse.dpi_default;
    let twists = [
        answer(off, |state| state.sleep(Sleep::Refused(8)), "\n"),
        answer("Make sure the mouse is switched ON", wake, "\n"),
    ];
    let outcome = check(&sim, false, twists)?;
    let screen = &outcome.screen;
    let line = "FAIL  Switching off is noticed: nothing was noticed (you skipped it)";
    assert!(screen.contains(line), "{screen}");
    assert!(screen.contains("NOTE  dpi changed from 2400 to 1000"));
    assert!(screen.contains("RESULT: 1 failed"), "{screen}");
    assert_eq!(outcome.after, outcome.before, "{screen}");

    // Over Bluetooth that ends the session, and the mouse is slow to come back.
    let sim = Sim::new(Bluetooth);
    let twists = [
        answer(off, |_| {}, "\n"),
        answer(line, |state| state.unplugged = true, ""),
        answer("Move the mouse to wake it", wake, "\n"),
    ];
    let outcome = check(&sim, false, twists)?;
    let screen = &outcome.screen;
    assert!(screen.contains("PASS  Listen to the buttons again"));
    assert!(screen.contains("RESULT: 1 failed"), "{screen}");
    assert_eq!(outcome.after, outcome.before, "{screen}");
    Ok(())
}

#[test]
fn a_mouse_that_does_not_answer_yet_is_waited_for() -> Result<()> {
    for (connection, line) in [
        (Bolt, "Next: every setting is changed"),
        (Bolt, "Next: the buttons report"),
        (Bluetooth, "Next: the buttons report"),
        (Bolt, "Put your hand on the mouse"),
        (Bluetooth, "Put your hand on the mouse"),
        (Bolt, "Did you feel it?"),
        (Bluetooth, "Did you feel it?"),
    ] {
        let sim = Sim::new(connection);
        let keys = if line.ends_with('?') { "y\n" } else { "\n" };
        let twists = [
            answer(line, |state| state.sleep(Sleep::Refused(9)), keys),
            answer("Move the mouse to wake it", wake, "\n"),
        ];
        let outcome = check(&sim, false, twists)?;
        assert!(outcome.passed, "{line}: {}", outcome.screen);
        assert_eq!(outcome.after, outcome.before, "{line}");
    }

    let sim = Sim::new(Bluetooth);
    let twists = [
        answer("Switch the mouse ON, wait", |_| {}, "\n"),
        answer("Move the mouse to wake it", wake, "\n"),
    ];
    let outcome = check(&sim, false, twists)?;
    assert!(outcome.passed, "{}", outcome.screen);
    assert_eq!(outcome.after, outcome.before);
    Ok(())
}

#[test]
fn a_mouse_that_is_back_before_the_check_needs_no_second_reconnect() -> Result<()> {
    let sim = Sim::new(Bolt);
    let outcome = check(&sim, false, [answer("Switch the mouse OFF", wake, "")])?;
    let screen = &outcome.screen;
    assert!(outcome.passed, "{screen}");
    let line = "PASS  Switching off is noticed: it was back before the check";
    assert!(screen.contains(line), "{screen}");
    assert!(!screen.contains("Switch the mouse ON"), "{screen}");
    Ok(())
}

#[test]
fn only_a_clear_no_is_a_no() -> Result<()> {
    for (keys, passed) in [("\n", true), ("t\n", true), ("n\n", false)] {
        for question in ["Did you feel it?", "Do they do their normal work again?"] {
            let sim = Sim::new(Bolt);
            let outcome = check(&sim, false, [answer(question, |_| {}, keys)])?;
            let screen = &outcome.screen;
            assert_eq!(outcome.passed, passed, "{question} {keys:?}: {screen}");
            assert_eq!(screen.contains(": you answered no"), !passed, "{screen}");
        }
    }
    Ok(())
}

#[test]
fn a_skipped_step_is_called_skipped() -> Result<()> {
    let sim = Sim::new(Bolt);
    let twist = answer("Press and release each", |_| {}, "\n");
    let screen = check(&sim, false, [twist])?.screen;
    let (_, summary) = screen.split_once("===== Summary").expect("summary");
    assert!(summary.contains("FAIL  Every button reports: not seen: middle button"));
    assert!(summary.contains("(you skipped it)"), "{summary}");
    assert!(summary.contains("RESULT: 1 failed"), "{summary}");
    Ok(())
}

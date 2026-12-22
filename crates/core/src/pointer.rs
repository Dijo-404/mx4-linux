//! Finite pointer input at the current cursor, through the wlr virtual-pointer protocol.
//!
//! It never warps the cursor or guesses a target. The compositor's answer to a sync confirms that
//! it processed the input, not that an application received it.

use std::env;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use crate::config::{PointerButton, PointerStep};
use crate::execute::Guard;

const UNAVAILABLE: &str =
    "A compatible Wayland virtual-pointer compositor is unavailable or denied.";
const UNCONFIRMED: &str =
    "Current-cursor input was not confirmed; input may be partial or release unconfirmed.";
const LIMIT: Duration = Duration::from_millis(1800);
/// Extra time to release a button after a failure or cancellation.
const CLEANUP: Duration = Duration::from_millis(600);
/// How far one wheel step scrolls.
const WHEEL_STEP: i32 = 15;

/// Click, move or scroll, and wait until the compositor has processed it.
pub fn perform(step: PointerStep, guard: &Guard) -> Result<()> {
    guard.check()?;
    let stream = display_socket().and_then(|path| UnixStream::connect(path).ok());
    perform_on(stream.context(UNAVAILABLE)?, step, guard)
}

fn display_socket() -> Option<PathBuf> {
    // An absolute WAYLAND_DISPLAY replaces the directory.
    let name = env::var_os("WAYLAND_DISPLAY").filter(|name| !name.is_empty())?;
    Some(PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name))
}

fn perform_on(stream: UnixStream, step: PointerStep, guard: &Guard) -> Result<()> {
    let connection = Connection::from_socket(stream).map_err(|_| anyhow!(UNAVAILABLE))?;
    let queue = connection.new_event_queue();
    let mut display = Display {
        connection,
        queue,
        state: State::default(),
        syncs: 0,
    };
    let end = Instant::now() + LIMIT;
    let handle = display.queue.handle();
    display.connection.display().get_registry(&handle, ());
    display.sync(end, Some(guard))?;
    let Some((manager, _)) = display.state.manager.clone() else {
        bail!(UNAVAILABLE);
    };
    let pointer = manager.create_virtual_pointer(None, &handle, ());

    let mut held = None;
    let result = display
        .sync(end, Some(guard))
        .and_then(|()| display.send(&pointer, step, &mut held, end, guard));
    // From here on nothing may be left pressed, so cancellation is not asked.
    let end = Instant::now() + CLEANUP;
    if let Some(button) = held {
        pointer.button(milliseconds(), button, ButtonState::Released);
        pointer.frame();
    }
    let synced = display.sync(end, None);
    pointer.destroy();
    manager.destroy();
    let _ = display.connection.flush();
    result.and(synced)?;
    guard.check()
}

struct Display {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    syncs: u32,
}

impl Display {
    fn send(
        &mut self,
        pointer: &ZwlrVirtualPointerV1,
        step: PointerStep,
        held: &mut Option<u32>,
        end: Instant,
        guard: &Guard,
    ) -> Result<()> {
        match step {
            PointerStep::Click { button, count } => {
                let button = match button {
                    PointerButton::Left => 0x110,
                    PointerButton::Right => 0x111,
                    PointerButton::Middle => 0x112,
                };
                for click in 0..count {
                    if click > 0 {
                        pause(60, guard)?;
                    }
                    guard.check()?;
                    *held = Some(button);
                    pointer.button(milliseconds(), button, ButtonState::Pressed);
                    pointer.frame();
                    self.sync(end, Some(guard))?;
                    pause(25, guard)?;
                    pointer.button(milliseconds(), button, ButtonState::Released);
                    pointer.frame();
                    self.sync(end, Some(guard))?;
                    *held = None;
                }
                return Ok(());
            }
            PointerStep::Move { dx, dy } => {
                pointer.motion(milliseconds(), dx.into(), dy.into());
            }
            PointerStep::Scroll {
                horizontal,
                vertical,
            } => {
                pointer.axis_source(AxisSource::Wheel);
                for (axis, steps) in [
                    (Axis::HorizontalScroll, horizontal),
                    (Axis::VerticalScroll, vertical),
                ] {
                    if steps != 0 {
                        let distance = f64::from(steps * WHEEL_STEP);
                        pointer.axis_discrete(milliseconds(), axis, distance, steps);
                    }
                }
            }
        }
        pointer.frame();
        self.sync(end, Some(guard))
    }

    /// Wait until the compositor has processed everything that was sent.
    fn sync(&mut self, end: Instant, guard: Option<&Guard>) -> Result<()> {
        // Numbered, because the answer to an abandoned sync may still arrive.
        self.syncs += 1;
        let handle = self.queue.handle();
        self.connection.display().sync(&handle, self.syncs);
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|_| anyhow!(UNCONFIRMED))?;
            if self.state.synced == self.syncs {
                ensure!(!self.state.lost, UNCONFIRMED);
                return Ok(());
            }
            if let Some(guard) = guard {
                guard.check()?;
            }
            ensure!(Instant::now() < end, UNCONFIRMED);
            if let Err(error) = self.connection.flush() {
                ensure!(would_block(&error), UNCONFIRMED);
            }
            // `None` if events are already waiting to be dispatched.
            if let Some(events) = self.queue.prepare_read() {
                match events.read() {
                    Ok(_) => {}
                    Err(error) if would_block(&error) => thread::sleep(Duration::from_millis(1)),
                    Err(_) => bail!(UNCONFIRMED),
                }
            }
        }
    }
}

fn would_block(error: &WaylandError) -> bool {
    matches!(error, WaylandError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
}

/// Like `Guard::delay`, but asks for cancellation often: a button may be down.
fn pause(milliseconds: u64, guard: &Guard) -> Result<()> {
    let finish = Instant::now() + Duration::from_millis(milliseconds);
    while Instant::now() < finish {
        guard.check()?;
        thread::sleep(Duration::from_millis(5));
    }
    guard.check()
}

/// The clock of real input devices, so that applications can compare the times of clicks.
fn milliseconds() -> u32 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid timespec for the call to fill.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    (time.tv_sec * 1000 + time.tv_nsec / 1_000_000) as u32
}

#[derive(Default)]
struct State {
    /// With its registry name.
    manager: Option<(ZwlrVirtualPointerManagerV1, u32)>,
    /// The manager is gone, so input can no longer be trusted to arrive.
    lost: bool,
    /// The last answered sync.
    synced: u32,
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == ZwlrVirtualPointerManagerV1::interface().name => {
                if state.manager.is_none() {
                    let manager = registry.bind(name, version.min(2), handle, ());
                    state.manager = Some((manager, name));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                let manager = state.manager.as_ref();
                state.lost |= manager.is_some_and(|(_, manager)| *manager == name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        number: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = *number;
    }
}

delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// What the fake compositor does with requests after its virtual pointer exists.
    #[derive(Clone, Copy, PartialEq)]
    enum Compositor {
        Answers,
        /// Stops answering once a button is pressed, but still reads.
        Hangs,
        /// Disconnects once a button is pressed.
        Quits,
        /// Has no virtual pointers.
        Refuses,
    }

    type Log = Arc<Mutex<Vec<String>>>;

    fn event(object: u32, opcode: u32, arguments: &[u8]) -> Vec<u8> {
        let size = 8 + arguments.len() as u32;
        [
            &object.to_ne_bytes(),
            &(size << 16 | opcode).to_ne_bytes(),
            arguments,
        ]
        .concat()
    }

    /// Speak just enough of the wire protocol: a request is an object ID, `size << 16 | opcode`
    /// and arguments of 32 bits, with strings padded.
    fn compositor(kind: Compositor) -> (UnixStream, Log) {
        let (client, mut stream) = UnixStream::pair().unwrap();
        let log = Log::default();
        let requests = log.clone();
        thread::spawn(move || {
            let (mut registry, mut manager, mut pointer) = (0, 0, 0);
            let mut pressed = false;
            let mut header = [0; 8];
            while stream.read_exact(&mut header).is_ok() {
                let object = u32::from_ne_bytes(header[..4].try_into().unwrap());
                let size = u32::from_ne_bytes(header[4..].try_into().unwrap());
                let mut body = vec![0; (size >> 16) as usize - 8];
                stream.read_exact(&mut body).unwrap();
                let words: Vec<i32> = body
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| i32::from_ne_bytes(*word))
                    .collect();
                let mut reply = Vec::new();
                match (object, size & 0xffff) {
                    (1, 0) if !(pressed && kind == Compositor::Hangs) => {
                        reply = event(words[0] as u32, 0, &0u32.to_ne_bytes());
                        reply.extend(event(1, 1, &words[0].to_ne_bytes()));
                    }
                    (1, 0) => {}
                    (1, 1) => {
                        registry = words[0] as u32;
                        let name = b"zwlr_virtual_pointer_manager_v1\0";
                        if kind != Compositor::Refuses {
                            let length = name.len() as u32;
                            let parts = [&5u32.to_ne_bytes()[..], &length.to_ne_bytes(), name];
                            let global = [&parts.concat()[..], &2u32.to_ne_bytes()].concat();
                            reply = event(registry, 0, &global);
                        }
                    }
                    (id, 0) if id == registry => manager = *words.last().unwrap() as u32,
                    (id, 0) if id == manager => pointer = words[1] as u32,
                    (id, 1) if id == manager => log.lock().unwrap().push("end".to_owned()),
                    (id, opcode) if id == pointer => {
                        let fixed = |value: i32| value / 256;
                        log.lock().unwrap().push(match opcode {
                            0 => format!("motion {} {}", fixed(words[1]), fixed(words[2])),
                            2 => format!("button {:#x} {}", words[1], words[2]),
                            4 => "frame".to_owned(),
                            5 => format!("source {}", words[0]),
                            7 => format!("axis {} {} {}", words[1], fixed(words[2]), words[3]),
                            8 => "destroy".to_owned(),
                            other => format!("unexpected {other}"),
                        });
                        pressed |= opcode == 2;
                        if pressed && kind == Compositor::Quits {
                            return;
                        }
                    }
                    other => panic!("unexpected request {other:?}"),
                }
                let _ = stream.write_all(&reply);
            }
        });
        (client, requests)
    }

    fn perform(
        kind: Compositor,
        step: PointerStep,
        cancelled: &dyn Fn(&Log) -> bool,
    ) -> (Result<()>, Vec<String>) {
        let (stream, log) = compositor(kind);
        let cancelled = || cancelled(&log);
        let guard = Guard::new(&cancelled, Duration::from_secs(60));
        let result = perform_on(stream, step, &guard);
        // The last requests are not answered.
        let limit = Instant::now() + Duration::from_secs(5);
        while kind != Compositor::Quits
            && kind != Compositor::Refuses
            && !log.lock().unwrap().iter().any(|entry| entry == "end")
        {
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(1));
        }
        let mut log = log.lock().unwrap().clone();
        log.retain(|entry| entry != "end");
        (result, log)
    }

    const DOUBLE_CLICK: PointerStep = PointerStep::Click {
        button: PointerButton::Left,
        count: 2,
    };

    #[test]
    fn steps_become_finite_pointer_events() {
        let click = ["button 0x110 1", "frame", "button 0x110 0", "frame"];
        let cases = [
            (DOUBLE_CLICK, [click, click].concat()),
            (
                PointerStep::Click {
                    button: PointerButton::Middle,
                    count: 1,
                },
                vec!["button 0x112 1", "frame", "button 0x112 0", "frame"],
            ),
            (
                PointerStep::Move { dx: -300, dy: 10 },
                vec!["motion -300 10", "frame"],
            ),
            (
                PointerStep::Scroll {
                    horizontal: -2,
                    vertical: 3,
                },
                vec!["source 0", "axis 1 -30 -2", "axis 0 45 3", "frame"],
            ),
            (
                PointerStep::Scroll {
                    horizontal: 0,
                    vertical: -1,
                },
                vec!["source 0", "axis 0 -15 -1", "frame"],
            ),
        ];
        for (step, mut expected) in cases {
            let (result, log) = perform(Compositor::Answers, step, &|_| false);
            result.unwrap();
            expected.push("destroy");
            assert_eq!(log, expected);
        }
    }

    #[test]
    fn a_pressed_button_is_released_after_cancellation() {
        let pressed = |log: &Log| !log.lock().unwrap().is_empty();
        let (result, log) = perform(Compositor::Answers, DOUBLE_CLICK, &pressed);
        assert_eq!(result.unwrap_err().to_string(), "cancelled.");
        assert_eq!(
            log,
            [
                "button 0x110 1",
                "frame",
                "button 0x110 0",
                "frame",
                "destroy"
            ]
        );
    }

    #[test]
    fn a_hung_compositor_still_gets_the_release() {
        let (result, log) = perform(Compositor::Hangs, DOUBLE_CLICK, &|_| false);
        assert_eq!(result.unwrap_err().to_string(), UNCONFIRMED);
        assert_eq!(
            log,
            [
                "button 0x110 1",
                "frame",
                "button 0x110 0",
                "frame",
                "destroy"
            ]
        );
    }

    #[test]
    fn a_lost_or_unsuitable_compositor_is_an_error() {
        let (result, _) = perform(Compositor::Quits, DOUBLE_CLICK, &|_| false);
        assert_eq!(result.unwrap_err().to_string(), UNCONFIRMED);
        let (result, log) = perform(Compositor::Refuses, DOUBLE_CLICK, &|_| false);
        assert_eq!(result.unwrap_err().to_string(), UNAVAILABLE);
        assert!(log.is_empty());
    }
}

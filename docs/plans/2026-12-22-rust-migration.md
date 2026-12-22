# Rust migration (0.3.0)

Goal: the whole product in Rust with GTK 4 and libadwaita. No Python, no Solaar, no Node wrapper at runtime. Behaviour, texts, look, file formats and command line stay those of 0.2.1 unless this plan says otherwise. The Python source on `main` is the specification; its tests are the list of cases to port.

## Crates

| Crate | Holds | Must not contain |
| :--- | :--- | :--- |
| `crates/core` (`mx4-core`) | configuration, Smart Action execution, profiles, reporting ownership, geometry, motion, glTF, Niri IPC | GTK, HID |
| `crates/device` (`mx4-device`) | hidraw transport, HID++ 1.0/2.0, Bolt receiver, settings, listener, the device process | GTK |
| `crates/app` (`mx4-linux`) | the only binary: GTK window, ring, editor, command line, `mx4-linux device` | HID access outside the device process |

## Processes

One systemd user service (`mx4-linux.service`) with two processes:

1. `mx4-linux gui --background`: window, ring, actions. It reads Niri's event stream from `$NIRI_SOCKET` itself, without a helper process.
2. `mx4-linux device`: started by the first, owns every hidraw handle for as long as it runs. It serves settings, battery, Easy-Switch and the button listener from one loop, so a hung mouse cannot freeze the window and a crashed window still gets the buttons restored (stdin EOF, SIGTERM, SIGINT and SIGHUP all restore reporting, then exit).

## Device protocol

JSON lines on stdin and stdout, logs on stderr. A request carries an integer `id`; its single reply repeats the `id`. Field names, setting descriptors, values, error texts and events are those of `device_worker.py` and `event_worker.py`:

- `{"id":1,"op":"scan"}`, `write`, `battery`, `recover`, `switch_host`: request and reply bodies as in `device_worker.handle_request`.
- `{"id":2,"op":"listen", ...}` with the configuration line of `event_worker`; then `configure`, `haptic` and `stop` while listening. `stop` ends listening and restores the buttons; the process stays.
- Events have no `id`: `ready`, `configured`, `button`, `motion`, `thumb`, `warning`, `error`, `stopped`, exactly as today, plus `"session": <id of the listen request>`.

Requests run one at a time in order, except that a scan lets `configure`, `haptic` and `stop` through while listening, up to the first other request that waits. A pulse is skipped when the next waiting request is also a pulse. Notifications that arrive while a request waits for its reply are queued and decoded in order. While listening, `write` of anything except button mappings is allowed; button mappings and `switch_host` require `stop` first, as today.

## Rules for the port

- HID++ software ID `0x09` in the device process (0.2 used `0x0C` and `0x0D`), `0x0E` in one-shot commands, which can run next to it, and `0x08` in the hardware check. One-shot commands wait for each other with `one-shot.lock` in the reporting directory, device processes with `device.lock` (held for their whole life, taken before signals are blocked); none should run next to the hardware check, because `set` could change a value under test. Ignore replies that carry another ID. Never write to a device whose identity was not just verified. Every write is read back.
- The reporting journal, `configuration_lock`, `desktop.json`, `profiles.json`, `remembered.json` and `integration.json` keep their paths, formats, limits and permissions, so 0.2.1 and 0.3.0 can replace each other.
- Restoring the buttons differs from 0.2.1 in five points: it does not need a writable journal; a journal that is deleted or damaged during the session is replaced from memory; a button that is given back during the session leaves the journal, so stopping does not touch it if another program uses it by then; a button that another program has remapped is left alone while the other buttons and the thumb wheel are given back (still reported as an ownership conflict); and a diverted button whose mapping the mouse has forgotten is given back instead of being reported as a conflict.
- Listening differs from 0.2.1 in three points: a button mapping that the mouse forgot when it was switched off is no ownership conflict; a configuration waits for a mouse that has just fallen asleep instead of ending the session; and a diversion that another program had left behind is not restored once the mouse has forgotten it.
- Errors are `anyhow` with the same user-visible text as in Python. No `unwrap`/`expect` on input, I/O or device data. `unsafe` only for libc/GL calls, each with a reason.
- Pure logic is compared with the Python implementation through checked-in JSON fixtures in `crates/*/tests/golden/`. Generators are throwaway scripts and stay out of the repository.
- The protocol crate is written from the HID++ behaviour; where code is adapted from Solaar (GPL-2.0-or-later) the file says so.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` stay clean.

## Order

1. Device crate and command line, tested on a real mouse. Core crate. Ring and 3D view widgets.
2. Window, pages, editor, integration controller.
3. Installer, CI, release; delete Python, npm and their tests.

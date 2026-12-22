# MX4 Linux

GTK 4 control panel for the Logitech MX Master 4 on Niri/Wayland, in Rust. `crates/core` has no GTK and no HID, `crates/device` speaks HID++, `crates/app` is the program, `crates/xtask` holds the developer commands. Read `docs/architecture.md` and `CONTRIBUTING.md` first.

## Standing rule

Comments minimal to zero, no dead code, nothing unneeded running in the background.

- Allowed comments: `// SAFETY:` on unsafe code, a licence note where code is adapted, and rarely one line for a reason the code cannot show, such as odd mouse firmware or compositor behaviour.
- No doc comments, module headers, section banners, restated code or history. Prefer a better name. Command line help comes from clap attributes.
- Delete code, assets and dependencies that nothing uses. The compiler does not report unused `pub` items in library crates: search the workspace.
- Timers, threads, polls and frame callbacks stop when idle or hidden.

`cargo xtask check-clean` enforces the part about comments in CI.

## Build and test

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask check-clean
cargo xtask test-gui [FILTER]
shellcheck --severity=warning install.sh
```

Run one build or test at a time; parallel builds use much memory.

## Safety: a real mouse may be connected

- Never open `/dev/hidraw*` or `/dev/uinput`, and never run `examples/hardware_check`, unless the user asks for it.
- Run `gui` only with `--demo`. Do not run `device`, `devices`, `set`, `doctor`, `ring` or `profile` on the real system; tests use a simulated mouse.
- Open windows only through `cargo xtask test-gui` or `examples/screenshot.rs`.
- Never use the real `~/.config/mx4-linux`, `~/.local/state/mx4-linux`, `$NIRI_SOCKET` or session bus in tests.
- Never execute real shortcuts, typing or user commands. Do not stop or restart `mx4-linux.service`; the user may be working with it.

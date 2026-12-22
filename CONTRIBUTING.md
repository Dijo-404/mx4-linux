# Contributing

MX4 Linux is in early development. Issues and pull requests are welcome at [Dijo-404/mx4-linux](https://github.com/Dijo-404/mx4-linux). Read the [architecture guide](docs/architecture.md) and [current validation limits](docs/validation.md) before changing hardware or desktop integration.

## Set up and check a change

Install Rust and the [build dependencies](docs/install.md#building-from-source), then run what CI runs:

```bash
git clone https://github.com/Dijo-404/mx4-linux.git
cd mx4-linux
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
./scripts/check-clean.sh
./scripts/test-check-clean.sh
./scripts/test-gui.sh
shellcheck --severity=warning install.sh scripts/*.sh
```

- `cargo test` uses a simulated mouse and opens no window. Passing it is not a physical-device verification.
- `scripts/test-gui.sh [FILTER]` runs the tests that open windows on a private Broadway display, without access to your files, Niri or Wayland. It needs `gtk4-broadwayd`, which is part of GTK (`libgtk-4-bin` on Ubuntu). Broadway draws no OpenGL, so it does not cover the 3D view.
- `crates/app/tests/installation.rs` tests the installer and `mx4-linux setup` in a throwaway home with fakes for `systemctl` and `sudo`. Run `cargo test -p mx4-linux --test installation` after changing `install.sh`, `setup_cli.rs` or `data/`.
- `cargo run -- gui --demo` shows the settings interface without device access. `actions run ID --dry-run` and `ring --preview` show desktop behavior without executing a routine.
- `gtk4-broadwayd :7 & GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo run -p mx4-linux --example screenshot -- OUT [light] [narrow]` draws all pages into PNG files, without the mouse or your files. Stop `gtk4-broadwayd` afterwards.

A running MX4 Linux owns its application ID: `cargo run` then only shows the window of the running one. Quit it or stop the service first; the preview has its own ID and is not affected.

For UI changes, also check the actual window at narrow and normal widths, keyboard navigation, visible focus, both color schemes and disabled desktop animations. After changing udev files, run `udevadm verify data/*.rules`.

The tracked records in `evidence/` support the research and validation guides. Current documentation images live in `docs/assets/`; the README shares the application icon from `crates/app/icons/`.

## Pull requests

- Keep commits focused and ordered so protocol, UI and documentation changes can be reviewed independently.
- Explain the triggering problem and resulting behavior, with relevant checks and remaining uncertainty.
- Preserve opt-in diversion, exact reporting restoration and cancelled cleanup releases. Include regression coverage for meaningful lifecycle or validation changes.
- Keep command steps as explicit argument arrays, validate complete documents before writes and preserve cancellation/held-key cleanup.
- Update documentation when commands, configuration, access rules or supported behavior change.
- Add a concise user-visible entry under `Unreleased` in [CHANGELOG.md](CHANGELOG.md).

Do not bundle vendor installers, downloaded proprietary binaries, build caches or personal configuration. Avoid user paths, device serials and unrelated desktop content in new screenshots and reports.

## Code conventions and boundaries

- Rust 2024, formatted with `cargo fmt`, without clippy warnings. Each crate takes the lints of the workspace with `[lints] workspace = true`; they reject `unsafe` blocks without a `SAFETY` comment and unused dependencies. Match the touched module's style; keep unrelated formatting out of the diff.
- Comments minimal to zero, no dead code, nothing unneeded running in the background. Allowed are `// SAFETY:` on unsafe code, a licence note where code is adapted, and rarely one line for a reason the code cannot show, mostly odd mouse firmware or compositor behaviour. Prefer a better name over a comment.
- `scripts/check-clean.sh` fails on doc comments, on two or more comment lines without code between them, on commented-out code, and when more than 1 percent of the lines of a crate are comments. `SAFETY` and licence notes may be longer; a licence note names the licence in its first line, as in `// Follows Solaar (GPL-2.0-or-later)`. It reads only Rust and shell files; check CSS, data and workflow files by hand.
- Keep the crate boundaries: no GTK in `crates/core` and `crates/device`, and no hidraw access outside the device process and the hardware commands.
- No `unwrap`, `expect` or indexing on input, I/O or device data. `unsafe` only for libc and GL calls, each with its reason. A panic in a GTK handler ends the window.
- Keep GTK construction and widget updates on the main thread. Run device I/O and potentially blocking desktop work on the workers in `background.rs`. Do not rescan hardware when a confirmed write response is sufficient.
- Hold no `RefCell` borrow across a call to GTK, a callback or another object, and give signal handlers weak references. [The application design](docs/plans/2026-12-22-rust-app-design.md) explains ownership, cancellation and further pitfalls.
- Animate on GTK's frame clock using elapsed time. Stop callbacks when motion settles or a widget hides; honor `gtk-enable-animations`. Native labels, keyboard operation and accessible names must remain available.
- Validate external JSON and process responses before use. Preserve atomic configuration writes, cancellation, deadlines and actionable error messages. Avoid logging serials or private desktop contents.
- Add a focused regression test for changed validation, lifecycle or process behavior. Avoid tests that only repeat constants or widget construction without checking behavior.
- Add a dependency only when it replaces real work, and a layer only when a concrete second caller needs it.

## CI and release preparation

CI runs on Ubuntu 24.04, the oldest supported system, with the Rust version of `rust-toolchain.toml`. It does not establish Niri/Wayland or physical hardware compatibility. GitHub Actions are pinned by commit; Dependabot proposes updates of actions and crates for review.

Before a release:

1. Set `version` in `Cargo.toml` and run `cargo check`, which updates `Cargo.lock`.
2. Move the reviewed changelog entries into a dated version.
3. Run the **Build release archive** workflow on the release branch. It runs CI, builds the archive and keeps it as the artifact `mx4-linux-release`. Download the artifact, run `sha256sum --check SHA256SUMS` and try the archive.
4. Write the release notes into a file, then merge the branch into `main` without further changes.
5. Publish the release at once, from the folder with the two downloaded files:

   ```bash
   gh release create vVERSION --repo Dijo-404/mx4-linux --target main --title "MX4 Linux VERSION" --notes-file NOTES.md \
     mx4-linux-VERSION-x86_64-linux.tar.gz SHA256SUMS
   ```

   This creates the tag, and publishes the release only after both files are uploaded.

Do not push the tag before the merge: the installer of 0.2 on `main` picks the newest tag and cannot install 0.3. The new installer downloads the latest release, so between the merge of 0.3.0 and its release new installations stop with a message and change nothing.

To build the same layout locally, run `scripts/package.sh DIRECTORY`; with `--bundle` it includes gtk4-layer-shell and the licences, and `scripts/check-package.sh DIRECTORY` checks the result. An archive for other systems must be built on Ubuntu 24.04: a build on a newer system can require a newer glibc.

## Bug reports and hardware validation

Include the application version, distribution, GTK/Libadwaita versions, compositor/session, Bolt or Bluetooth connection, steps to reproduce and the actual error. Relevant `doctor --json` and `devices --json` output helps; redact identifying details first.

To check a real mouse, stop MX4 Linux and run `cargo run -p mx4-device --example hardware_check`. It guides you through reading, writing and restoring each setting and the buttons, and writes a log. `-- --read-only` changes nothing.

Describe hardware checks precisely: distinguish read-only discovery, listener setup/cleanup, native input tests and physical button/settings interaction. Run write tests only on your own device, and describe which values changed and what was observed. No complete original-settings backup or rollback transaction is available.

Report sensitive security issues using [SECURITY.md](SECURITY.md), not a public issue. Flow is currently deferred; proposals for it should describe platform scope separately from the existing Niri integration.

# Validation · 2026-10-18

Environment: Arch Linux, Python 3.14.8, GTK 4.24, Libadwaita 1.10, Niri / Wayland. Solaar 1.1.20 is installed in the project's virtual environment.

- `./scripts/setup.sh`: passed, including editable package installation.
- `.venv/bin/python -m pytest -q`: **45 passed**, including 30 successful unittest subtests. Tests use simulated hardware, with actual Solaar force-sensing adapters where applicable.
- Python compilation and shell syntax checks: passed.
- `udevadm verify data/70-mx4-linux.rules`: passed.
- Desktop launcher installation from a different working directory: passed.
- Native GTK preview: launched and visually inspected. Programmatic GTK checks confirmed that range Apply changes the simulated mouse, a failed toggle write restores the confirmed value and displays the error, and profile Save excludes haptic playback.
- Native application: launched and visually inspected the permission guidance. The real application remains available in the desktop launcher.
- `mx4-linux doctor --json`: detected Logitech `046d:c548` receiver interfaces with no read/write access.
- `mx4-linux devices --json`: returned no accessible mouse and an explicit permission diagnostic for `/dev/hidraw4`.
- `sudo -n true`: password required. No udev rule was installed or device permissions changed.

No physical mouse settings were written. Physical DPI changes, haptic strength/playback, panel force, wheel behavior, button mappings, Bolt wake/reconnect, and Bluetooth require hardware verification after permission setup. The current receiver alone does not establish the paired mouse's model.

REA static investigation and its separate limitations are recorded in [installer-analysis.md](installer-analysis.md). The vendor installer was never executed.

## Permission setup follow-up

The user installed the rule, but the first application view still showed permission denial. Inspection found the existing receiver had only the `seat` tag: the original installer reloaded the rules without triggering an event for devices already connected. After the receiver reconnected, `/dev/hidraw4` had `CURRENT_TAGS=:uaccess:seat:` and an ACL granting `user:dj:rw-`.

Read-only discovery then confirmed **MX Master 4**, online through Bolt slot 2, with no diagnostics. It returned eleven settings: DPI, SmartShift, wheel ratchet mode and torque, vertical direction and resolution, thumb-wheel direction, six button assignments, haptic strength, sixteen waveforms, and panel force. Observed DPI was 1000 and haptic strength 60. No write command was used for these checks.

The installer now triggers `change` events with `--settle` only for matching connected interfaces. Dry-run selected exactly `/sys/class/hidraw/hidraw2` through `hidraw5`. This avoids needing another reconnect. Reload alone does not apply rules to existing devices; see [udevadm documentation](https://www.freedesktop.org/software/systemd/man/latest/udevadm.html).

The application now monitors device attachment/removal and permission changes, coalesces events, ignores ordinary HID I/O events to avoid refresh loops, and provides a visible Check again button. GTK smoke checks verified event coalescing and permission-screen retry with simulated hardware. The connected physical mouse's controls were visually inspected in the real application.

Automated suite after the fix: **54 passed**, plus 30 successful subtests. New checks cover exact USB/Bluetooth rule matching and a dry-run that cannot execute privileged commands. The updated privileged trigger path was previewed, not run by the agent; existing receiver permissions were already correct after reconnect.

## Desktop features, version 0.2

Scope: Actions Ring and Smart Actions. Flow was explicitly deferred by the user for a later Linux, Windows and macOS implementation.

- Automated suite: **258 passed**, plus 30 successful subtests. New coverage includes action/config validation, native Wayland input and fallback, held-key cleanup, macro cancellation, ring interaction, listener packet decoding, reporting restoration, child-process lifecycle/generation races, stale queued events, and cancellation during selection.
- Live physical MX4 listener: reached ready with haptic panel diversion and raw XY enabled. After stop, flags/mapping were exactly restored from `[0,416]` to `[0,416]`. Exit code 0, no error events. See [hardware record](https://github.com/Dijo-404/mx4-linux/blob/main/evidence/desktop-hardware-smoke.json). No haptic waveform or macro was executed by this check.
- Native GTK layer-shell preview: opened, selected Copy without side effects, closed/reopened, and canceled correctly on a synthetic cleanup release. Both editor tabs and all eight slot assignments were exercised.
- Native input: locally built checksum-pinned wtype 0.4. A controlled Niri/Wayland test focused a dedicated GTK entry, executed Ctrl+A and inserted `MX4 ring ✓`, and verified the exact entry contents. The original focus was restored. No user application received test text.
- Remote CLI: `mx4-linux ring --preview` successfully showed the running application's `mx4-actions-ring` layer on output DP-3, with overlay layer and exclusive keyboard handling. Preview was dismissed.
- Setup: rebuilt and installed version 0.2.0, reused the verified local keyboard helper. No new privileged permission changes were needed. Both udev rules pass `udevadm verify`; shell syntax and Python compilation checks pass.

Interactive checks still needed: a real haptic panel press/move/release selecting an action, haptic ticks during selection, and unplug/reconnect while holding. Bluetooth and other compositors remain outside verified coverage. The existing hardware-setting read-only evidence is separate from listener setup/cleanup and native-input testing.


## UI, latency and npm packaging follow-up

Changes on `feat/ui-performance-packaging` retain the native Python/GTK application. Mouse, Actions and Profiles have separate views; the wheel preview and ring use finite frame callbacks that stop when settled or hidden and honor GTK's animation preference. Ring labels are reused native controls with keyboard focus, while pointer hit testing follows the painted wedges. Smart Actions now has a native step builder with optional JSON, inline validation and reordering. The installer ZIP digest still matches the retained static analysis; it contains no application UI source or reusable device protocol implementation, and was not executed.

Read-only MX Master 4 / Bolt measurements on this machine:

| Operation | Observed work |
| --- | --- |
| Discover and read all eleven settings | 0.780 seconds; 33 HID feature requests |
| Discover and read one selected setting | 0.060 seconds; 2 HID feature requests |
| Cold import, target selection and selected read before paired-node wait change | 2.074 seconds |
| Same cold operation after bounded paired-node wait | 1.496 seconds |

These are individual samples, with variable radio timing. The first comparison measures capability discovery/read work, not complete setting-write latency or whole-application speed. Profiling attributed approximately one second and 600,000 Python calls to Solaar's repeated paired-node udev busy wait. Worker isolation bounds that lookup to 10 ms and retains its receiver fallback. Writes still discover and validate the live target, require acknowledgement and verify readback; no persistent HID cache was introduced.

Confirmed setting edits now update existing controls without a follow-up scan. Failed writes and partial profile applications clear uncertain controls and refresh before profiles can save stale values. Profile and Smart Actions persistence run off the GTK thread. Event dispatch batches a burst into one GTK idle callback while retaining each raw packet in order; summing motion would change the model's radius-clamped trajectory.

Validation includes full Python regressions, real GTK demo/widget checks under Wayland and X11, reduced motion and finite callback cleanup, dark/light editor inspection, Python/Node syntax and package checks, and Python wheel/source distribution builds. The npm tarball was installed into a temporary prefix; its real setup created an isolated per-user runtime with system Python, and that installed runtime passed CLI and GTK smoke checks without an interpreter override. GitHub workflow definitions are checked locally; hosted Actions have not run for these local changes.

No physical settings, haptic waveform, button diversion or user routine was executed for this follow-up. Physical interaction, haptic feel, reconnect and Bluetooth checks remain open. npm/PyPI publication and remote branch changes were not performed.

Final local checks: **301 Python tests and 32 subtests**, five Node launcher tests, Ruff, Python compilation, ShellCheck (Bash), both udev rules, 33 local documentation links, and actionlint passed. Native GTK smoke passed on Wayland and X11. The reviewed npm archive, Python wheel and source archive are generated under `dist/`; their Python sources and icon are checked against the working tree.


## Video-reference ring follow-up

Visual reference: supplied `looks.mp4`, 62.93 seconds, 720 × 1280, 30 fps; SHA-256 `e94b9ff40bff8cfa690f087fb180391a0b637d4c60e952bbb4b68c8cea33f4ae`. Review used overview frame samples and denser samples around the transitions, plus the two supplied screenshots. Audio was not analyzed. Around 00:46.10–00:46.27 the icon ring expands; around 00:47.10–00:47.30 a group reveals its side menu; around 00:48.10–00:48.20 a hovered child inverts its circle and displays an outward label. These timings are approximate observations, not a recovered vendor implementation.

The application now uses eight separate native icon buttons, a small center close button, outward hover/focus labels and a radial opening transition. The editor has a labeled, live assignment diagram. Optional `ring_groups` add one to six existing routines to a side menu; legacy version 1 documents remain valid. Held physical motion keeps its original calibration, while latched pointer targeting follows the actual painted circles during animation. Emerging children cannot accept pointer clicks while overlapping a trigger or sibling. Keyboard focus, explicit close, Escape/back, cancellation and reduced motion are covered by native tests. Group entries retain references across routine renames and remove deleted children; empty editor entries compact to match displayed shortcut order.

Final local checks: **401 Python tests and 32 subtests**, five Node launcher tests, Ruff, compilation, whitespace checks and 35 local documentation links passed. The mapped GTK smoke checks pass on Wayland and X11, including groups and finite/reduced-motion behavior. The actual npm archive was installed into a temporary prefix, its native runtime was set up, and that installed runtime passed the updated GTK group smoke check. Native snapshots were inspected on light and dark backgrounds, with six-child menus and long labels. Source screenshots are in `docs/assets/`; a four-second scripted GTK preview is generated under ignored `evidence/artifacts/actions-ring-demo.mp4`. Captures contain only the application's widgets, and selection callbacks did not execute routines.

This follow-up did not write physical mouse settings, enable diversion, play haptics or execute user routines. Interactive panel selection, haptic feel, Bluetooth and reconnect checks remain open. Changes are committed locally on the existing improvement branch; hosted CI and registry publication were not run.

## Hardware follow-up · 2026-12-21

Environment: Arch Linux, Niri / Wayland, MX Master 4 on a Bolt receiver.

- **Mouse integration and Actions Ring:** enabled from the GUI; the haptic panel opened the ring and actions ran. Passed.
- **Power off and on:** the same event worker process survived and the ring worked again right away. Passed.
- **Button assignment saved while integration ran:** integration stayed on and the event worker process was unchanged. Passed.
- **Login service:** `install-desktop.sh --autostart` installed the user unit; the service started without a window and restored integration from the saved intent. A real reboot and login check is still open.
- **Haptic strength writes:** `mx4-linux set DEVICE haptic-level` with 55, 33, 0 and 60 each returned an exact readback; the mouse was left at its original 60.
- **Automated checks:** 1309 Python tests and 32 subtests, Ruff, compilation, shell syntax, both udev rules, Node launcher tests and the npm package check passed.

A code audit on the same day found two user-visible defects in 0.2.0, fixed in 0.2.1. First, the event worker stopped ring haptics for the rest of the session after one failed pulse, including when strength was 0 at the first pulse. Second, a SmartShift write while the wheel free-spun failed readback, which could stop a remembered or profile restore at that step. Simulated tests cover the fixes; they still need a hardware check. Bluetooth, physical DPI, wheel and press-force changes remain unchecked.

## Rust version 0.3.0 · 2026-12-23

The results above were made with the Python version and do not carry over: 0.3 has its own HID++ code.

### Real mouse

MX Master 4 on a Bolt receiver, Arch Linux, Niri, on 2026-12-22. Unless an entry names another version, these checks were made before the window was reworked for the release of 0.3.0.

- **Command line:** `devices` and `doctor` print the same as 0.2.1. Nine settings were changed, read back by 0.2.1 and restored. 13 invalid commands were refused with the same messages and changed nothing. Saving, listing and applying a profile passed.
- **Background and window:** one application and one device process, no measurable CPU time in 40 seconds without the window, 53 MiB of memory together (PSS). The window opened with the live 3D view. After quitting, the buttons were given back and no process stayed.
- **Actions Ring:** a preview opened as a layer surface above the desktop and a second call closed it.
- **Guided check** (`hardware_check`, on a build before the last cleanup): all six buttons, a felt pulse, a setting changed while listening, and recovery after switching the mouse off and on passed. Movement with the panel held and the thumb wheel were reported by the mouse, but outside their steps of the guide.
- **Update from 0.2.1** with a running login service: the new version took over the buttons and left the settings files unchanged.

- **Version 0.3.1** (2026-12-23): after plugging in the receiver, mouse integration resumed by itself and all eleven settings were read with their remembered values. The haptic panel opened the Actions Ring, which showed the logo of an installed application. No setting was written.

- **Version 0.3.2** (2026-12-24): installed over 0.3.1 while the login service ran. Mouse integration resumed by itself and the settings files were unchanged.

### Automated checks

The tests use a simulated mouse and compare the exchange with recordings of version 0.2.1 and Solaar on a simulated mouse.

Environment of the checks: containers on one Arch Linux computer, without access to its mouse, session bus or Niri. Unless an entry says otherwise, the container checks were made before the parts of the application were merged.

- **Release code, on Arch Linux** (GTK 4.24) and by GitHub on Ubuntu 24.04: formatting, Clippy, 415 tests without a display and all 360 tests of the app crate on a private Broadway display passed.
- **Memory of the closed window, version 0.3.3**, with OpenGL and Vulkan on Intel graphics and a headless Weston in a container: the process kept about 75 MB and 53 MB of graphics memory after closing, the same after eight rounds of opening and closing, and no OpenGL context stayed. Version 0.3.2 kept 140 to 220 MB and 120 to 230 MB. The reopened window was drawn with the same pixels. The window tests also ran on this display; one of them opens a menu, which ends this Weston with either version.
- **All parts merged, on Arch Linux** (GTK 4.24): formatting, Clippy, 384 tests without a display, all 317 tests of the app crate on a private Broadway display (136 of them are also among the 384) and the installer tests passed. One of them runs the whole application with a simulated mouse in a real device process. 84 pictures of the pages, dark, light and narrow, equal those of version 0.2.1 except for the file paths on the configuration page.
- **CI steps on Ubuntu 24.04** (glibc 2.39, GTK 4.14.5, Libadwaita 1.5.0, Rust 1.100.1), run by hand in a container: formatting, Clippy, ShellCheck, launcher and udev rule checks, 264 tests without a display and the installer tests passed. Of the 95 tests of the app crate that include windows, 94 passed; one closed a dialog before Libadwaita 1.5 had shown it and needs to wait first. With that wait all 95 pass, as they do on Arch Linux with GTK 4.24.
- **Release archive**, built in the same container from a trial merge of all parts: the package check passed. The highest glibc symbol is `GLIBC_2.39`, and the bundled gtk4-layer-shell loads before `libwayland-client`.
- **Installation of that archive** with `install.sh` in fresh containers of Arch Linux, Fedora 45, Ubuntu 24.04 and Ubuntu 26.04: without the libraries the installer named the missing one and the command to install it, and changed nothing. With them it installed, the command line worked, and `gui --demo` ran on a Broadway display. On Fedora and Ubuntu it was also seen to end cleanly on SIGTERM.
- **Replacing 0.2.1:** `install.sh --ref BRANCH` built from source over a clone of the tag `v0.2.1` with a stand-in for its Python environment. The old folder was gone afterwards, launcher command and login unit pointed to the new program, and the configuration was unchanged.

Not checked yet:

- On a real mouse: writing settings with the released versions, Bluetooth, Easy-Switch and sleep.
- Running actions from the ring, focus handling and keyboard input in a real Niri session.
- The login after a reboot, and the udev rule scripts beyond their dry run.

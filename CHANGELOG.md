# Changelog

User-visible changes are recorded here. This project follows semantic versioning; 0.x releases may change configuration or behavior with migration notes.

## [Unreleased]

## [0.3.3] — 2026-12-24

MX4 Linux gives back the memory of its window when you close it. Measured on Intel graphics with a simulated mouse.

### Fixed

- Closing the window gives back the memory it used. Before, MX4 Linux kept 350 to 450 MB of main and graphics memory in the background once the window had been opened; now it keeps about 130 MB on the same computer.
- The 3D view no longer keeps graphics memory each time it is created again.
- The pointer over the 3D mouse is a grab hand from the start, not only after the first drag.
- The message about a mouse button that sends input while the Actions Ring is open gives the right reason.

## [0.3.2] — 2026-12-23

Fixes from a final review of the whole application. They are covered by automated tests and not checked on a real mouse yet.

### Fixed

- A mouse button that types or sends a shortcut does nothing while the Actions Ring is open and says why. Before, the ring received the keys and could run an action you did not choose. Buttons that open applications still work.
- If the window under the ring closes, or you switch to an empty workspace, its application no longer decides what the mouse buttons do.
- A stopwatch or tap tempo window opened by `mx4-linux ring` stays open when MX4 Linux was not running before.

## [0.3.1] — 2026-12-23

The Actions Ring shows the logos of your applications. This version was used on a real mouse over Bolt; Bluetooth, sleep and a reboot are not checked yet.

### Added

- Applications on the Actions Ring show their own logo in the ring and in the editor instead of a general symbol.
- **Choose a program file** under **Add application** puts a program on the ring that is not in the list of installed applications, such as an AppImage.
- **Logo in the ring** in Smart Actions uses a picture of yours for a routine. In `desktop.json`, `icon` can be the full path of a picture. Version 0.3.0 and older do not accept such a path.

## [0.3.0] — 2026-12-23

MX4 Linux rewritten in Rust. Settings, routines and profiles of 0.2 are kept. It passed its first checks on a real mouse over Bolt before its window was reworked for the release. The final version, Bluetooth, sleep and a reboot are not checked on a mouse yet.

### Added

- A main menu (`F10`) with the pages that do not belong to the mouse, **Pause mouse animation**, help and **Quit MX4 Linux**. `Ctrl+,` opens **App settings**, and `Alt+1` to `Alt+5` open the mouse pages.
- The **Mouse profiles** page lists the saved profiles, each with **Apply** and **Delete**.
- The **Actions Ring** page shows the commands that allow typing and system keys while they are still needed, with a **Copy** button.
- The button and haptics panels say when mouse integration is off and offer to enable it.
- **Copy** buttons for the paths of your files, the mouse model and the mouse ID.

### Changed

- The whole application is one native program. Python, its virtual environment and Solaar are no longer needed.
- MX4 Linux talks HID++ to the mouse with its own Rust code, which replaces Solaar 1.1.20. One device process serves settings, battery, Easy-Switch and buttons, and restores the buttons also when the window crashes.
- The login service runs two processes instead of three or more, and Niri's event stream is read without a helper process.
- `install.sh` downloads a ready-made program for x86-64 and verifies its checksum. It replaces an installation of 0.2 with its login service, and a failed update leaves the installed version in place. `--ref main` and checkouts are built with Cargo.
- `--deps` also installs `wtype`.
- Releases contain `mx4-linux-VERSION-x86_64-linux.tar.gz` and `SHA256SUMS` instead of the wheel, source and npm archives.
- Libadwaita 1.5 is required instead of 1.4. The oldest supported Ubuntu is 24.04.
- The commands for access, launcher, login service and wtype are part of the program: `mx4-linux setup desktop`, `mouse-access`, `keyboard-access` and `wtype` replace `scripts/install-desktop.sh`, `install-udev-rule.sh`, `install-input-access.sh` and `setup-wtype.sh`.
- For developers, `cargo xtask` with `package`, `check-package`, `check-clean`, `test-gui` and `layer-shell` replaces the remaining scripts, and `cargo test` covers the installer. The folder `scripts/` is gone; only `install.sh` is still a shell script.
- Pointer steps work without building the `mx4-pointer` helper.
- Opening the Actions Ring with the haptic panel no longer adds a "Ring opens" pulse to the click of the panel itself. Every other way to open the ring keeps the pulse.
- The header keeps only refresh, **Add device** and the main menu. **Actions Ring** and **Smart Actions** share one page with **Edit ring**, **Edit routines** and **Try the ring**.
- Settings have everyday names: for example **SmartShift speed**, **Ratchet strength**, **Haptic effect** and **Press sensitivity**. Each button has an **Action** and a **Mouse function**.
- **Application settings** and **Configuration files** are now called **App settings** and **Config files**.
- The choice of an application appears only on the **Buttons** page, and only if an application has its own profile.
- The list of pages stays beside an open panel in windows from 1160 pixels, and the window can be as small as 400 × 440 pixels.
- Mistakes in a Smart Action name the step and mark its row.
- Lists, buttons and switches are easier to see in both themes, and the labels on the mouse show their whole text.

### Removed

- The npm package, `scripts/setup.sh`, `scripts/setup-font.sh` and `scripts/setup-pointer.sh`, and the environment variables `PYTHON` and `MX4_LINUX_PYTHON`.

### Fixed

- Pages keep their full width with Libadwaita 1.5 when the desktop reports no text scale.
- The app launcher works when the install path contains quotes, backslashes or dollar signs.
- A button that another program has remapped no longer keeps the other buttons and the thumb wheel from being given back, and neither does a state folder that cannot be written.
- The editor opened from the **Buttons** page changes the ring and buttons of the application chosen there instead of those of every application.
- `mx4-linux ring` prints the reason and returns 1 if the ring cannot open because the configuration cannot be read. The window shows on every page why the ring or the editor does not open.
- Preferences changed by a Smart Action or another program are shown in the window.
- Cancelling a refresh keeps the values on the page. If the mouse cannot be read, the page shows the error and **Check again** instead of staying empty.
- **Switch** on the Easy-Switch page no longer turns mouse integration off: it starts again when the mouse returns.
- Plugging in another device, a mouse that wakes up or mouse integration that reconnects no longer discards a slider value or profile name you have not applied yet.
- A profile delete that you confirm while the window is busy is done afterwards instead of being lost.
- The Settings page and the status line are no longer cut off in small windows.
- An emptied number box goes back to its last value instead of writing the lowest one.
- The hidden login service reads the battery only if something needs it.

## [0.2.1] — 2026-12-22

Bug-fix release after a full audit of the application, installer and documentation.

### Changed

- Shortcuts with Super, media, volume, brightness or Print keys, and Alt+Tab, Alt+Grave and Alt+F4, now need `/dev/uinput` access even when wtype is installed. Niri ignores wtype input for its own key bindings, so on Niri these shortcuts did nothing but were reported as completed; without access they now report an error. Run `scripts/install-input-access.sh`, or use a Niri or **Run command** step instead.
- `mx4-linux gui --demo` starts from default settings, never reads or writes your own configuration, and discards changes on exit.
- The context selector lists only General and applications with an active profile. Before, choosing another application there changed the buttons for every application.
- `setup.sh` always uses pip, so the distribution's evdev, D-Bus and GObject packages are reused instead of compiled.

### Fixed

- Haptics: Actions Ring pulses come back by themselves after a failed pulse or after you raise the strength from 0, and "Action selected" pulses are no longer dropped.
- Haptics: **Apply** always writes the value you see, Enter in the number box applies it, and unsaved values are marked. Playing a waveform at strength 0 explains why nothing happens.
- The battery check every 30 seconds no longer blocks the controls or interrupts a slider.
- SmartShift: changing the threshold in free spin is refused with a clear message, and profiles and remembered settings no longer stop at that step.
- Remembered settings that the mouse lost during sleep or a power cycle are applied again while mouse integration runs.
- Mouse integration survives one lost reply from the mouse, resumes after a failed computer switch, and Home shows its real state after **Disable**.
- A damaged `desktop.json` is explained in the window, and integration resumes once the file is repaired. A damaged `remembered.json` no longer makes successful changes look failed.
- Shift shortcuts type the shifted character.
- Actions Ring: groups near a screen edge stay open while you move to an item, and tiny pointer movements no longer cancel a keyboard selection.
- 3D view: touchpad zoom is gradual, page changes no longer freeze the window, and the Home animation stops while the window is unfocused.
- Renaming or deleting a routine also updates application profiles, so saving no longer fails.
- Running the installer again starts the login service again when autostart is enabled.

## [0.2.0] — 2026-12-21

First public release, in early development. Tested on Arch Linux with Niri / Wayland and an MX Master 4 on a Bolt receiver.

### Added

- One-command installer: `install.sh` downloads the latest release (or installs the checkout it runs from), sets up the Python environment, the device access rule, the app launcher and a `mx4-linux` command in `~/.local/bin`. `--autostart` also starts MX4 Linux at login; running it again updates.
- Release builds attach the Python wheel, source archive, npm package and `SHA256SUMS` to the GitHub release.
- Linux npm launcher with explicit per-user Python setup, bundled application sources and icons, and `npm start` support.
- Separate Mouse, Actions and Profiles views, an animated wheel preview, and clearer ring and Smart Actions controls.
- Compact circular icon ring with animated radial opening, outward hover labels, a center close button and a live labeled editor preview.
- Optional side menus containing up to six existing routines, with pointer and keyboard selection and safe held-button release.
- Finite ring transitions and selection feedback that honor the desktop's reduced-motion preference.
- GitHub CI for Python 3.11/3.14, Node 22/24, package installation and native GTK smoke checks; validated release archives and checksums.
- Development checks, contribution conventions and issue/PR templates.
- Opt-in login autostart: `scripts/install-desktop.sh --autostart` installs and enables a systemd user unit running `mx4-linux gui --background`; `--remove-autostart` removes it.
- `doctor` reports whether a persistent device access rule is installed, prints the installer's absolute path and warns while Solaar is running.
- Home mouse model presentation: an entrance turn, a slow idle sway, pointer-follow lean and coasting after a released drag; all pause with the animation toggle and honor reduced motion.

### Improved

- The Actions Ring now looks and moves like the Logitech Options+ ring: a compact ring of white faces with dark icons that bursts from the center, a hovered face that turns dark, a center dot that is red while nothing would be chosen, white pill labels that fade in after a short pause, group children that grow from dots along an outer arc, and a collapse into the center after choosing or cancelling. The duplicate native tooltip beside the ring label is gone.
- Enabled mouse integration recovers automatically after reconnecting the same mouse, including interrupted reporting cleanup, with retries capped at 30-second intervals.
- One panel press opens the Actions Ring for click selection; releasing the panel never runs an action. The bottom instruction bar is removed.
- Place the Wayland Actions Ring at the current pointer on its monitor. Near screen edges and corners only the visible circles are kept on screen, so the ring stays close to the pointer, and groups turn inward.
- Right-clicking outside the Actions Ring circles, or on its center, closes the ring without choosing an action.
- Keep Python dependencies in `pyproject.toml` and share the packaged SVG icon with the README.
- Detect unused imports in development and CI checks.
- Setting changes update the confirmed value without a complete follow-up discovery scan; saving profiles keeps existing device data.
- Ring rendering reuses native labels and controls, reducing work during animation.
- Hardware writes and listener startup address the selected receiver slot; setting writes construct only the needed capabilities while preserving live validation and readback.
- Product-studio rendering of the 3D mouse: environment reflections, specular occlusion, the emissive status LED and a soft contact shadow that follows the real silhouette.
- Home card restyled as a status surface with key hints; paired primary/secondary actions, uniform 36 px controls and aligned sidebar, footer and inspector controls.
- No-device, access-denied and asleep states show the live model, a status line, numbered next steps, Check again / Setup guide and collapsible diagnostics; device-only header controls hide while no mouse is awake.
- `setup.sh` recreates `.venv` after a Python minor upgrade and warns, with the installer's absolute path, when the device access rule is missing.
- Bounded optional paired-node discovery removes repeated one-second waits; event bursts share a GTK dispatch while preserving movement and release order.

### Baseline

- Native GTK 4 / Libadwaita control panel and CLI using Solaar 1.1.20.
- Supported settings, diagnostics, haptic playback and manual hardware profiles.
- Eight-position Actions Ring, Smart Actions editor and opt-in extra-button bindings for Niri on Wayland.
- Cancellable action execution, focus restoration and exact event-reporting cleanup.
- Optional native wtype helper, separate hidraw/uinput access installers, and application icon.

### Known issues

- If haptic strength is 0, or one pulse fails, when the Actions Ring first sends feedback, ring pulses stay off until mouse integration is disabled and enabled again.
- Changing SmartShift while the wheel is in free-spin mode reports a readback error, and a remembered or profile restore can stop at that step.
- Bluetooth, reboot autostart and physical DPI, wheel and press-force changes are not yet checked on hardware. Flow remains deferred.

[Unreleased]: https://github.com/Dijo-404/mx4-linux/compare/v0.3.3...main
[0.3.3]: https://github.com/Dijo-404/mx4-linux/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/Dijo-404/mx4-linux/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/Dijo-404/mx4-linux/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Dijo-404/mx4-linux/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Dijo-404/mx4-linux/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Dijo-404/mx4-linux/releases/tag/v0.2.0

<a id="readme-top"></a>

<div align="center">

<picture>
  <img src="crates/app/icons/io.github.mx4linux.Control.svg" alt="MX4 Linux logo" width="110" />
</picture>

# MX4 Linux

**A native Linux control panel for the Logitech MX Master 4: haptics, button mapping, an Actions Ring and Smart Actions.**

![Status: early development](https://img.shields.io/badge/status-early_development-555555?style=for-the-badge)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-555555?style=for-the-badge)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-555555?style=for-the-badge&logo=rust&logoColor=white)
![GTK 4](https://img.shields.io/badge/GTK-4-555555?style=for-the-badge&logo=gtk&logoColor=white)

[Quick start](#quick-start) · [Features](#features) · [Usage](#usage) · [Troubleshooting](#troubleshooting) · [Documentation](#documentation)

</div>

<br/>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/home-light.png" />
    <img src="docs/assets/readme/home-dark.png" alt="MX4 Linux Home page with the mouse model, the Mouse integration card and links to the Actions Ring and Smart Actions" width="820" />
  </picture>
</p>

> [!NOTE]
> **MX4 Linux is in early development.** Version 0.3 is a complete rewrite in Rust. It passed its first checks on a real mouse over Bolt; Bluetooth, sleep and a reboot are not checked yet. See the [validation record](docs/validation.md) and [known issues](#limitations-and-known-issues).

## Overview

MX4 Linux is a GTK 4 / Libadwaita app and CLI for MX Master 4 owners on Linux. It reads what the mouse supports and shows only those settings. Its desktop actions target Niri on Wayland. It is one native program written in Rust. It needs no Logitech software and no Python, and sends nothing over the network.

**Its own mouse protocol code.** Versions before 0.3 controlled the mouse through Solaar. Since 0.3, MX4 Linux talks HID++ to the mouse directly with its own Rust code in [`crates/device`](crates/device), so Solaar is no longer needed. Parts of that code follow Solaar's protocol work; see [License](#license) and [Acknowledgements](#acknowledgements).

Press the haptic panel and the **Actions Ring** opens at your pointer. Pick an action to copy, paste, take a screenshot, open a terminal, switch Niri workspaces or run your own **Smart Actions**. You never have to open the settings window.

## Features

**Mouse settings.** All settings are read from the mouse and confirmed after every write.

- **Pointer and scrolling:** pointer speed (DPI), wheel mode, SmartShift speed, ratchet strength, smooth scrolling and the direction of both wheels.
- **Press sensitivity:** Light, Medium and Firm presets for the haptic panel, or an exact value.
- **Haptic feedback:** set the strength from 0 (off) to 100 and play any effect the mouse supports.
- **Buttons:** give the middle, back, forward, gesture and wheel mode buttons an action, or change the function the mouse itself sends.
- **Easy-Switch:** move the mouse to another paired computer. Mouse integration stays enabled and starts again when the mouse returns.
- **Mouse profiles:** save settings by name, apply them later and delete them. Optionally remember settings per mouse and restore them when it reconnects.

**Actions Ring.**

- Eight positions around the pointer. Select with a click, the arrow keys or `1`–`8`.
- Turn any position into a side menu of up to six routines.
- Choose when the mouse vibrates: the ring opens, the pointer moves to an action, you choose an action or a Smart Action finishes. Opening the ring with the haptic panel adds no pulse, because the panel clicks by itself. **Save battery** stops these vibrations at 10% battery or less.
- A live preview in the editor shows the ring as you change it.
- An application with its own assignment profile has its own ring and buttons. Choose it under **Buttons for** on the **Buttons** page to edit them.

**Smart Actions.**

- Build routines from keyboard shortcuts, app launches, typed text, delays and Niri commands.
- Limit a routine to one application. Preview any routine with a dry run before it executes.

**Runs quietly.**

- Turn on **Mouse integration** once on Home. It keeps running when you close the window and recovers after the mouse sleeps or reconnects.
- An optional login service brings it back after a reboot.
- Dark, light or system theme. Animations follow your desktop's reduced-motion setting.

<table>
  <tr>
    <td width="50%"><img src="docs/assets/readme/buttons.png" alt="Buttons page: labelled mouse controls and the Back button panel with its Action and Mouse function" /></td>
    <td width="50%"><img src="docs/assets/readme/haptics.png" alt="Haptic feedback page: haptic strength with Apply, a haptic effect to play and the Actions Ring feedback switches" /></td>
  </tr>
  <tr>
    <td align="center"><sub><b>Buttons</b>: an action and a mouse function for each button</sub></td>
    <td align="center"><sub><b>Haptic feedback</b>: strength, effects and ring vibrations</sub></td>
  </tr>
  <tr>
    <td><img src="docs/assets/readme/ring-editor.png" alt="Actions Ring editor with a live preview of the eight positions" /></td>
    <td><img src="docs/assets/readme/smart-actions.png" alt="Smart Actions editor with a routine and its steps" /></td>
  </tr>
  <tr>
    <td align="center"><sub><b>Actions Ring editor</b> with live preview</sub></td>
    <td align="center"><sub><b>Smart Actions</b>: build routines step by step</sub></td>
  </tr>
</table>

## Requirements

| Requirement | Details |
| :--- | :--- |
| **OS** | Linux on x86-64 with glibc 2.39 or later: current Arch Linux and Fedora, Ubuntu 24.04 and later. Tested on Arch Linux with Niri on Wayland. Other architectures can build from source and are not validated. |
| **GUI** | GTK 4.12+ and Libadwaita 1.5+. The CLI hardware and configuration commands need the libraries, but no graphical session. |
| **Fonts** | JetBrains Mono. The installer adds the bundled OFL-licensed fonts when they are missing. |
| **Mouse access** | An MX Master 4 on Bolt or Bluetooth, with read/write access to its hidraw interface. |
| **Desktop features** | Niri in a Wayland session. The library for the ring overlay, `gtk4-layer-shell`, is part of the release. |
| **Optional** | `wtype` for native keyboard input and `wl-clipboard` for clipboard steps. `/dev/uinput` access is needed for shortcuts with Super, media, volume, brightness or Print keys, for Alt+Tab, Alt+Grave and Alt+F4, and for all shortcuts without wtype. A Niri or [**Run command** step](docs/desktop-features.md#create-a-smart-action) does not need it. |

Distribution package names are in the [installation guide](docs/install.md).

## Installation

> [!IMPORTANT]
> 0.3 is not released yet, so the command below stops without changing anything. Install 0.2.1 with `curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/v0.2.1/install.sh | bash -s -- --ref v0.2.1 --deps --autostart`, or add `--ref main` to the command below to build 0.3 from source.

Install everything with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash -s -- --deps --autostart
```

The installer downloads the latest release, checks its SHA-256 checksum and installs for your user:

- the program in `~/.local/share/mx4-linux/app`;
- the mouse access rule, which asks for your sudo password;
- the app launcher, icon and, if missing, the font;
- a `mx4-linux` command in `~/.local/bin`.

Run the same command again to update; quit MX4 Linux first. The login service is stopped and started again for you. An installation of 0.2 is replaced, including its Python environment, and your settings, routines and profiles are kept.

| Option | Effect |
| :--- | :--- |
| `--deps` | Install missing system packages (GTK 4, Libadwaita, Fontconfig, wtype) with pacman, apt or dnf, after asking you. Without it, the installer prints the command to run. |
| `--autostart` | Start MX4 Linux hidden at login, so enabled mouse integration comes back after a reboot. |
| `--no-access-rule` | Skip the udev rule. You can install it later with `mx4-linux setup mouse-access`. |
| `--ref REF` | Install another release, for example `--ref v0.3.0`, or build a branch from source, for example `--ref main`. |
| `--dir PATH` | Install somewhere else. |

To read the script before running it, download it first: `curl -fsSLO https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh && less install.sh && bash install.sh --deps`.

<details>
<summary><b>Install from a git checkout</b></summary>

```bash
git clone https://github.com/Dijo-404/mx4-linux.git
cd mx4-linux
./install.sh --autostart
```

This compiles the checkout with Cargo and installs the result to the same folder as a release, so you can delete the checkout afterwards. It needs Rust 1.92 or later and the development files of GTK 4, Libadwaita and gtk4-layer-shell; see [building from source](docs/install.md#building-from-source).

</details>

> [!WARNING]
> Run MX4 Linux as your normal desktop user. If access is denied, install the access rule. Do not launch the GUI with `sudo`.

<details>
<summary><b>Update</b></summary>

Choose **Quit MX4 Linux** from the main menu (`F10`), then run the install command again. In a git checkout:

```bash
git pull --ff-only
./install.sh
```

If the new version cannot be downloaded or started, the installed version stays in place.

</details>

<details>
<summary><b>Uninstall</b></summary>

Choose **Quit MX4 Linux** from the main menu (`F10`). Then run:

```bash
data="${XDG_DATA_HOME:-$HOME/.local/share}"
"$data/mx4-linux/app/bin/mx4-linux" setup desktop --remove-autostart
rm -f -- ~/.local/bin/mx4-linux
rm -f -- "$data/applications/io.github.mx4linux.Control.desktop"
rm -f -- "$data/icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg"
rm -rf -- "$data/fonts/mx4-linux-jetbrains-mono" && fc-cache -f
rm -rf -- "$data/mx4-linux/app"
```

Saved settings stay in `${XDG_CONFIG_HOME:-$HOME/.config}/mx4-linux/`; the integration choice and remembered mouse settings stay in `${XDG_STATE_HOME:-$HOME/.local/state}/mx4-linux/`. See [complete removal](docs/install.md#uninstalling) to also remove these and the udev rule.

</details>

## Quick start

```bash
mx4-linux doctor          # check the session and device permissions
mx4-linux devices --json  # list the mouse and the settings it supports
mx4-linux                 # open the control panel (or use your app launcher)
mx4-linux gui --demo      # or explore with a simulated mouse
```

1. On **Home**, click **Enable** next to **Mouse integration**.
2. Go to the app you want to control and press the haptic panel once. The Actions Ring opens at the pointer.
3. Click an action, or press the panel again to close the ring.
4. Use **Customize mouse** to change settings and buttons, and **Actions Ring** or **Smart Actions** to change what the ring does.

Closing the window keeps integration running in the background. Reopen MX4 Linux from your launcher to get back to it. **Disable** stops integration. **Quit** (`Ctrl+Q`) exits and restores the buttons' previous reporting. To stop integration with the window instead, turn off **Keep mouse integration on when the window closes** in **App settings** (`Ctrl+,`).

Everything else is in the main menu (`F10`): **Actions Ring and Smart Actions**, **Mouse profiles**, **App settings**, **Pause mouse animation**, **Feature guide**, **Config files**, **Help on GitHub** and **Quit MX4 Linux**.

To add an app to the ring, open **Actions Ring**, click **Edit ring** and choose **Add application**. Pick the position under **Replace the action at**, select the app, then click **Save changes**. Saving does not launch the app.

## Usage

### Commands

The installer puts `mx4-linux` in `~/.local/bin`. In a checkout, `cargo run --release --` runs it without installing.

| Command | Description |
| :--- | :--- |
| `mx4-linux` / `mx4-linux gui` | Open the control panel. |
| `mx4-linux gui --demo` | Preview with a simulated mouse; no device access needed. Starts from default settings, never reads or writes your own configuration, and discards changes on exit. |
| `mx4-linux doctor [--json]` | Check the desktop session and Logitech device permissions. |
| `mx4-linux devices [--json]` | List mice, their supported settings and diagnostics. |
| `mx4-linux set DEVICE SETTING VALUE [--key BUTTON]` | Write one setting. `--key` selects a button for a button assignment. |
| `mx4-linux profile list` | List saved hardware profiles. |
| `mx4-linux profile save NAME [--device DEVICE]` | Save the selected mouse's current settings. |
| `mx4-linux profile apply NAME [--device DEVICE]` | Check and apply a profile. |
| `mx4-linux ring [--preview]` | Show the ring. `--preview` runs nothing; an open control panel shows the chosen steps under **Mouse integration** on Home. Use `actions run ID --dry-run` to print steps. Without a running instance, the process exits when the ring closes unless integration resumes. |
| `mx4-linux actions list` / `actions show [ID]` | List routines, or print one routine or the whole desktop configuration. |
| `mx4-linux actions run ID [--dry-run]` | Run a routine, or check it and print its steps. |
| `mx4-linux actions validate FILE` / `actions import FILE` | Check or save a complete desktop configuration. |
| `mx4-linux --help` / `--version` | Show help or the version. |

Exit codes: `0` on success, `1` for runtime or configuration failures, such as a ring that cannot open because `desktop.json` is damaged, `2` for command-line syntax errors.

### Keyboard

| Where | Key | Action |
| :--- | :--- | :--- |
| Main window | `F10` | Open the main menu. |
| Main window | `Ctrl+,` | Open **App settings**. |
| Main window | `Alt+1`–`Alt+5` | Open **Buttons**, **Point, scroll, press**, **Haptic feedback**, **Easy-Switch** or **Settings** of a connected mouse. |
| Main window | `Escape` | Close the open panel, then go back a page. Never closes the app from Home. |
| Main window | `Ctrl+Q` | Quit, including background integration. |
| Action editor | `Ctrl+S` / `Escape` | Save / close, asking first if there are unsaved changes. |
| Actions Ring | `1`–`8` | Run that position, clockwise from the top. |
| Actions Ring | Arrow keys / `Enter` | Move the selection / run it or open its group. |
| Actions Ring | `Escape` | Leave a group, or close the ring. |

### Examples

**Set a DPI value and save a profile**

```bash
mx4-linux devices --json
device_id='["/dev/hidraw4",2]'  # example only: use the ID from your devices output
mx4-linux set "$device_id" dpi 1600
mx4-linux profile save Work --device "$device_id"
```

Keep the device ID in single quotes so its JSON quotes reach the CLI unchanged. Use a DPI value your mouse reports. Values are JSON integers or booleans. Get the IDs again after reconnecting.

**Set haptic strength from the CLI**

```bash
mx4-linux set "$device_id" haptic-level 60   # 0 turns haptics off, 100 is strongest
```

**Preview before running a routine**

```bash
mx4-linux actions show copy
mx4-linux actions run copy --dry-run  # print the steps
mx4-linux ring --preview              # try the ring without running anything
```

**Export, check and import your desktop configuration**

```bash
mx4-linux actions show > desktop.json
mx4-linux actions validate desktop.json
mx4-linux actions import desktop.json
```

Import replaces the saved desktop configuration. After a CLI import, disable and enable mouse integration to pick up changed button bindings.

## Configuration

Desktop actions live in `$XDG_CONFIG_HOME/mx4-linux/desktop.json` and hardware profiles in `$XDG_CONFIG_HOME/mx4-linux/profiles.json` (`~/.config` by default). Use the editor or the export and import commands rather than editing a file while the app saves it.

A desktop document needs all six top-level keys. This minimal example puts Copy in all eight positions:

```json
{
  "version": 1,
  "ring": ["copy", "copy", "copy", "copy", "copy", "copy", "copy", "copy"],
  "actions": {
    "copy": {"label": "Copy", "steps": [{"type": "shortcut", "keys": ["CTRL", "C"]}]}
  },
  "button_bindings": {},
  "ring_button": 416,
  "haptic_feedback": true
}
```

Without a saved file, the ring holds Overview, Screenshot, Terminal, Next workspace, Paste, Copy, Undo and Previous workspace. Per-application assignment profiles, ring groups and haptic event options are described in [docs/configuration.md](docs/configuration.md).

<details>
<summary><b>Environment variables</b></summary>

| Variable | Effect |
| :--- | :--- |
| `XDG_CONFIG_HOME` | Configuration root; defaults to `~/.config`. |
| `XDG_STATE_HOME` | State root for integration intent and remembered settings; defaults to `~/.local/state`. |
| `XDG_DATA_HOME` | Launcher and icon root; defaults to `~/.local/share`. |
| `TERMINAL` | Preferred terminal for the default Terminal action, if executable. |
| `WAYLAND_DISPLAY`, `NIRI_SOCKET` | Identify the Wayland session for native input, and Niri for focus and actions. |
| `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP` | Shown in `doctor` diagnostics. |

</details>

<details>
<summary><b>Files it creates</b></summary>

| Path | Contents |
| :--- | :--- |
| `$XDG_DATA_HOME/mx4-linux/app/` | The program, its scripts and licences, unless `--dir` was given. |
| `~/.local/bin/mx4-linux` | Command link created by `install.sh`. |
| `$XDG_DATA_HOME/fonts/mx4-linux-jetbrains-mono/` | Bundled JetBrains Mono, installed only when the font is missing. |
| `$XDG_CONFIG_HOME/mx4-linux/desktop.json` | Ring assignments, routines, button bindings and app preferences. |
| `$XDG_CONFIG_HOME/mx4-linux/profiles.json` | Saved hardware profiles. |
| `$XDG_CONFIG_HOME/mx4-linux/*.json.lock` | Locks for configuration and profile writes. |
| `$XDG_STATE_HOME/mx4-linux/integration.json` | Whether mouse integration is enabled. |
| `$XDG_STATE_HOME/mx4-linux/remembered.json` | Settings remembered per mouse, restored on reconnect. |
| `$XDG_STATE_HOME/mx4-linux/reporting/` | Button reporting state, used to restore buttons after a crash. |
| `$XDG_DATA_HOME/applications/io.github.mx4linux.Control.desktop` | Launcher for the installed program. |
| `$XDG_DATA_HOME/icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg` | App icon installed with the launcher. |
| `$XDG_CONFIG_HOME/systemd/user/mx4-linux.service` | Optional login service from `install.sh --autostart`. |
| `/etc/udev/rules.d/70-mx4-linux.rules` | Optional active-seat access rule for Bolt and MX4 Bluetooth hidraw interfaces. |
| `/etc/udev/rules.d/71-mx4-input.rules` | Optional active-seat access rule for `/dev/uinput`. |

Configuration saves replace each JSON file atomically. Installer scripts replace their own launcher and rule files without backups.

</details>

## Privacy and safety

- No telemetry and no network requests by the app. Only the installer downloads: the release, or the source and its crates when it builds. Commands you configure can make their own requests.
- Mouse integration is opt-in. It takes over only the buttons you assign, never the left or right button, and restores their previous reporting when you disable it or quit.
- Smart Actions run exactly the commands and input you configure. Commands run as argument lists without a shell. Review imported routines before running them. Native wtype text keeps your clipboard; the `wl-copy` fallback replaces it before pasting.
- Hardware writes apply immediately and are read back to confirm. A profile is checked before it is written, but if the mouse fails midway, earlier changes stay applied. Refresh with the button in the header to see the result. Haptic playback is never saved or replayed.

## How it works

```mermaid
flowchart LR
    UI["mx4-linux gui: control panel, Actions Ring, Smart Actions"] -->|requests| HW["mx4-linux device: settings, battery, buttons"]
    HW -->|replies and events| UI
    HW <--> HID["HID++ over hidraw / MX Master 4"]
    UI --> Desktop["Niri IPC / wtype / uinput"]
```

The window and the mouse are two processes of the same program. The device process is the only one that opens the mouse, so a mouse that does not answer cannot freeze the window, and the buttons are restored even if the window crashes. Every setting write is checked against what the mouse reported and confirmed by reading it back. Haptic playback is the one exception, because it is a command, not a stored value. See [architecture](docs/architecture.md) for lifecycle and cleanup details.

## Troubleshooting

If your shell does not find `mx4-linux`, use `~/.local/bin/mx4-linux`.

<details>
<summary><b>No mouse found, or permission denied</b></summary>

Wake the mouse and run `mx4-linux doctor --json`. If access is denied, install the access rule, then click **Check again** or the refresh button in the header:

```bash
mx4-linux setup mouse-access --dry-run
mx4-linux setup mouse-access
```

The installer also applies the rule to devices that are already connected; reloading rules alone does not. If discovery or writes stay inconsistent, close other configuration tools such as Solaar.

</details>

<details>
<summary><b>Actions Ring gives no haptic pulse</b></summary>

- Check that **Haptic strength** is above 0 on the **Haptic feedback** page, and click **Apply**. Moving the slider alone changes nothing on the mouse.
- Check that **Actions Ring feedback** is on, along with the events you want. Only **The pointer moves to an action** is on by default.
- **The ring opens** gives no pulse when the haptic panel opens the ring, because the panel clicks by itself.

</details>

<details>
<summary><b>Integration does not start after a reboot</b></summary>

Install the login service with `mx4-linux setup desktop --autostart`, then check it:

```bash
systemctl --user status mx4-linux.service
```

Integration resumes only if it was enabled when you last used the app.

</details>

<details>
<summary><b>The program does not start: a shared library is missing or too old</b></summary>

The message names the library. Install the packages of your distribution from the [installation guide](docs/install.md#system-dependencies), or run the installer again with `--deps`. A system older than Ubuntu 24.04 cannot run the release.

</details>

<details>
<summary><b>Shortcuts need wtype or uinput access</b></summary>

While something is missing, the **Actions Ring** page shows **Allow typing** or **Allow system keys** with the command to copy.

On Niri, install your distribution's `wtype` package. Only if there is none, build the pinned helper:

```bash
mx4-linux setup wtype
```

Shortcuts with Super, media, volume, brightness or Print keys, and Alt+Tab, Alt+Grave or Alt+F4, need `/dev/uinput` access even with wtype: Niri ignores wtype input for its own key bindings. Install that access rule with `mx4-linux setup keyboard-access` (preview with `--dry-run`), or use a Niri or command step instead. Without wtype, text actions need `wl-copy` and paste through the clipboard. See the [desktop feature guide](docs/desktop-features.md).

</details>

## Limitations and known issues

- **Desktop:** integration targets Niri on Wayland. Other compositors are untested; the ring may fall back to a normal window, and Niri actions need Niri.
- **Ring placement and focus:** the ring opens at the pointer and stays inside screen edges, with a centered fallback when the pointer position is unknown. Ring and button shortcuts refuse to type into an MX4 Linux window; `actions run` from the CLI uses the current focus without that guard.
- **Settings after power loss:** the mouse may reset settings when it loses power or reconnects. Profiles apply only when you choose them. Remembered settings are written back when the app starts or the same mouse reconnects while the app is running, even if mouse integration is disabled. Turn off **Remember settings for this mouse** to stop this.
- **Not implemented:** Flow, Options+ plugins, and creating per-application assignment profiles from the GUI (they can be imported, and then edited in the GUI).
- **SmartShift speed** can be changed only while **Wheel mode** is **Ratcheted**; in free spin the mouse does not report it.
- **Still to check on hardware:** Bluetooth, Easy-Switch, sleep, the login after a reboot, and running actions from the ring in a real Niri session. See the [validation record](docs/validation.md).

## Roadmap

- [x] Native settings panel, diagnostics, haptic control and manual profiles
- [x] Actions Ring, Smart Actions editor and opt-in button shortcuts
- [x] Background integration with reconnect recovery and optional login start
- [x] Niri focus handling and an optional native Wayland keyboard helper
- [x] Fix the haptic and SmartShift known issues
- [x] Native Rust program without Python, with its own HID++ code instead of Solaar
- [x] First checks of 0.3 on a real mouse over Bolt
- [ ] Bluetooth, sleep, reboot and remaining physical setting checks
- [ ] Compositor adapters beyond Niri
- [ ] Explore Flow across Linux, Windows and macOS

## Development

Read [docs/architecture.md](docs/architecture.md) and [CONTRIBUTING.md](CONTRIBUTING.md) first. After installing the system dependencies, run the same checks as CI:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked      # automated tests (simulated hardware, throwaway home)
cargo xtask check-clean              # comment rules of CONTRIBUTING.md
cargo xtask test-gui                 # window tests on a private Broadway display
shellcheck --severity=warning install.sh
udevadm verify data/*.rules
```

`cargo run -- gui --demo` runs the full UI against a simulated mouse, which is the quickest way to try UI changes.

<details>
<summary><b>Project structure and tech stack</b></summary>

```text
.
├── crates/core/    # configuration, actions, profiles, geometry and Niri IPC
├── crates/device/  # HID++ protocol and the device process
├── crates/app/     # the program: window, ring, editor and command line
├── crates/xtask/   # packaging and checks for developers
├── data/           # udev rules, launcher and login service
├── docs/           # user guides, research and validation records
└── evidence/       # retained installer analysis and hardware smoke records
```

| Component | Tool |
| :--- | :--- |
| **Application** | [Rust](https://www.rust-lang.org/) 1.92+ |
| **Native UI** | [GTK 4](https://www.gtk.org/) / [Libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/) through [gtk4-rs](https://gtk-rs.org/gtk4-rs/) |
| **Mouse protocol** | HID++ 1.0 and 2.0 over hidraw, in `crates/device` |
| **Overlay** | [gtk4-layer-shell](https://github.com/wmww/gtk4-layer-shell) |
| **Desktop input** | [Niri IPC](https://github.com/YaLTeR/niri/wiki/IPC), [wtype](https://github.com/atx/wtype), uinput through [evdev](https://github.com/emberian/evdev) |

</details>

## Documentation

| Guide | What's in it |
| :--- | :--- |
| [Installation](docs/install.md) | Dependencies, building from source, access rules and complete removal |
| [Configuration](docs/configuration.md) | Desktop schema, defaults, per-app profiles and environment variables |
| [Desktop features](docs/desktop-features.md) | Ring interaction, Smart Actions and Niri bindings |
| [Architecture](docs/architecture.md) | Processes, event lifecycle, focus and action execution |
| [Validation](docs/validation.md) | Recorded checks and remaining hardware work |
| [Interface design](docs/design-system.md) | Monospaced typography, warm neutral themes and native motion |
| [UI polish verification](docs/ui-polish-validation.md) | Native captures, motion, font installation and package checks |
| [Linux support research](docs/linux-support-research.md) | Protocol sources and implementation constraints |
| [Installer analysis](docs/installer-analysis.md) | Static artifact investigation and evidence limits |
| [Installed Windows Options+ analysis](docs/windows-optionsplus-analysis.md) | MX4 interface and agent protocols, haptics, force sensing and remaining gaps |
| [Changelog](CHANGELOG.md) | User-visible changes and release history |

## Contributing

Issues and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a PR, and use [GitHub Issues](https://github.com/Dijo-404/mx4-linux/issues) for bugs and feature requests.

## Security

Follow the private contact guidance in [SECURITY.md](SECURITY.md) before sharing sensitive details. Please do not post vulnerabilities or credentials in public issues.

## License

Released under [GPL-3.0-or-later](LICENSE). Parts of the mouse protocol follow Solaar, which is GPL-2.0-or-later. Releases include gtk4-layer-shell (MIT), JetBrains Mono (OFL) and the licences of all compiled crates in `licenses/` and `fonts/`; the optional wtype helper is MIT.

## Acknowledgements

- [Solaar](https://github.com/pwr-Solaar/Solaar) for its HID++ research and MX Master 4 feature definitions, which the protocol code follows.
- [wtype](https://github.com/atx/wtype) for native Wayland keyboard input.
- [gtk4-layer-shell](https://github.com/wmww/gtk4-layer-shell) and [Niri](https://github.com/YaLTeR/niri) for the overlay and desktop APIs.

MX4 Linux is an independent project and is not affiliated with or endorsed by Logitech. MX Master and Logitech are trademarks of Logitech.

<br/>

<div align="center">
  <sub>Built by <a href="https://github.com/Dijo-404">Dijo-404</a> · <a href="#readme-top">Back to top</a></sub>
</div>

# Installation

MX4 Linux supports a one-command installer, source installation and a self-contained npm package that launches the native Python/GTK application. Version 0.2.0 is the first GitHub release; its page carries the Python wheel, source archive, npm archive and `SHA256SUMS`. Nothing is published to PyPI or the npm registry. The validated environment is Arch Linux with Python 3.14, GTK 4.24, Libadwaita 1.10 and Niri / Wayland. Other distributions need equivalent packages and remain unverified.

## One-command install

```bash
curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash -s -- --deps --autostart
```

`install.sh` clones the latest release tag (`vX.Y.Z`, never a pre-release) into `${XDG_DATA_HOME:-~/.local/share}/mx4-linux/app`, runs `scripts/setup.sh`, installs the device access rule when it differs from the installed one, installs the launcher and links `~/.local/bin/mx4-linux`. Options: `--deps` installs missing system packages with pacman, apt or dnf after asking on the terminal; `--autostart` adds the login service; `--no-access-rule` skips the udev rule; `--ref REF` picks a tag or branch; `--dir PATH` picks another location. Run it again to update; it refuses to update a checkout with local changes, and it starts the login service again when login autostart is enabled. Run `./install.sh` inside a checkout to install that checkout instead.

The `./scripts/...` commands on this page run from that install folder, or from your own checkout.

## System dependencies

The GUI requires Python 3.11+, Python GObject, GTK 4.12+, Libadwaita 1.4+, Fontconfig and JetBrains Mono. Install native libraries through your distribution so the GObject typelib and shared libraries match. Setup installs the bundled fonts automatically when needed. Typical base packages are:

```bash
# Arch Linux
sudo pacman -S git python python-gobject python-cairo gtk4 libadwaita python-pip python-evdev python-dbus fontconfig gtk4-layer-shell wtype

# Debian / Ubuntu; check that your release meets the GTK and Libadwaita minimums
sudo apt install git python3-venv python3-pip python3-gi python3-gi-cairo gir1.2-gtk-4.0 gir1.2-adw-1 python3-evdev python3-dbus fontconfig

# Fedora
sudo dnf install git python3 python3-gobject python3-cairo gtk4 libadwaita python3-pip python3-evdev python3-dbus fontconfig
```

Solaar needs python-evdev and dbus-python. PyPI only offers source builds of both, so without the distribution packages setup must compile them, which needs a C compiler, Python headers and the D-Bus development files.

For the Actions Ring overlay, install the system `gtk4-layer-shell` library and its `Gtk4LayerShell-1.0` typelib. Package names vary by distribution. If the library or compositor support is unavailable, the ring can fall back to a normal window.

Desktop integration targets Niri on Wayland. Native shortcuts and Unicode text use `wtype`. A distribution-provided wtype works; otherwise setup attempts to build the pinned helper locally when `WAYLAND_DISPLAY` is set and no system wtype is found.

The local helper build needs `curl`, `sha256sum`, `tar`, Meson, Ninja, `pkg-config`, a C compiler, `wayland-scanner`, and the Wayland client/cursor and xkbcommon development files. Missing helper build tools do not prevent the Python application from installing; setup prints a diagnostic. No sudo is used for this build.

Shortcuts with Super, media, volume, brightness or Print keys, and Alt+Tab, Alt+Grave or Alt+F4, use python-evdev and `/dev/uinput` even when wtype is installed, because Niri does not apply its key bindings to wtype input. Without wtype, all shortcuts use `/dev/uinput`. Text actions instead call `wl-copy` from `wl-clipboard` and paste with Ctrl+V, replacing the clipboard contents. Niri actions still require Niri.

## Interface font

The interface uses [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), a free alternative to Berkeley Mono. Regular and bold font files and the SIL Open Font License 1.1 are bundled in `src/mx4_linux/assets/fonts/`; no paid font, account, external font download or license purchase is required.

Both setup paths check that Fontconfig exposes the actual JetBrains Mono family in upright regular and bold weights. If either is missing, they verify and install the bundled fonts and their license into `$XDG_DATA_HOME/fonts/mx4-linux-jetbrains-mono/` (default `~/.local/share/fonts/mx4-linux-jetbrains-mono/`) and refresh the user fonts cache, including discovery of the new subdirectory. Setup uses no sudo and leaves other font files untouched. A failed prerequisite check does not disable a previously working installation.

To check or install the font independently:

```bash
./scripts/setup-font.sh --check  # Read-only; reports missing fonts
./scripts/setup-font.sh          # Install bundled fonts only if needed
```

Restart an already open application after installing the fonts. An existing launch remains available with a fallback font while the prerequisite is being resolved.

## Source setup

```bash
git clone https://github.com/Dijo-404/mx4-linux.git
cd mx4-linux
./scripts/setup.sh
.venv/bin/mx4-linux --version
.venv/bin/mx4-linux doctor --json
```

`setup.sh` verifies or installs JetBrains Mono, then creates `.venv` with `--system-site-packages` so the application can use the distribution's GObject bindings. It installs the editable application, test/lint/build tools and Solaar 1.1.20. Setup uses the environment's pip, so the distribution's Python packages are reused instead of compiled. An environment that an older setup built with `uv` keeps its own compiled copies until you delete `.venv` and run setup again. To select a different compatible interpreter, run `PYTHON=python3.11 ./scripts/setup.sh` with that interpreter's matching system bindings installed.

The optional `scripts/setup-wtype.sh` downloads commit `d71be3a7b3f93b534a2823fd68cabd7ac2a02359` from wtype 0.4, verifies its source checksum and installs the built executable, MIT license and man page inside `.venv`. Download/source/build files stay under `.tools`. An existing local helper is reused only when its stored executable checksum matches.

To build the helper separately:

```bash
./scripts/setup-wtype.sh
```

After creating a virtual environment with system site packages, `python -m pip install .` installs the application and its runtime dependencies. For an editable checkout with lint/build/test tools, use `python -m pip install -e '.[test,dev]'`. Dependencies and optional development tools are declared in `pyproject.toml`.

## npm package

Install the system dependencies above and Node.js 22 or later. In a source checkout:

```bash
npm ci --ignore-scripts
npm run setup
npm start -- gui --demo
```

Build and install an archive to launch independently of the checkout:

```bash
npm install --global --prefix "$HOME/.local" "./$(npm pack --silent)"
~/.local/bin/mx4-linux setup
~/.local/bin/mx4-linux
```

The archive includes the Python application, icon, access-rule installers and documentation. npm installation runs no scripts and installs no Node dependencies. Add `~/.local/bin` to your `PATH` if you want to invoke `mx4-linux` without its full path.

`mx4-linux setup` verifies or installs JetBrains Mono, checks Python 3.11+, GTK 4.12+, Libadwaita 1.4+ and Python GObject, creates a virtual environment with system site packages, and installs the application and Solaar using pip. The Python runtime is written to `$XDG_DATA_HOME/mx4-linux/runtime/VERSION/` (default `~/.local/share/mx4-linux/runtime/VERSION/`); setup does not need sudo or change device permissions. `PYTHON=/usr/bin/python3 mx4-linux setup` selects the system interpreter whose GObject bindings match the installed libraries. Install system `wtype` separately for keyboard/text actions; npm setup does not build it automatically. The optional `mx4-pointer` helper for pointer steps is built only from a source checkout, with `scripts/setup-pointer.sh`; put it on `PATH` to use it with the npm package.

The launcher first honors `MX4_LINUX_PYTHON=/path/to/environment/bin/python`, then a completed per-user runtime, then a checkout's `.venv`. It always loads the source shipped with the selected npm package. Arguments after `npm start --` reach the native CLI unchanged; for example, `npm start -- doctor --json`. Only `setup` is handled by the launcher.

Rerun setup after a Python upgrade or package update. Updating a global package replaces its bundled source; configuration is stored separately. If setup was interrupted, the environment is not considered ready until setup succeeds. The packaged access-rule installers can be found under `$(npm root --global --prefix "$HOME/.local")/mx4-linux/scripts/`; inspect `--dry-run` before installing rules.

To remove a package installed with the prefix above:

```bash
npm uninstall --global --prefix "$HOME/.local" mx4-linux
rm -rf -- "${XDG_DATA_HOME:-$HOME/.local/share}/mx4-linux/runtime"
```

This leaves saved actions/profiles and any explicitly installed desktop launcher or udev rules. Remove them separately using the instructions below.

## Device access

The application needs read/write access to the relevant `/dev/hidraw*` interfaces after every boot. Install the project rule; `setup.sh` warns and `mx4-linux doctor` reports when it is missing. A distribution Solaar package also grants access, but it starts Solaar at login, which competes for the same buttons. Preview and install the rule:

```bash
./scripts/install-udev-rule.sh --dry-run
./scripts/install-udev-rule.sh
```

The dry run does not invoke sudo or change files. The real installation uses sudo to copy `data/70-mx4-linux.rules` to `/etc/udev/rules.d/70-mx4-linux.rules`, reload udev rules and trigger settled change events only for matching connected hidraw interfaces.

The rule grants the active local desktop user access through `uaccess`. It matches Logitech Bolt USB `046d:c548` and MX Master 4 Bluetooth regular/business models `b042` / `b048`. It does not grant world access or `/dev/uinput` access. Bluetooth matching is implemented, but a live Bluetooth connection has not been validated.

Wake the mouse and click **Check again** or **Refresh**. The GUI also monitors attachment and permission changes. Run the application as your regular user.

## Optional virtual keyboard access

Text and in-application shortcuts such as Ctrl+C go through wtype and need no extra privileged setup. Desktop-level shortcuts need `/dev/uinput` even with wtype: Super, media, volume, brightness and Print keys, Alt+Tab, Alt+Grave and Alt+F4. A Niri or **Run command** step avoids this; see [Create a Smart Action](desktop-features.md#create-a-smart-action). To allow these shortcuts, or to use shortcuts without wtype:

```bash
./scripts/install-input-access.sh --dry-run
./scripts/install-input-access.sh
```

The installer loads `uinput`, installs `/etc/udev/rules.d/71-mx4-input.rules`, reloads the rules and triggers `/sys/class/misc/uinput`. The rule grants the active local desktop user access to this virtual-input interface. It is separate from mouse access and affects the shared `/dev/uinput` interface, not only MX4 devices.

## Desktop launcher

```bash
./scripts/install-desktop.sh
```

This writes `$XDG_DATA_HOME/applications/io.github.mx4linux.Control.desktop`, defaulting to `~/.local/share/applications/`, and installs the application SVG under `$XDG_DATA_HOME/icons/hicolor/scalable/apps/`. It refreshes an existing icon cache when `gtk-update-icon-cache` is available. The launcher points directly to this checkout's `.venv/bin/mx4-linux`. Keep the checkout in place, or rerun the script after moving it. The script overwrites its named launcher and icon without backups.

Login autostart is opt-in:

```bash
./scripts/install-desktop.sh --autostart
./scripts/install-desktop.sh --remove-autostart
```

`--autostart` also writes the systemd user unit `$XDG_CONFIG_HOME/systemd/user/mx4-linux.service`, which runs `mx4-linux gui --background` with the graphical session, restarts it after a failure, and enables it with `systemctl --user enable --now`. MX4 Linux then resumes integration you enabled before the reboot. It needs a session that starts `graphical-session.target` and imports `WAYLAND_DISPLAY`, such as `niri-session` or `niri.service`; with plain `niri`, use `spawn-at-startup` instead. The project path must not contain quotes or backslashes. If MX4 Linux is already running when you enable autostart, the service takes over from the next login; quit the running instance to hand over sooner. Stopping the service does not close applications that Smart Actions opened.

## Updating

Choose **Quit MX4 Linux** from the application menu before updating. After a one-command install, run the install command again. If login autostart is enabled, the installer starts the service again. In a manual checkout:

```bash
git pull --ff-only
./install.sh          # or ./scripts/setup.sh for the Python environment only
```

After a Python minor-version upgrade, `./scripts/setup.sh` detects the stale `.venv` and recreates it with the current interpreter and GObject bindings.

Profiles and desktop configuration are stored separately and survive environment recreation. If you change rule files, rerun the corresponding access installer to replace the installed copy.

## Uninstalling

Choose **Quit MX4 Linux** from the application menu first so an active listener can restore the mouse's previous reporting state. From the project directory, remove the optional autostart unit, generated environments and the launcher:

```bash
./scripts/install-desktop.sh --remove-autostart
rm -rf -- .venv .tools
rm -f -- "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.mx4linux.Control.desktop"
rm -f -- "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg"
rm -f -- ~/.local/bin/mx4-linux
rm -rf -- "${XDG_DATA_HOME:-$HOME/.local/share}/fonts/mx4-linux-jetbrains-mono" && fc-cache -f
```

After a one-command install the project directory is `${XDG_DATA_HOME:-~/.local/share}/mx4-linux/app` (or your `--dir`); delete it last.

To also discard saved routines, hardware profiles, remembered mouse settings and the saved integration choice:

```bash
rm -rf -- "${XDG_CONFIG_HOME:-$HOME/.config}/mx4-linux"
rm -rf -- "${XDG_STATE_HOME:-$HOME/.local/state}/mx4-linux"
```

If you installed the project-specific system rules, remove those copies and reload udev:

```bash
sudo rm -f -- /etc/udev/rules.d/70-mx4-linux.rules /etc/udev/rules.d/71-mx4-input.rules
sudo udevadm control --reload-rules
```

Reloading rules does not revoke ACLs already applied to connected devices. Reconnect the receiver/mouse or end the local login session to let access be reassessed. The optional installer does not configure persistent module loading; leaving the already loaded `uinput` module alone avoids disrupting other applications.

These removal steps do not undo hardware settings already written to the mouse or stop applications launched by routines. There is no complete original-settings backup or factory-reset command. Remove the source checkout separately when you no longer need it.

## Troubleshooting

- **Missing GTK / Adwaita imports:** install the system packages and recreate `.venv` with that system Python. A pip-only PyGObject installation is not the documented setup path.
- **Missing interface font:** install the `fontconfig` package and run `scripts/setup-font.sh`; use `--check` to verify the family without changing files. For a global npm install, rerun `mx4-linux setup`.
- **Mouse absent:** wake it, inspect `doctor --json`, verify access, and refresh. A receiver's presence alone does not establish an online MX Master 4.
- **Intermittent discovery or writes:** quit other mouse configuration tools fully. Solaar keeps running from its tray icon and starts at login from `/etc/xdg/autostart/solaar.desktop`; `doctor` warns while it runs. Device operations can wait up to 90 seconds before reporting a timeout.
- **Helper build failure:** install system wtype, or install the missing build tools printed by `setup-wtype.sh` and rerun it.
- **npm says setup is required or Python cannot start:** run `mx4-linux setup` again with the current system Python. An npm installation alone does not create the native runtime.
- **Nothing works after a reboot:** run `doctor`. Install the access rule it reports missing, and install login autostart with `./scripts/install-desktop.sh --autostart`.
- **Settings reset after reconnect:** hardware profiles apply manually. Remembered settings are written back when the app starts or the same mouse reconnects while the app is running, even if mouse integration is disabled. Turn off **Remember settings for this mouse** to stop this.

See [recorded validation](validation.md) for tested behavior and remaining physical checks.

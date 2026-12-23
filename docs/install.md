# Installation

Each GitHub release carries one archive, `mx4-linux-VERSION-x86_64-linux.tar.gz`, and its `SHA256SUMS`. It is built on Ubuntu 24.04 and runs on x86-64 systems with glibc 2.39, GTK 4.12 and Libadwaita 1.5 or later: current Arch Linux and Fedora, and Ubuntu 24.04 and later. The validated desktop is Arch Linux with Niri / Wayland; the others are checked only as far as [validation](validation.md) says.

## One-command install

> [!IMPORTANT]
> 0.3 is not released yet, so the command below stops without changing anything. Install 0.2.1 with `curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/v0.2.1/install.sh | bash -s -- --ref v0.2.1 --deps --autostart`, or add `--ref main` to the command below to build 0.3 from source.

```bash
curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash -s -- --deps --autostart
```

`install.sh` downloads the archive of the latest release (never a pre-release), compares it with `SHA256SUMS`, and starts the program once to see that it runs on this computer. Only then it changes anything: it stops the login service, installs the device access rule if it differs from the installed one, replaces `${XDG_DATA_HOME:-~/.local/share}/mx4-linux/app`, links `~/.local/bin/mx4-linux`, and installs the launcher, icon and missing font. The login service starts again at the end, also after an error.

| Option | Effect |
| :--- | :--- |
| `--deps` | Install missing system packages with pacman, apt or dnf after asking on the terminal. |
| `--autostart` | Add the login service. |
| `--no-access-rule` | Skip the udev rule. |
| `--ref REF` | Install a release tag, or build a branch from source. Computers other than x86-64 always build from source. |
| `--dir PATH` | Install to another folder. |

The checksum protects against a damaged download. It comes from the same release page, so it does not prove who made the release.

You can also download the archive yourself:

```bash
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf mx4-linux-VERSION-x86_64-linux.tar.gz
./mx4-linux-VERSION-x86_64-linux/install.sh
```

## Coming from 0.2

Run the same command. The installer stops the 0.2 login service and replaces it, removes the 0.2 install folder with its Python environment, and points the launcher and the `mx4-linux` command to the new program. A wtype helper that 0.2 built is kept. Desktop configuration, profiles, remembered settings and the integration choice keep their files and formats. It refuses to continue while an MX4 Linux window that was not started by the service is still running, and when the old folder has local changes or commits.

- **0.2 from a checkout:** run `./install.sh` in the updated checkout. Afterwards you can delete `.venv` and `.tools` there.
- **0.2 from npm:** remove it first with `npm uninstall --global --prefix "$HOME/.local" mx4-linux` and `rm -rf -- "${XDG_DATA_HOME:-$HOME/.local/share}/mx4-linux/runtime"`. There is no npm package any more.

To go back to 0.2.1, which reads the same files:

```bash
rm -rf -- "${XDG_DATA_HOME:-$HOME/.local/share}/mx4-linux/app" ~/.local/bin/mx4-linux
curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/v0.2.1/install.sh | bash -s -- --ref v0.2.1 --deps --autostart
```

## System dependencies

```bash
# Arch Linux
sudo pacman -S gtk4 libadwaita fontconfig wtype

# Ubuntu 24.04 and later
sudo apt install libgtk-4-1 libadwaita-1-0 fontconfig wtype

# Fedora
sudo dnf install gtk4 libadwaita fontconfig wtype
```

The release brings its own `gtk4-layer-shell`, which Ubuntu 24.04 does not package. If the compositor does not support layer-shell, the ring falls back to a normal window.

Desktop integration targets Niri on Wayland. Native shortcuts and Unicode text use `wtype`. If your distribution has no package of it, `mx4-linux setup wtype` builds commit `d71be3a7b3f93b534a2823fd68cabd7ac2a02359` of wtype 0.4 from a checksum-verified download and puts it next to the program. It needs `curl`, Meson, Ninja, `pkg-config`, a C compiler, `wayland-scanner`, and the Wayland client/cursor and xkbcommon development files.

Shortcuts with Super, media, volume, brightness or Print keys, and Alt+Tab, Alt+Grave or Alt+F4, use `/dev/uinput` even when wtype is installed, because Niri does not apply its key bindings to wtype input. Without wtype, all shortcuts use `/dev/uinput`. Text actions instead call `wl-copy` from `wl-clipboard` and paste with Ctrl+V, replacing the clipboard contents. Clipboard steps always need `wl-clipboard`. Niri actions still require Niri. Pointer steps need no helper.

## Building from source

```bash
# Arch Linux
sudo pacman -S git base-devel rust gtk4 libadwaita gtk4-layer-shell

# Fedora
sudo dnf install git gcc pkgconf-pkg-config cargo gtk4-devel libadwaita-devel gtk4-layer-shell-devel

# Ubuntu 26.04
sudo apt install git build-essential pkg-config cargo libgtk-4-dev libadwaita-1-dev libgtk4-layer-shell-dev
```

Rust 1.92 or later is required. On Ubuntu 24.04, whose Rust is older and which has no gtk4-layer-shell, install Rust with [rustup](https://rustup.rs), then run this in the checkout. The last command builds a pinned gtk4-layer-shell and installs it to `/usr/local` with `sudo`:

```bash
sudo apt install git build-essential pkg-config curl libgtk-4-dev libadwaita-1-dev libwayland-dev meson ninja-build wayland-protocols
cargo xtask layer-shell
```

```bash
git clone https://github.com/Dijo-404/mx4-linux.git
cd mx4-linux
./install.sh                          # build this checkout and install it
cargo run --release -- gui --demo     # or only try it
```

`install.sh` in a checkout takes the same options, except `--ref`. It compiles with `cargo xtask package` and installs the result to the same folder as a release; the checkout is not needed afterwards. A checkout build uses the system's gtk4-layer-shell.

## Interface font

The interface uses [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), a free alternative to Berkeley Mono. If Fontconfig does not find its upright regular and bold weights, the installer copies the bundled fonts and their SIL Open Font License 1.1 to `$XDG_DATA_HOME/fonts/mx4-linux-jetbrains-mono/` (default `~/.local/share/fonts/`). Other fonts are not touched. Restart an open window after installing the font; until then it uses a fallback font.

## Device access

The application needs read/write access to the relevant `/dev/hidraw*` interfaces after every boot. The installer adds a udev rule for this, and `mx4-linux doctor` reports when it is missing. A distribution Solaar package also grants access, but it starts Solaar at login, which competes for the same buttons. To preview and install only the rule:

```bash
mx4-linux setup mouse-access --dry-run
mx4-linux setup mouse-access
```

The dry run prints the rule and the commands, and does not invoke sudo or change files. The real installation starts the same command through sudo. It writes the rule, which is part of the program, to `/etc/udev/rules.d/70-mx4-linux.rules`, reloads udev rules and triggers settled change events only for matching connected hidraw interfaces. It does nothing, and asks for no password, if this rule is installed and the connected interfaces are accessible.

The rule grants the active local desktop user access through `uaccess`. It matches Logitech Bolt USB `046d:c548` and MX Master 4 Bluetooth regular/business models `b042` / `b048`. It does not grant world access or `/dev/uinput` access. Bluetooth matching is implemented, but a live Bluetooth connection has not been validated.

Wake the mouse and click **Check again** or the refresh button in the header. The GUI also monitors attachment and permission changes. Run the application as your regular user.

## Optional virtual keyboard access

Text and in-application shortcuts such as Ctrl+C go through wtype and need no extra privileged setup. Desktop-level shortcuts need `/dev/uinput` even with wtype: Super, media, volume, brightness and Print keys, Alt+Tab, Alt+Grave and Alt+F4. A Niri or **Run command** step avoids this; see [Create a Smart Action](desktop-features.md#create-a-smart-action). While access is missing, the **Actions Ring** page shows this command under **Allow system keys**, and the one for wtype under **Allow typing**. To allow these shortcuts, or to use shortcuts without wtype:

```bash
mx4-linux setup keyboard-access --dry-run
mx4-linux setup keyboard-access
```

The command loads `uinput`, installs `/etc/udev/rules.d/71-mx4-input.rules`, reloads the rules and triggers `/sys/class/misc/uinput`. The rule grants the active local desktop user access to this virtual-input interface. It is separate from mouse access and affects the shared `/dev/uinput` interface, not only MX4 devices.

## Launcher and login service

The installer writes `$XDG_DATA_HOME/applications/io.github.mx4linux.Control.desktop`, defaulting to `~/.local/share/applications/`, and the application icon. Both point to the install folder. They are overwritten without backups.

Login autostart is opt-in. Pass `--autostart` to `install.sh`, or change it later:

```bash
mx4-linux setup desktop --autostart
mx4-linux setup desktop --remove-autostart
```

`--autostart` writes the systemd user unit `$XDG_CONFIG_HOME/systemd/user/mx4-linux.service`, which runs `mx4-linux gui --background` with the graphical session and restarts it after a failure. This one service holds both processes of MX4 Linux. It resumes integration you enabled before the reboot. It needs a session that starts `graphical-session.target` and imports `WAYLAND_DISPLAY` and `NIRI_SOCKET`, such as `niri-session` or `niri.service`; with plain `niri`, use `spawn-at-startup` instead. The install path must not contain quotes or backslashes. If MX4 Linux is already running when you enable autostart, the service takes over from the next login; quit the running instance to hand over sooner. Stopping the service does not close applications that Smart Actions opened.

## Updating

Choose **Quit MX4 Linux** from the main menu (`F10`) if you started it yourself, then run the install command again, or `git pull --ff-only && ./install.sh` in a checkout. An update keeps profiles and desktop configuration, and the udev rule is only installed again when it changed or a connected mouse is not accessible.

If you built 0.3 from `main` before `mx4-linux setup` existed, its install folder contains `scripts/`. Update it with the install command or from a checkout, not with the `install.sh` in that folder, which stops halfway.

## Uninstalling

Choose **Quit MX4 Linux** from the main menu (`F10`) first, so that it can restore the mouse's previous reporting state. Then remove the login service, the program and the launcher:

```bash
data="${XDG_DATA_HOME:-$HOME/.local/share}"
"$data/mx4-linux/app/bin/mx4-linux" setup desktop --remove-autostart
rm -f -- ~/.local/bin/mx4-linux
rm -f -- "$data/applications/io.github.mx4linux.Control.desktop"
rm -f -- "$data/icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg"
rm -rf -- "$data/fonts/mx4-linux-jetbrains-mono" && fc-cache -f
rm -rf -- "$data/mx4-linux/app"
```

If you installed with `--dir`, use that folder instead of `$data/mx4-linux/app`. To also discard saved routines, hardware profiles, remembered mouse settings and the saved integration choice:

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

These removal steps do not undo hardware settings already written to the mouse or stop applications launched by routines. There is no complete original-settings backup or factory-reset command.

## Troubleshooting

- **"error while loading shared libraries", "GLIBC_... not found" or "undefined symbol":** a library is missing or older than required. Install the packages above; a system older than Ubuntu 24.04 cannot run the release.
- **Mouse absent:** wake it, inspect `doctor --json`, verify access, and refresh. A receiver's presence alone does not establish an online MX Master 4.
- **Intermittent discovery or writes:** quit other mouse configuration tools fully. Solaar keeps running from its tray icon and starts at login from `/etc/xdg/autostart/solaar.desktop`; `doctor` warns while it runs. Device operations can wait up to 90 seconds before reporting a timeout.
- **A new version was installed but the old window appears:** an old instance is still running, and a second start only shows its window. Quit it, or restart the service with `systemctl --user restart mx4-linux.service`.
- **Nothing works after a reboot:** run `doctor`. Install the access rule it reports missing, and add login autostart with `mx4-linux setup desktop --autostart`.
- **Settings reset after reconnect:** hardware profiles apply manually. Remembered settings are written back when the app starts or the same mouse reconnects while the app is running, even if mouse integration is disabled. Turn off **Remember settings for this mouse** to stop this.

See [recorded validation](validation.md) for tested behavior and remaining physical checks.

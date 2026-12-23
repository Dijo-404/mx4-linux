# Actions Ring and Smart Actions

These features are Linux implementations using the MX4's HID++ event stream and the local desktop. They do not execute Logitech's Windows/macOS application or connect to Options+ services. The supported desktop for this version is Niri on Wayland. Flow is intentionally deferred for a later Linux, Windows and macOS implementation.

## Use the ring

1. Open MX4 Linux and wait for your mouse settings to load.
2. On **Home**, click **Enable** beside **Mouse integration**.
3. Press the haptic panel once. The ring stays open while you move the pointer and click an action; releasing the panel does not select anything.
4. On the **Actions Ring** page, click **Edit ring** to change the ring positions and button shortcuts, or **Edit routines** to create Smart Actions. Opening the editor keeps mouse integration enabled, and **Save changes** updates the active assignments.

To assign an installed app directly, click **Edit ring**, choose **Add application**, choose the position under **Replace the action at**, search for and select the app, then **Save changes**. The ring and the diagram show the logo from the app's desktop entry. **Choose a program file** adds a program without a desktop entry, such as an AppImage; it must be allowed to run. **Logo in the ring** in Smart Actions replaces the logo or symbol of any routine with a picture of yours, and **Reset** brings the original back. If the picture is moved or deleted, the original is shown. The app opens only when you run that ring action. **Open application** is also available as a Smart Actions template and step.

The eight circular icon buttons run clockwise from the top. A white label appears on the outward side of the hovered or keyboard-selected button. The center dot closes the ring; it is red while releasing or clicking would choose nothing. The instruction bar below the ring is removed. Pointer clicks target the visible circles, so the gaps do not execute actions. A right click outside the action circles, or on the center dot, closes the ring without choosing anything; a right click on a circle does nothing. Keys **1–8** select them; arrow keys move the selection, Enter confirms, and Escape returns from a group or closes the ring. A second panel press cancels an open ring. **Try the ring** uses the same interface but shows the chosen steps under **Mouse integration** on Home without executing them or playing feedback. The faces burst out of the center when the ring opens and collapse back into it after you choose or cancel; the hovered face turns dark, and the circular hit areas never move. Motion follows the desktop animation preference and stops when the ring settles or closes; the chosen action never waits for the collapse.

In the editor's **Actions Ring** tab, the live diagram shows the assignments with their labels. Click a diagram button to focus its assignment. Expand **Action groups** to choose up to six different existing routines for a position. Hovering or choosing that position fans its routines out along an outer arc beside it; it does not run the parent routine. Select a child with the pointer, arrows and Enter, or keys **1–6**. The center dot always cancels. Old configurations remain valid, and groups are optional.

![Actions Ring with an open group: four actions on an outer arc, Paste selected](assets/actions-ring-groups.png)

On supported Wayland desktops, the ring opens at the current pointer on its monitor, centered on the pointer and shifted only as far as needed near screen edges to keep the action circles visible. Groups opened near an edge turn their arc inward. If the compositor cannot provide a pointer location within 100 ms, it opens centered. It captures the original application before opening and restores that focus before executing an action. A vanished target stops the action. Shortcuts and text triggered while an MX4 configuration window is focused are refused; use the panel from the application you want to control.

Closing the settings window keeps enabled mouse integration running in the background by default. Reopening MX4 Linux presents the same window and controller. To change this, turn off **Keep mouse integration on when the window closes** in **App settings**. **Disable** stops integration; **Quit** (Ctrl+Q) exits the application and restores the selected controls' previous diversion/raw-motion flags. Closing a window with integration disabled still exits normally.

MX4 Linux remembers an explicit **Enable** or **Disable** in `$XDG_STATE_HOME/mx4-linux/integration.json`, keyed by the mouse's stable unit ID. Quit, logout and `SIGTERM` restore the previous reporting flags but keep that choice. Cancelling a reconnect, or another tool taking over button reporting, records Disable. On the next start, MX4 Linux waits for the same mouse and resumes integration, retrying while the receiver, mouse or device access is not ready yet. `mx4-linux gui --background` starts without showing the window; `mx4-linux setup desktop --autostart` runs it at login through a systemd user unit. Launching MX4 Linux again shows the running window; a repeated `--background` launch keeps it hidden.

Integration never diverts primary left/right click or scrolling. On unplug or cancellation, synthetic release events cancel the ring instead of committing its selection. Settings, haptic commands and event reads share one handle in the device process; its HID++ software ID keeps its replies apart from those of Solaar.

Enabled integration automatically recovers when the same mouse reconnects, including when unplugging prevented immediate reporting cleanup. Recovery verifies the mouse identity and restores its previous reporting before restarting integration. Retries continue with a delay capped at 30 seconds until you disable integration or quit, and a new hidraw device retries at once. A mouse that sleeps on its receiver keeps its listener: when it wakes, or when firmware resets temporary button reporting, integration re-applies it within a few seconds instead of reporting an ownership conflict. An ownership conflict still requires explicit recovery or Enable. **Switch** on the Easy-Switch page gives the buttons back before the mouse leaves and keeps integration enabled, so it starts again when the mouse returns. The legacy `resume_integration` configuration field remains accepted but no longer gates recovery of already-enabled integration.

An application with an active assignment profile has its own ring and buttons. Choose it under **Buttons for** on the **Buttons** page, then change its buttons there or click the pencil button to edit its ring. The editor shows which application it changes. **Edit ring** on the **Actions Ring** page edits the ring of all other applications. Creating such a profile needs an [import](configuration.md#application-assignments-and-ring-trigger).

Default assignments are Overview, Screenshot, Terminal, Next workspace, Paste, Copy, Undo and Previous workspace. Niri commands use its public IPC. Other compositor support requires adapters; on unsupported layer-shell desktops the ring can appear as a normal window, and Niri actions will report an error.

## Create a Smart Action

Open **Smart Actions** from Home, or click **Edit routines** on the **Actions Ring** page. Choose an existing routine or create one from a shortcut, launch, text or multiple-step template. Give it a name, expand a step to edit its fields, and use **Add step** plus the move/remove controls to build the sequence. **Edit steps as JSON** exposes the same data for advanced editing; **Advanced routine settings** contains the action ID. An optional application condition requires an exact match with the focused Niri `app_id`. Use `niri msg --json focused-window` to inspect that ID. Editing and saving do not execute the routine.

![Live preview of the ring in the editor, with the Clipboard group selected](assets/action-editor-ring.png)

Example steps:

```json
[
  {"type": "shortcut", "keys": ["CTRL", "C"]},
  {"type": "delay", "milliseconds": 150},
  {"type": "command", "argv": ["kitty"]},
  {"type": "delay", "milliseconds": 700},
  {"type": "text", "text": "Hello from MX4 Linux"}
]
```

The example copies from the original application, launches a terminal, waits for it to focus, and types text. Launch steps return after starting the application; a delay may be needed before interacting with a newly launched window. Niri steps use `{"type":"niri","action":"toggle-overview","args":[]}`. Commands are explicit argument arrays and are never implicitly passed through a shell.

The whole document is validated before **Save changes** or execution. Each routine may have up to 64 steps and 60 seconds of total configured delay; execution is bounded to two minutes. If a step has a mistake, the editor names the step and marks its row. **Stop routine** on the **Actions Ring** page stops subsequent steps. Held shortcut keys are released on cancellation/errors. A running routine rejects repeated triggers rather than building an unbounded queue.

The native Wayland keyboard backend uses [wtype](https://github.com/atx/wtype), pinned to release 0.4 / commit `d71be3a7b3f93b534a2823fd68cabd7ac2a02359` in `mx4-linux setup wtype`. It supports common modifiers, letters, digits, function keys and navigation keys. Unicode text uses the virtual-keyboard protocol and preserves the clipboard. Niri does not apply its key bindings to wtype input, so shortcuts with Super, media, volume, brightness or Print keys, Alt+Tab, Alt+Grave and Alt+F4 use `/dev/uinput` even when wtype is installed, as do key codes wtype does not support. `mx4-linux setup keyboard-access` grants active-seat access to it; without that access these shortcuts report an error. While wtype or this access is missing, the **Actions Ring** page shows **Allow typing** or **Allow system keys** with the command to copy. A Niri or **Run command** step does the same job without it, for example `wpctl set-volume --limit 1.0 @DEFAULT_AUDIO_SINK@ 5%+`, `playerctl play-pause` or `brightnessctl --class=backlight set +5%`, if that tool is installed. Other shortcuts and text need no extra privileged setup. A failed native key injection is not replayed through a second backend.

Configuration is stored privately in `$XDG_CONFIG_HOME/mx4-linux/desktop.json`, normally `~/.config/mx4-linux/desktop.json`. Editing one routine preserves unfinished drafts in the editor until saved or explicitly discarded. Renaming an action updates ring/button references; deleting one puts another routine at its ring positions and removes its button shortcuts and group entries when you save.

## CLI and desktop shortcuts

```sh
mx4-linux ring
mx4-linux ring --preview
mx4-linux actions list
mx4-linux actions show copy
mx4-linux actions run copy --dry-run
mx4-linux actions show > desktop.json
mx4-linux actions validate desktop.json
mx4-linux actions import desktop.json
```

`actions run ID` executes the routine; `--dry-run` performs no command, input or focus query. `ring` prints the reason and returns 1 if the ring cannot open because the configuration cannot be read. The ring CLI works without enabling mouse diversion and can be assigned to a Niri key binding, for example:

```kdl
Mod+R { spawn "/home/you/.local/bin/mx4-linux" "ring"; }
```

No compositor configuration is modified, and login autostart is added only by `--autostart`. If importing config through the CLI while the GUI is running, disable and re-enable mouse integration to apply new hardware button assignments.

## Verification and remaining interactive checks

With version 0.2, the physical MX Master 4 reached listener-ready with haptic-panel diversion and raw XY enabled, then stopped with the exact original reporting flags and mapping restored. [Hardware smoke record](https://github.com/Dijo-404/mx4-linux/blob/main/evidence/desktop-hardware-smoke.json). The GTK ring was opened and selected in preview mode, and native Ctrl+A / Unicode text insertion was tested against an isolated GTK entry. Version 0.3 passed its first checks on a real mouse over Bolt. Tests cover malformed packets, disconnect/cancellation, temporary flag restoration, focus checks, macro execution and session replacement.

No automated check simulates a physical panel press. Interactive confirmation remains for hold/release selection with the real mouse, haptic feedback during selection, and unplug/reconnect while holding. Bluetooth has not been exercised. See [validation notes](validation.md).

Implementation sources: [protocol research](linux-support-research.md), [GTK4 layer-shell API](https://wmww.github.io/gtk4-layer-shell/gtk4-layer-shell-GTK4-Layer-Shell.html), [layer-shell linking requirements](https://github.com/wmww/gtk4-layer-shell/blob/main/linking.md), and [Niri IPC](https://github.com/YaLTeR/niri/wiki/IPC).

# Configuration reference

MX4 Linux separates hardware profiles from desktop actions. Both use `$XDG_CONFIG_HOME/mx4-linux/`, normally `~/.config/mx4-linux/`. The files are created on save, not merely by reading defaults. Saves use a lock file and atomic replacement; no history or backup is maintained.

## Desktop configuration

`desktop.json` holds the ring, routines, button bindings and feedback preference. Edit it in the GUI: open **Actions Ring**, then click **Edit ring** or **Edit routines**. Or export the complete document before changing it:

```bash
mx4-linux actions show > desktop.json
mx4-linux actions validate desktop.json
mx4-linux actions import desktop.json
```

`validate` checks without saving or executing. `import` validates then replaces the saved document. Disable and re-enable mouse integration after importing changed button bindings while the GUI is running. Saving button/ring assignments in the GUI keeps mouse integration running and updates its assignments. Local preferences, including Adapt to the app, reconcile future assignments without stopping an open invocation.

The required top-level fields are `version`, `ring`, `actions`, `button_bindings`, `ring_button` and `haptic_feedback`. Additional fields described below are optional. Unknown fields are rejected. The file and its serialized configuration are limited to 1 MiB.

| Field | Type and limits | Default when no file exists |
| :--- | :--- | :--- |
| `version` | Integer, exactly `1` | `1` |
| `ring` | Exactly eight existing action IDs, clockwise from the top; IDs may repeat | `overview`, `screenshot`, `terminal`, `workspace-next`, `paste`, `copy`, `undo`, `workspace-previous` |
| `ring_groups` | Optional object mapping decimal ring positions `"0"`–`"7"` to 1–6 distinct existing action IDs in display order | Absent; each position runs its assigned action directly |
| `actions` | Object containing 1–128 named routines | Eight built-in routines listed below |
| `button_bindings` | Object mapping supported decimal button IDs to existing action IDs | `{}` |
| `ring_button` | One of `82`, `83`, `86`, `195`, `196`, `416`, or `null` for manual opening only | `416` (haptic panel) |
| `haptic_feedback` | Boolean; turns all ring pulses on or off | `true` |
| `haptic_events` | Optional object with any of `open`, `hover`, `select`, `complete` set to a boolean: which ring events pulse. There is no `open` pulse when the haptic panel opens the ring, because the panel clicks by itself. A `hover` pulse is dropped within 150 ms after any pulse, and a `complete` pulse within 400 ms after the `select` pulse of the same action | Only `hover` is `true` |
| `haptic_waveforms` | Optional object with the same keys set to a waveform number from 0 to 255 that the mouse supports | `0` for each event |
| `haptic_power_save` | Optional boolean: no ring pulses at 10% battery or lower | `false` when omitted |
| `ring_scale` | Optional integer from 75 to 150: ring size in percent | `100` when omitted |
| `ring_motion_gain` | Optional number from 0.1 to 2.0; accepted for existing files but controls nothing | Absent |
| `ring_deadzone` | Optional number from 8 to 80; accepted for existing files but controls nothing | Absent |
| `appearance` | Optional `system`, `light` or `dark` | `dark` when omitted |
| `background` | Optional boolean: closing the window keeps enabled integration running | `true` when omitted |
| `adapt_to_app` | Optional boolean: use exact application assignments when enabled | `true` when omitted |
| `thumb_wheel` | Reserved; only `null` is accepted | Absent |

`button_bindings` cannot assign the selected `ring_button`. Supported IDs are a configuration allowlist; the listener also verifies that the connected device supports each selected control. Primary left/right click and scrolling are excluded from diversion.

The ring trigger opens with a single press and stays open for pointer or keyboard selection. Release never commits an action. A second press closes the ring. Enabled integration automatically recovers the same mouse after disconnecting; Disable or Quit cancels retries. The optional legacy `resume_integration` and `autostart` booleans are accepted for existing files but control nothing; the Enable/Disable choice is remembered separately in `$XDG_STATE_HOME/mx4-linux/integration.json`.

### Application assignments and ring trigger

Optional `assignment_profiles` maps profile IDs to objects with `label`, exact `app_id` (or `"*"` for General), eight-position `ring`, and `button_bindings`. `ring_groups` and `ring_button` are optional in each profile. `active_profiles` maps exact app IDs and/or `"*"` to an existing profile with the same app ID. Up to 64 profiles are allowed; all profiles, including inactive ones, are validated before saving.

A profile without `ring_button` inherits the persisted root trigger. Explicit `null` disables its physical ring trigger, while an allowed integer overrides it. Each profile's ordinary bindings must exclude its effective trigger. With no physical trigger, all six supported controls may have ordinary bindings; `mx4-linux ring` and a desktop shortcut for it still open the ring. An integration session with no trigger or bindings keeps its ownership/recovery checks and makes no new reporting changes.

With `adapt_to_app` enabled (the default), the active exact-app profile wins, then active General, then root assignments. Disabled adaptation uses General/root while retaining the actual focused app and window for action conditions and focus safety. Changing this preference preserves an already-open ring and running routine; future assignments become live after the listener acknowledges its safe control transition.

**Buttons for** on the **Buttons** page lists General and each application with an active profile, and is hidden without one. It edits the selected scope even when adaptation is disabled. The **Action** list of every button offers **Default**, **Show Actions Ring** and the existing actions. Choosing a different trigger releases the old trigger; replacing a trigger with an ordinary action or Default explicitly disables that scope's trigger. Conflicts in any inheriting profile reject the save. The pencil button beside **Buttons for** opens the editor for the ring and buttons of the selected application, and the editor names it. **Edit ring** on the **Actions Ring** page always edits the assignments of the document root, which an active General profile replaces; the editor says so. Routines are shared by all applications.

A **Mouse function** is a setting of the mouse and the same in every application. Choosing one for a button that has an **Action** first waits until the button is given back, then saves **Default** as its action before it writes to the mouse. If the mouse does not confirm the function, the action stays **Default** and the status reports both results.

### Adjusting an action

An action may have an `adjustment` object with nonempty `increase` and `decrease` step arrays, validated with the same limits as its normal `steps`. Scroll over its fully revealed circle to adjust it, or press the primary mouse button on the circle and drag horizontally. Drag capture pins that initial action, including child actions; crossing a gap or another circle does not retarget it. The first detent requires 10 logical pixels of predominantly horizontal motion, followed by 12-pixel detents at every ring size. Small motion preserves a normal click. A recognized drag suppresses the ordinary action on release, including after reversal or a rejected adjustment. One motion callback emits at most 4 steps, and the controller bounds/coalesces pending work. Preview never runs adjustment steps.

### Logos

An action can have an optional `icon`: the name of an icon of the desktop's icon theme, or the full path of a picture. Without it, an action whose first step is `application` shows the logo of that application, and every other action shows a symbol for its first step.

### Action groups

Expand **Action groups** in the **Actions Ring** tab of the editor to make a position open a submenu. Its assigned routine provides the group's label, and the ring shows a grid symbol for it; choosing a child runs that child's existing routine. A group belongs to a ring position, so assigning the same routine elsewhere does not create another group. Calling the parent routine directly, including through a mouse button shortcut, still runs its normal steps.

For example, this optional fragment puts three routines behind the right-hand position (position `"2"`):

```json
"ring_groups": {"2": ["copy", "paste", "undo"]}
```

Choose entries in the order you want them displayed. Empty dropdowns are omitted; leaving all six empty removes the group. Groups have one level and cannot repeat an action within the same group. Renaming a routine updates its group entries when you save. Deleting a routine removes its entries and removes groups left empty. Existing version 1 files without `ring_groups` continue to work unchanged.

### Routines

An action ID is 1–64 lowercase ASCII letters, digits, hyphens or underscores, starting with a letter or digit. Each routine requires:

| Field | Type and limits |
| :--- | :--- |
| `label` | 1–80 printable characters |
| `steps` | An array containing 1–64 steps |
| `app_id` | Optional exact focused-application match; 1–256 printable characters |

An application condition is evaluated before a real execution. A dry run reports it without querying focus or evaluating it. Inspect Niri's current application ID with `niri msg --json focused-window`.

### Step types

Each step requires `type` and the fields below. Unknown step fields are rejected.

| Type | Fields | Behavior and limits |
| :--- | :--- | :--- |
| `shortcut` | `keys` | 1–8 distinct Linux key names or aliases such as `CTRL`, `ALT`, `SHIFT`, `SUPER`, `C`, `ENTER`; releases held keys after the chord. |
| `application` | `desktop_id` | Launches the installed application with this ID, such as `org.example.App.desktop`. |
| `command` | `argv` | Nonempty array of up to 64 strings, each at most 4096 characters without NUL. Starts the process without a shell and returns after launch. |
| `text` | `text` | 1–65,536 characters without NUL. Types through wtype, or replaces the clipboard through `wl-copy` and pastes. |
| `delay` | `milliseconds` | Integer from 0 to 30,000; total configured delay per routine cannot exceed 60,000 ms. |
| `niri` | `action`; optional `args` | Performs the Niri action that `niri msg action ACTION ...` runs. `args` defaults to `[]`, with up to 64 string arguments. `spawn` and `spawn-sh` are rejected; use a command step. |
| `pointer` | `operation`: `click` with `button`, `count`; `move` with `dx`, `dy`; `scroll` with `horizontal`, `vertical` | Acts at the current cursor through the compositor's virtual-pointer protocol. `button` is `left`, `right` or `middle` and `count` is 1 or 2. Movement is within ±4096 and scrolling within ±20, as integers that are not both zero. |
| `date`, `clipboard`, `local` | See [local utilities](local-utilities.md) | Insert a date, transform the clipboard, or run a local utility. |

Niri action names use lowercase letters, digits and hyphens, start with a letter and have at most 80 characters. Validation checks this format; Niri determines whether an action and its arguments are supported by the installed compositor.

Example routine fragment inside `actions`:

```json
{
  "copy-terminal": {
    "label": "Copy and open terminal",
    "steps": [
      {"type": "shortcut", "keys": ["CTRL", "C"]},
      {"type": "delay", "milliseconds": 150},
      {"type": "command", "argv": ["kitty"]}
    ]
  }
}
```

This is a fragment, not a complete importable desktop document. A launch does not wait for a new window to focus; add an appropriate delay before typing into a launched application. Cancellation prevents later steps but does not undo completed input or stop a launched application. Runs have a two-minute execution limit. The GUI rejects repeated triggers while a routine is running.

### Built-in routines

| ID | Steps |
| :--- | :--- |
| `overview` | Niri `toggle-overview` |
| `screenshot` | Niri `screenshot` |
| `terminal` | Launch the preferred available terminal |
| `workspace-next` | Niri `focus-workspace-down` |
| `paste` | `CTRL` + `V` |
| `copy` | `CTRL` + `C` |
| `undo` | `CTRL` + `Z` |
| `workspace-previous` | Niri `focus-workspace-up` |

The default Terminal routine uses the executable command in `TERMINAL` if valid and available. Otherwise it checks `kitty`, `foot`, `alacritty`, `gnome-terminal`, `konsole`, `x-terminal-emulator`, then `xterm`; its final fallback is `x-terminal-emulator`. This choice is stored when the default configuration is saved. Changing `TERMINAL` does not rewrite an already saved routine.

### Input backends

With `WAYLAND_DISPLAY` set, the application searches for wtype on `PATH`, then next to its own program, where `mx4-linux setup wtype` puts it. Native input supports common modifiers, letters, digits, function/navigation keys and Unicode text. It preserves the clipboard.

Niri does not apply its key bindings to wtype input. Shortcuts with Super, media, volume, brightness or Print keys, and Alt+Tab, Alt+Grave or Alt+F4, therefore use `/dev/uinput` even when wtype is installed, as do key codes the native mapping does not support. They fail with an error without that access; run `mx4-linux setup keyboard-access`, or use a `niri` or `command` step instead. A failed native injection is not replayed through a second backend, because the target may already have received input. Without wtype, text uses `wl-copy` and Ctrl+V; the clipboard is replaced and not restored.

## Hardware profiles

`profiles.json` has the following shape:

```json
{
  "version": 1,
  "profiles": {
    "Work": {
      "model": "MX Master 4",
      "demo": false,
      "settings": {"dpi": 1600}
    }
  }
}
```

Use the application to save profiles so values match the discovered device schema:

```bash
mx4-linux profile save Work
mx4-linux profile list
mx4-linux profile apply Work
```

Add `--device "$DEVICE_ID"` when more than one mouse is online, using the quoted opaque identifier shown in the [README example](../README.md#examples). Names are trimmed and must contain 1–64 characters without control characters. Saving an existing name replaces that profile. Profiles contain readable current settings and exclude the command-only `haptic-play` setting. A profile saved while the wheel is in free spin also leaves out the SmartShift speed, because the mouse does not report it in that mode. Preview profiles are marked `demo` and cannot be applied to physical devices.

Application validates the entire profile against the current device's available settings, ranges, choices and button IDs before any write. Hardware failures or cancellation can still leave part of the plan applied; the error reports the completed count. Refresh to inspect actual values. Profiles are manual and do not auto-apply on login, focus change or reconnect. The **Mouse profiles** page also saves and applies them, and is the place to delete one.

## Environment variables

| Variable | Scope | Behavior |
| :--- | :--- | :--- |
| `XDG_CONFIG_HOME` | Application | Configuration root, default `~/.config`. |
| `XDG_STATE_HOME` | Application | State root for the integration choice, remembered settings and button reporting, default `~/.local/state`. |
| `XDG_DATA_HOME` | Installer | Data root, default `~/.local/share`; launcher goes under `applications/`. |
| `TERMINAL` | Default desktop configuration | Preferred terminal command, parsed into arguments without an implicit shell. |
| `MX4_LINUX_REPO` | `install.sh` | Git URL to download from instead of the GitHub repository. Releases are expected at the same address without `.git`, followed by `/releases`. |
| `WAYLAND_DISPLAY` | Input | Enables wtype and pointer steps in an active session. |
| `NIRI_SOCKET` | Focus and Niri steps | Address of the running Niri; set by Niri itself. |
| `XDG_SESSION_TYPE` | Diagnostics | Reported by `doctor`, default `unknown`. |
| `XDG_CURRENT_DESKTOP` | Diagnostics | Reported by `doctor`, default `unknown`. |

Standard `PATH` executable lookup also applies to wtype, `wl-copy`, `wl-paste` and configured commands. There is no `NO_COLOR` option.

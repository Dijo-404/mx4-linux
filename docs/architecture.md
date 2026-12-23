# Architecture

MX4 Linux is one Rust program that runs as two processes: the window with everything of the desktop, and the device process with everything of the mouse. No Logitech proprietary executable is bundled or executed. Python is not used. The HID++ code in `crates/device` is the project's own and replaces Solaar, which versions before 0.3 used; where it follows Solaar, the file says so.

## Crates and modules

| Crate | Holds | Must not contain |
| :--- | :--- | :--- |
| `crates/core` | Configuration, Smart Action execution, profiles, reporting ownership, geometry, motion, glTF loading and Niri IPC. | GTK, HID |
| `crates/device` | hidraw transport, HID++ 1.0/2.0, Bolt receiver, settings, the listener and the loop of the device process. | GTK |
| `crates/app` | The only binary: window, Actions Ring, editor and command line. | HID access outside the device process |

| Module | Responsibility |
| :--- | :--- |
| `app/cli.rs`, `desktop_cli.rs` | Argument parsing, diagnostics, hardware, profile and action commands. |
| `app/application.rs`, `setup.rs` | Single instance, signals and options; the files, mouse and helpers of an instance, or those of the preview. |
| `app/window/`, `shell/` | The selected mouse, jobs and changes; main menu, pages, workspace and panels. |
| `app/controller/` | Desktop integration: ring, focus capture/restore, routine lifecycle and listener events. |
| `app/editor/` | Ring assignment and Smart Actions editor. |
| `app/device_process.rs`, `backend.rs`, `session.rs` | The device process as a child, typed requests to it or to the simulated mouse, and the listening session. |
| `app/ring.rs`, `ring_position.rs`, `core/ring_model.rs` | GTK icon overlay, its place at the pointer, and circular pointer geometry with optional side menus. |
| `app/ring_icons.rs`, `ring_preview.rs` | Step-based icon mapping and the editor’s keyboard-accessible, animated assignment diagram. |
| `app/applications.rs` | Read-only installed-application discovery and launch through GIO desktop entries. |
| `app/mouse_view.rs`, `model_renderer.rs`, `core/gltf.rs` | Mouse artwork: controls, baked-image fallback, native `GLArea` rendering of the supplied GLB and projection of model-space landmarks. |
| `core/model_motion.rs`, `motion.rs`, `mouse_motion.rs` | Quaternion rotation, bounded zoom, finite, interruptible transitions and the views of the baked pictures, without GTK or GPU. |
| `core/config.rs`, `profiles.rs`, `storage.rs` | Desktop schema and defaults, saved and remembered settings, locked atomic files. |
| `core/execute.rs`, `input.rs`, `pointer.rs`, `niri.rs` | Running steps: processes, wtype and uinput, the virtual pointer, and Niri's socket. |
| `device/engine.rs`, `listener.rs` | Every request about the mouse, and temporary button reporting with its restoration. |
| `device/hidpp.rs`, `hidraw.rs`, `receiver.rs`, `features.rs` | Messages, transport, discovery and identity, and the settings as typed functions. |

[The application design](plans/2026-12-22-rust-app-design.md) describes ownership, threads and cancellation inside the window.

## The device process

The window starts `mx4-linux device` when it first needs the mouse. That process owns every hidraw handle for as long as it runs and serves settings, battery, Easy-Switch and the button listener from one loop. Both sides exchange JSON lines over standard input and output; a request carries an `id` that its single reply repeats, and events of the listener carry the ID of their session. The [migration plan](plans/2026-12-22-rust-migration.md#device-protocol) lists the messages. Requests run one at a time in order, except that a scan lets `configure`, `haptic` and `stop` through while listening, up to the first other request that waits. A pulse is skipped when the next waiting request is also a pulse. Notifications that arrive in between are queued and decoded in order.

The process ends when its input closes or on SIGTERM, SIGINT or SIGHUP, and restores the buttons on each of these ways. The terminal commands `devices` and `set` do the same work in their own process, next to the window. `profile save` and `profile apply` start `mx4-linux device --one-shot` for it, so that a mouse that hangs ends the command after 90 seconds.

## Hardware requests

Worker threads of the window send requests and wait up to 90 seconds for the reply; the GTK thread never waits for the mouse. After that time the device process is stopped and started again with the next request, and a listening session returns through the normal reconnect. Failures become visible application errors.

Discovery limits itself to supported MX Master 4 settings. Controls and numeric ranges come from the device; unreadable settings are omitted with diagnostics. Writes verify the identity of the mouse, address the selected receiver slot and construct only the requested setting and any coupled wheel settings, then validate, apply and read back the result. `haptic-play` is command-only and has no readback value.

The GUI applies confirmed write values to existing controls instead of running another discovery scan and rebuilding the page. Coupled wheel readbacks update related controls without issuing extra writes. A failed or cancelled write invalidates uncertain values and refreshes from hardware. A cancelled or failed read keeps the values on the page; without values the page offers another check. Saving a profile uses the existing confirmed snapshot on the background executor and does not rescan the mouse.

Periodic battery reads go through the same device process without another discovery scan. They update the battery labels and preserve the footer's last operation notice. A failed read clears the previous battery value and observation time; results still require the same device identity and operation. While the window is hidden they run only if integration waits for the mouse, its settings are remembered, a recovery is pending, or battery saving needs the level while listening; otherwise the timer is off and showing the window reads once.

A rebuild caused by a changed device node or a wake waits while the visible window holds an unapplied slider value or a typed profile name. If mouse integration reconnects by itself meanwhile, the page stays and only its other values are updated.

Profile application validates a full plan before writing. It then makes sequential hardware changes, so it cannot provide a transaction across a disconnect or device failure. Errors state how many changes completed. Profiles never contain or replay haptic effects.

## Event listener lifecycle

Mouse integration starts only when the user enables it. `Session` then asks the device process to listen with the selected ring/button controls and relays its events. The listener writes the existing control reporting state to a private journal, temporarily enables diversion and raw XY for selected supported buttons, and uses the same handle for input and haptic feedback.

Opening the action editor dismisses any current ring selection while retaining enabled integration. Saving reconciles the configuration with the active listener through its existing control-release boundary; editing does not require disabling and re-enabling integration. Opened from the **Buttons** page it edits the application chosen there, otherwise General. The editor exposes the same integration status and Enable/Disable control as the main window.

Closing the main window hides it while integration is enabled or starting, unless `background` is explicitly false. The registered GTK window keeps the application and controller alive; launcher activation reuses that window without restarting integration. Explicit Quit uses the editor's existing unsaved-changes guard, cancels pending work, waits asynchronously for the listener's stopped/restoration callback, and then releases UI resources and exits. This does not add login autostart or automatically enable integration.

Only nonprimary controls are allowed. The prior reporting flags and mapping are restored and confirmed on every way out. A disconnected mouse or a killed device process can prevent immediate restoration; the journal then restores them at the next connection or start. A button that another program has remapped in the meantime is left alone and reported as an ownership conflict; the other buttons are still given back.

Requests of the device process carry the HID++ software ID `0x9`, those of the terminal commands `0xE` and those of the hardware check `0x8`, and each ignores replies with another one; Solaar uses `0xB`, version 0.2 used `0xC` and `0xD`. Processes with the same ID wait for each other: `device.lock` in the reporting directory belongs to the device process of the window, `one-shot.lock` to one terminal command at a time. The IDs separate concurrent replies, but do not prevent other tools from writing conflicting settings.

Each listening session has an identity, and events of an earlier one are ignored. Cleanup releases are explicitly cancelled, so disconnecting or disabling while holding the panel cannot commit a ring selection. Readiness is cleared before restoration finishes, and shutdown waits off the GTK thread. If the device process does not confirm a stop within 20 seconds it receives SIGTERM, and SIGKILL 10 seconds later.

An event burst wakes the GTK loop once and keeps its order. Listener setup addresses the selected receiver slot directly.

## Ring and focus

The physical trigger opens a latched ring on press; releasing it does not select an action. Pointer selection hits the actual round icon faces; the gaps and square widget corners cannot execute actions. The center close button and native keyboard focus remain available. Brief transparent layer surfaces locate the stationary pointer on its output without warping it or taking keyboard focus. The ring then anchors around that position, clamped inside the output, with a centered fallback after 100 ms. Layer-shell gives it an overlay and exclusive keyboard handling on supported Wayland desktops; otherwise it can be a regular window.

Before opening the ring, desktop integration records Niri's focused application/window. Before executing the chosen action, it restores that focus and verifies the original window still exists. A vanished target stops execution. Ring/button dispatch refuses shortcuts and text when an MX4 configuration window is the target; direct CLI `actions run` does not use this GUI focus guard. A preview follows the selection UI but shows steps under **Mouse integration** on Home without action execution or haptic feedback.

Animations use GTK frame callbacks and elapsed time. Ring callbacks stop when transitions finish or the ring hides. GTK's `gtk-enable-animations` preference disables decorative motion. Labels and buttons are native widgets reused across frames. Ring motion is paint only: `RingStage` shifts and scales each face about its fixed center through GTK snapshot transforms, so allocations and picking never move. Opening bursts all faces from the center to their slots over 110 ms while root hit regions are already final. Group children sit on an outer arc centered on the parent's angle and grow from dots in place, the middle child first; they are not targets until mostly grown, and a closing group's children shrink away without hit testing. Labels wait 120 ms, then fade in on the outward side of their face. Choosing or cancelling ends the ring's logical state at once and hands the action to the controller unchanged; the faces then collapse into the center for 120 ms while the surface has already returned the keyboard (layer-shell keyboard mode none) and passes pointer input through an empty input region. An immediate `hide_ring()`, a new opening or reduced motion finishes the collapse at once. The wheel illustration previews scrolling visually and does not read or claim to represent physical wheel rotation.

Mouse artwork renders the supplied GLB in a native GTK `GLArea`. The offline loader reads the embedded mesh attributes, materials and textures; no browser, network fetch or third-party 3D engine runs in the application. `ModelPicture` owns the renderer, input controllers, motion state and baked-image fallback. Surface targets, leaders and host indicators use model-space landmarks projected through the current orientation and zoom, while their native callout labels stay parked. Surface overlays hide during page turns and on faces pointing away from the viewer. Easy-Switch initially shows the model; its Switch computer callout opens the host selector, so compact layouts can show the turn without a covering inspector.

The home model supports drag rotation in every direction, including complete turns and upside-down views. Wheel scrolling and the +/− keys adjust zoom within a bounded range; arrow keys rotate the focused model, and Home or 0 restores its initial pose and magnification. Device pages share a model viewport: Haptic feedback turns it sideways toward the thumb panel, and Easy-Switch starts a backward flip before settling with the underside upright. `ModelMotion` uses unit quaternions and 650 ms eased interpolation; the underside follows a spherical cubic curve to combine that backward turn with its readable final pose. Navigation interrupts and retargets from the current displayed orientation. Device-page models remain still after settling; the Home model also sways slowly while its window is focused. Frame callbacks run only during transitions and that sway, capped at 60 fps; unmapping pauses elapsed time, and **Pause mouse animation** in the main menu or the system reduced-motion setting stops decorative playback. Reduced motion snaps page poses while keeping direct home-model manipulation available.

If graphics initialization fails, the model retains its baked product illustration and registered controls. Existing image assets also provide the finite wheel demonstration: it temporarily holds the 3D viewport, settles the baked camera, plays the wheel frames and restores the model. The decoded-image LRU cache remains bounded at 16 MiB, plus images retained by visible widgets. Neither the model pose nor the authored wheel/haptic previews represent physical motion telemetry.

The native shell uses a single monospaced family, flat warm-neutral surfaces and restrained transitions. Button contents and ring icons scale slightly on hover while their layout allocations and pointer hit regions stay fixed. From 1160 pixels the sidebar stays beside an open panel; in narrower windows the panel takes its place. Below 760 pixels, a chooser for the mouse pages replaces the sidebar; title truncation and bounded dropdowns preserve window sizing. The editor shares theme and motion preferences, supports Ctrl+S and guarded Escape, and exposes field errors beside the relevant details. Ring preview arrows move between assignments; Enter or Space opens the selected assignment. Global settings subscriptions follow mapping or explicit artwork disposal, and ring CSS providers are shared per display. See [design-system.md](design-system.md) for the visual and motion rules.

Choice rows place their label and help above a full-width control so narrow inspectors do not truncate the selected DPI or assignment. Main-window Back and Escape share route history: close the open panel first, then restore the previous page and its selected target. A bubbling key controller leaves native popovers and modal dialogs in control of their dismissal; Escape on Home does not close the application.

Optional `ring_groups` references existing routines by slot. Hovering or choosing a grouped position opens its side menu; an explicit child choice dispatches its routine. The physical trigger opens the ring latched on press; release cannot dispatch a selection. This does not change direct CLI execution of the parent action. Version 1 documents without groups remain valid. The editor prevalidates group references, preserves ID renames and removes deleted children before saving.

The existing 80 ms compositor focus handoff before input execution remains. It allows Niri focus restoration to reach the target application and is separate from animation timing.

## Smart Actions

The whole configuration is validated before saving or executing. Routines contain explicit steps: Niri actions, installed applications, command argument arrays, keyboard chords, text or delays. Command steps start a process without a shell and do not wait for the application to close. Their processes are reaped in the background.

The ring's **Add application** picker searches visible installed desktop entries, then creates a routine and assigns it to the chosen position in the editor draft. **Choose a program file** does the same with a `command` step. The ring and the editor read logos from the desktop entries and keep them until GIO reports a change of the installed applications. An application step stores `{"type":"application","desktop_id":"org.example.App.desktop"}`. Execution resolves that ID through GIO's application list and calls its launch API, preserving desktop-entry semantics without parsing an `Exec` string. A removed launcher produces an actionable error. Discovery, selection, saving and dry runs do not launch applications.

The executor checks cancellation and its two-minute deadline between steps. Delays and native text chunks bound cancellation latency. The GUI permits one active routine and rejects repeated triggers instead of accumulating a queue. Cancellation prevents later steps; completed input and launched applications remain.

On Wayland, wtype handles supported chords and Unicode text. Its input reaches only the focused window, never compositor key bindings, so desktop-level chords (Super, media, volume, brightness, Print, Alt+Tab, Alt+Grave, Alt+F4) and unsupported key codes use a lazily created uinput virtual keyboard, whose held keys are released on cancellation or errors. An already attempted native chord is not replayed through another backend. Without wtype, text replaces the clipboard using `wl-copy` then triggers paste. Imports, validation and dry runs create no virtual input device.

## Persistence and installation

Hardware profiles and desktop configuration are separate versioned JSON documents under the XDG configuration root. Writes take a file lock and replace a temporary file atomically. Desktop documents are limited to 1 MiB and saved with private file permissions. No backup history is kept.

Every file the program needs, including the 3D model, pictures, style sheets, fonts, udev rules, launcher and login service, is compiled into the binary. `mx4-linux setup` writes the ones that belong elsewhere, so they always match the program. `cargo xtask package` builds it and lays out an installation: `bin/`, `install.sh` and `docs/`, and for a release also `lib/` with gtk4-layer-shell and `licenses/`. The binary finds that library through its run path; it must be loaded before `libwayland-client`, because it replaces some of its functions. `install.sh` gets this folder from a release archive or from a build and only swaps it in after the program started once. Mouse hidraw access and optional `/dev/uinput` access have separate commands, `setup mouse-access` and `setup keyboard-access`. Each uses active-seat `uaccess`, with a dry-run mode, and starts only itself through sudo; as root it reads no file of the user except the program and its libraries. No compositor configuration is changed, and the login service is opt-in.

The systemd unit runs `mx4-linux gui --background`; the device process belongs to the same service. `KillMode=process` leaves applications alone that Smart Actions opened, and the device process ends because its input closes.

Closing the window while mouse integration runs hides and unrealizes it, which frees its renderer and the OpenGL context of the 3D view. Two short passes, three and six seconds later, make the graphics driver and the C library return what they kept; nothing runs after that. The widgets stay, so drafts and the open page survive. `ModelRenderer` creates its OpenGL context itself because the default of gtk4-rs 0.11 never frees it.

CI lints and tests on Ubuntu 24.04, the oldest supported system, including the window tests on a private Broadway display and the installer tests in a throwaway home. The release workflow builds the archive there after CI passes, checks the libraries and an installation in an empty home, and keeps the archive with its checksum as an artifact. The release is published from that artifact.

## Verification boundaries

Tests simulate the mouse at the level of its HID reports, its protocol replies and lifecycle races. One test (`app/end_to_end.rs`) drives the real window, ring and controller with a device process that has this simulated mouse, from Enable through sleep and wake to Quit. The first live checks of 0.3 used one mouse over Bolt. They do not establish Bluetooth, Easy-Switch, sleep or running actions in a real Niri session, and the older records were made with the Python version 0.2. See [validation.md](validation.md) and retain this distinction when reporting new checks.

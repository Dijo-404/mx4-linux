# Rust application design (crates/app)

How `gui.py`, `reference_shell.py`, `desktop.py`, `desktop_editor.py`, `event_session.py`, `backend.py`, `applications.py`, `cli.py` and the windows of `local_utilities.py` become Rust modules that five agents port at the same time. The migration plan of the same date is binding; this file refines its step 2. The Python source stays the specification.

The skeleton in the tree compiles, opens an (empty) preview window and closes without leaks. Read the module comments: they hold the details that are not repeated here.

## State of the skeleton

| Marker | Meaning |
| :--- | :--- |
| `todo!("agent NAME: ...")` | Not written. Only reached from the module itself or from paths that need a mouse. |
| `not_ported("...")` | Called by other modules already, so it only logs. The preview therefore runs from the first day, whoever is finished. |
| `// SKELETON:` | A real function that does less than the Python one. |
| `#![allow(dead_code, unused_variables, reason = "skeleton")]` | Remove it from your module as your last step. |

The port is complete when `not_ported` in `lib.rs` can be deleted and `grep -rn 'todo!\|SKELETON\|skeleton\|not_ported' crates/app/src` finds nothing.

Finished and tested, do not rewrite: `background.rs`, `timer.rs`, `widgets.rs`, `route.rs`, `preference.rs`, `setup.rs`, `testing.rs`, `controller/fake.rs`, `Window::job` and `Window::background`, `application::run`, the demo mouse in `backend.rs`, `examples/screenshot.rs`, `scripts/test-gui.sh`.

## Modules

| Module | Job |
| :--- | :--- |
| `application.rs` | GApplication: single instance, options, signals, Ctrl+Q; owns the only `Rc<Window>` |
| `setup.rs` | every path, the backend, the device process and the executor of one instance: the user's or the preview's |
| `window/` | the selected mouse, jobs, changes, navigation, quitting; implements `Host` |
| `shell/` | header, pages, workspace, inspectors; builds and routes widgets only |
| `controller/` | configuration, integration, ring, actions; no GTK widgets |
| `editor/` | the editor; `draft.rs` holds everything that needs no widget |
| `session.rs` | state of the listening session, on the main thread |
| `device_process.rs` | the `mx4-linux device` child, its pipes and reading threads |
| `backend.rs` | typed requests to the mouse or to the demo mouse, for worker threads |
| `utility_windows.rs`, `applications.rs`, `desktop_cli.rs` | stopwatch, tap tempo and bell; installed applications; `actions` and `profile` commands |
| `background.rs`, `timer.rs` | `Flag`, `Epoch`, `Token`, `Worker`, `Mailbox`; `after`, `now`, `Timer` |

## Ownership

```
application::Instance ── Rc ──> Window ── Rc ──> Controller ── Rc<dyn RingView> ──> ActionsRing
                                  │  └── Rc ──> Shell ── Rc ──> Controller, Workspace
                                  ├── Rc ──> Editor
                                  └── Rc ──> UtilityWindows
Arc: DeviceProcess (Backend, Session) · Mailbox<Message> (process sink, observers, jobs) · Executor · ToggleState
```

- Everything points down with `Rc`. Everything that points up is `Weak`: `Shell::window`, `Controller::host` (`Weak<dyn Host>`), `Editor::controller`, all ring callbacks, and every signal handler and timer.
- Each of the four big structs is a plain struct with `this: Weak<Self>` and `&self` methods. Each implements `glib::clone::Downgrade`, so handlers read `glib::clone!(#[weak(rename_to = window)] self, move |_| window.reload())`.
- State is in `Cell` and `RefCell` fields. **Never hold a borrow across a call to GTK, a callback or another object.** Clone the `Rc`/`Arc` out, `take()` or `replace()`.
- Data that several places read is an immutable snapshot, replaced as a whole: `Arc<Config>`, `Arc<Device>`. A running action, an open ring and a job keep theirs; this replaces every `deepcopy`. To change one value, use `Arc::make_mut` on the element inside `Window::devices`. `Window::current` is an index into that list, so both show the change, as in Python.
- `Controller::new` and `Shell::new` run while the window does not exist yet. Their weak references upgrade only after `Window::new` has built the struct.
- The test `the_preview_opens_reads_its_mouse_and_leaves_nothing_behind` fails for any strong cycle. Keep it passing.

## Threads

| Thread | Does | Tells the main thread by |
| :--- | :--- | :--- |
| Window worker (one) | requests to the mouse, profiles, all files of the window | the `done` of the job |
| Controller worker (one) | actions, Niri queries | the `done` of `Worker::run`; `Message` in between |
| Editor worker (one) | saving | `done` |
| Device readers (stdout, stderr) | parse lines | `Message::Device`, or a channel to the waiting `request` |
| Niri observer | focus events | `Message::Focus`, `Message::RingFocus`, and the `focus_lost` flag at once |

`done` is always called once, later, on the main thread, also after a panic of the job. Messages keep their order, and a burst is one wakeup. Never block the main thread: `Backend`, `Executor`, `Niri` and `DeviceProcess::request` belong to workers. `DeviceProcess::send` is the only device call for the main thread.

File reads that Python does on the main thread (`store.read` in `reconcile_config`, `remembered.get`, `profiles.read`) may stay there; they are short and need no lock. Everything that locks or writes runs on a worker. Exceptions, as in Python: `integration.json`.

An action that needs the main thread before it ends sends a message: `ConfigSaved` after a profile switch, and `ShowUtility` with a channel. The worker waits on that channel in 20 ms steps, checks its `Guard` each time, and sets `abandoned` when it gives up. The main thread checks `abandoned`, the cancel flag and `closed` before it shows anything.

## Cancellation: what the Python counters became

| 0.2 | 0.3 |
| :--- | :--- |
| `window.operation_epoch` + `hardware_cancelled` | `Window::operation: Epoch`. Python always changed both together. A job captures `operation.flag()`; `operation.renew()` cancels it. Workers ask `flag.is_set()`; there is nothing to clear. |
| `window.busy`, `polling` | `Cell<bool>` |
| `window.pending_hardware` (an object) | `Cell<Option<u64>>` from `hardware_token.renew()` |
| `window._hardware_resume` | `RefCell<Option<Resume>>`, always `take()` before the call |
| `desktop._intent_generation` + `requested_enabled` | `Integration::intent: Epoch` and `requested`, changed together. `Controller::intent()` gives the flag to `hardware_job` and to the reconnect job, whose `cancelled()` is only `flag.is_set()`; `close` renews it too. |
| `desktop.cancelled` | `Running::cancel`, a fresh `Flag` per action. A set flag never leaks into the next action. |
| `desktop._dispatch_token` | `Running::dispatch: Epoch`, asked by the worker |
| `_open_token`, `_context_token`, `_ring_context_token`, `_adjustment_token`, `_context_revision` | `Token`: main thread only, compare the captured number |
| `_active_revision`, `_pending_configs` | `Focus::active_revision`, `Focus::pending` (only the latest request can still count) |
| `_ring_focus_lost` | `Ring::focus_lost: Flag`, replaced for every opening |
| `*_source` | `Timer`: `start`, `repeat`, `cancel`, `is_set`; cancelled when dropped |

### Jobs

`Window::job(Job::device("Applying…").counting(...), work, done)`: one job at a time, controls disabled, message in the status line. It returns `false` and does nothing if another job runs or waits or the window is quitting. `Job::scan` and `Job::files` differ only after a cancel (see their comments). `done(&Window, Result<T>)` replaces `done` and `failed`; the default of Python is `window.set_status(&error.to_string())`.

`Window::hardware_job` = Python's, in this order:

1. Return if busy, pending, closed or quitting. Take a token, set `pending_hardware`, show the wait, capture `operation.flag()`, `controller.intent()`, `requested()` and the identity, and `controller.set_paused(true)`.
2. `controller.wait_stopped(true, ...)`. The callback can run before that call returns.
3. In it: clear the wait if the token is still ours; if a flag is set, only `aborted`; if the outcome is not `Some(true)`, `aborted`, unpause, schedule a reconnect if it was requested, and say why.
4. Otherwise run the device job. Its completion stores the resume function, calls `done`, and calls it at once if no job started and it is still there.
5. The next scan takes it and calls it with whether that scan confirmed the same mouse. It unpauses and starts the listener, or schedules a reconnect. Keep Python's rule that a failing `done` cannot leave the pause behind: no early return between storing and taking.

## Message flow

```
mouse ── device process ── stdout ── reader thread ── DeviceMessage ──> Mailbox<Message> ──> Controller::receive
                                                                                               │ Session::receive (state, stale sessions)
                                                                                               └> Controller::event ──> Ring, execute, Host
niri ── observer thread ── ContextEvent ──> Mailbox<Message> ──> Controller::focus_event ──> Session::configure ──> stdin
widget ── handler ──> Window::change ──> hardware_job ──> worker: Backend::write ──> DeviceProcess::request ──> reply ──> done ──> Shell
```

- **Session.** `start` sends `listen`; its request ID is the session number, and events carry it. `listen`, `configure`, `haptic` and `stop` are answered only with acceptance; the events tell what happened. `Session::receive` turns a refused `listen` and the death of the process into `Error` + `Stopped { restored: None }`, so the controller has one path. A session always ends with one `Stopped`.
- `Session::ready` changes when the controller handles the message, not on the reader thread. That removes the races that Python solved with locks and session IDs in queued events.
- **Stop.** `stop` sends the request and arms `impatience`: after 20 s SIGTERM (the device restores and exits), after 10 s more the error of `_stop_process`, sent with `DeviceProcess::report`, and SIGKILL. `wait_stopped` gives up after 31 s.
- **A hung request.** After 90 s `request` fails with the text of 0.2 and kills the process. A session dies with it and comes back through the reconnect, which recovers the journal first.
- **The child** is `/proc/self/exe`, so an update of the file does not matter. Its stderr goes to ours and its last eight lines into `Exited::detail`. Closing stdin ends it; `shutdown` does not wait.
- Before a request, the process starts if it is not running. `send` of anything except `listen` never starts it.

## Life of the application

- One instance per user through the application ID `io.github.mx4linux.Control`, `.Demo` for the preview. A second start forwards its options to the first and ends. **0.2.1 has the same ID**: while its service runs, the Rust binary only wakes the Python window. Stop the service before trying the new one; use `gui --demo` otherwise.
- `cli.rs` (clap) maps `gui [--demo] [--background]`, `ring [--preview]` and no command to `application::run(Options)`. GTK never sees the real command line.
- `ring` on a fresh instance ends by itself when the ring and its action are finished (`quit_after_ring`).
- The hidden window keeps the application alive: a window belongs to the application until it is destroyed.
- Quit: `request_quit` asks the editor, disables the window, renews the epochs, waits for `wait_stopped`, then `shutdown`, `destroy`, `application.quit()`. SIGTERM and SIGINT do the same without asking. SIGTERM reaches both processes of the service; each restores on its own, and the journal decides.
- The preview is `Setup::demo()`: its own temporary files, the demo mouse, and `demo` checks in the controller. It never starts a device process.

## Tests

1. Plain unit tests for pure code (`editor/draft.rs`, `backend.rs`, `Reporting`).
2. `testing::main_loop` for workers and messages, and `controller::fake::fixture` for the controller: virtual time (`time.advance`), a recorded device (`process.sent()`; answer with `controller.receive(Message::Device(...))`), a fake niri on its own socket, a fake ring and host. No display, runs in parallel. Python tests that patched `GLib.timeout_add` become `time.advance`.
3. `testing::gui` for widgets, with `Setup::demo()?` or `Backend::scripted`. They run only with `MX4_GUI_TESTS=1`; `scripts/test-gui.sh [FILTER]` provides that with a private Broadway display and no way to the user's files, niri or Wayland. `pump(|| !window.busy())` replaces `settle`.
4. `examples/screenshot.rs OUT [light]` draws all pages. Compare with the Python shots at every milestone.

Never use `Setup::user()`, `Default` stores or `Niri::default()` in a test.

## Who ports what

Edit only your files. A change of a signature that others use goes into your report, and into this file. Commit the parts marked *first* as early as possible; the others merge your branch when they need them.

### Agent runtime

Files: `device_process.rs`, `session.rs`, `backend.rs`, `applications.rs`, `desktop_cli.rs`, `cli.rs`, `main.rs`, `utility_windows.rs`, `application.rs`, `controller/execute.rs`.

| Order | Python | Rust |
| :--- | :--- | :--- |
| first | `Backend.request` | `DeviceProcess::{request, send, terminate, kill, shutdown}` |
| first | `EventSession` | `Session::{start, configure, feedback, stop, receive}` |
| first | `Backend.{write, battery, recover, switch_host}` | `Backend`, both `write` functions; check replies against `mx4_device::engine` |
| then | `DesktopController.{execute, _preflight_local, _local_step}` | `controller/execute.rs`; `LocalUtilities` for a struct with the mailbox, the store and the origin |
| then | `UtilityWindows`; `Window::show_utility` | `utility_windows.rs` (models are in `mx4_core::utilities`) |
| then | `applications.py`; `actions` and `profile` of `cli.py`; `_unix_signal_add`, icon search path | `applications.rs`, `desktop_cli.rs`; connect them, `gui` and `ring` at the connection point in `cli.rs`; `install_icon` |

Tests: `test_event_session.py`; `test_applications.py`; `test_backend_cli.py` except the hardware commands, which the device agent has; from `test_catalog_utilities.py` the three about native widgets, the manager and the bell; from `test_gui.py` `test_background_start_*`, `test_forced_signal_quit_*`, both `test_ring_only_instance_*`; from `test_desktop_controller.py` everything about running an action: `*action_snapshot*`, `*completion_feedback*`, `*before_executor_dispatch*`, `*keyboard_guard*`, `*pinned_target*`, `*pinned_window*`, `*own_app_prefix*`, `*no_target_general*`, `test_date_*`, `test_focus_moved_by_*`, `*local_switch*`, `*preflight*`, `*native_utility*`, `*missing_local_handler*`, `*input_needs_no_focused_window*`, `*failed_focus_query*`. The toggle cases (`*toggle*`, `*cycle*`, `*branch_selection*`) are covered in `mx4_core::execute`; keep one here that a changed document resets the toggle.

### Agent controller

Files: `controller/{mod,events,integration,ring,adjust,fake}.rs`; `Window::create_ring` and `impl RingView for ActionsRing` (in `controller/ring.rs`).

| Python | Rust |
| :--- | :--- |
| `reload_config`, `reconcile_config`, `_reset_changed_toggles`, `configure`, `saved`, `close`, `notify` | `mod.rs`; toggles with `ToggleState::observe` |
| `queue_event`, `flush_events` | done: `Mailbox`, `listen` |
| `event`, `_context_event`, `_configure_context`, `_run_pending_binding`, `_schedule_observer_restart`, `_stop_context` | `events.rs` |
| `start`, `stop`, `disable`, `restore_intent`, `wait_stopped`, `_save_intent`, `_schedule_reconnect`, `_await_config`, `_reconnect`, `reconnect_now`, `_cancel_reconnect` | `integration.rs` |
| `open_ring`, `selected`, `_dispatch_selection`, `dismissed`, `hovered`, `feedback`, `_watch_ring_context`, `_stop_ring_context` | `ring.rs` |
| `adjusted`, `_drain_adjustment`, `_adjustment_finished`, `_cancel_adjustments`, `_resume_adjustment_keyboard` | `adjust.rs`, `resume` only for a layer surface, else dismiss |

Tests: `test_desktop_controller.py` except those of agents runtime and editor, and except the dropped ones below.

### Agent window

Files: `window/{mod,jobs,device,wake,settings,profiles}.rs`.

| Python (`ControlWindow`) | Rust |
| :--- | :--- |
| `navigate`, `select_target`, `close_inspector`, `go_back`, `_key_pressed`, `open_support`, `add_desktop_controls`, `update_desktop_status`, `save_local_preference`, `local_config_finished`, `on_close`, `request_quit` | `mod.rs` |
| `hardware_job`, `set_hardware_wait`, `cancel_hardware` | `jobs.rs` |
| `reload`, `render`, `on_device_change`, `refresh_after_device_change`, `add_device`, `select_device`, `save_button_assignment`, `recover_current`, `remember_current`, `request_host_switch`, `add_device_policies`, `refresh_after_write` | `device.rs` |
| `refresh_battery`, `replay_after_wake`, `_replay_blocked`, `_check_remembered`, `resync_settings` | `wake.rs`; `lost_settings` is in `mx4_core::profiles` |
| `add_setting`, `choice`, `change`, `sync_setting`, `_range_draft` | `settings.rs` |
| `add_profiles` | `profiles.rs` |

`change` clears the local assignment inside its worker job and then pushes `Message::AssignmentCleared` whether or not the mouse accepts the mapping. `update_wheel` is not ported: nothing reads the value.

Tests: `test_gui.py` except the four of agent runtime; from `test_reference_shell.py` those about jobs and files: `*hardware_job*`, `*failed_write*`, `*local_policy_save*`, `*invalid_local_config*`, `*cancelled_*`, `*local_update*`, `*local_completion*`, `*all_button_menus*`, `*native_mapping*`, `*root_trigger_conflict*`, `*adapt_preference*`.

### Agent shell

Files: `shell/*.rs`, `widgets.rs`, `route.rs`, `preference.rs`, `examples/screenshot.rs`.

| Python (`ReferenceShell`) | Rust |
| :--- | :--- |
| `__init__`, `update_route`, `effective_config`, `update_readback`, `sync_local_preferences`, `menu_navigate`, `close` | `mod.rs` |
| `apply_appearance`, `apply_theme_class`, `sync_motion`, `toggle_motion`, `set_narrow` | `appearance.rs` |
| `build_home`, `update_home`, `update_devices`, `device_selected`, `connection_summary`, `update_battery` | `home.rs`, with the desktop status label and toggle that Python stored in the window |
| `update_context`, `context_changed`, `sync_context_reveal` | `context.rs` |
| `build_connect_page` | `connect.rs` |
| `build_application`, `build_configuration`, `build_guide` | `pages.rs` |
| `build_workspace`, `build_setting_targets`, `target_page`, `build_local_binding`, `build_force_presets`, `update_force_state`, `build_feedback_policy`, `build_metadata`, `callout_specs`, `preview_art`, `inspector_visibility_changed`, `compact_navigate` | `workspace.rs`; split it if it grows |

Every `hasattr` and `getattr(..., None)` of Python is now a field of `Workspace` or `ConnectPage`, which exist or not. `sync_local_preferences` blocks the handler of each `PreferenceRow` and calls `show` with the document.

Tests: `test_reference_shell.py` except those of agent window.

### Agent editor

Files: `editor/*.rs`; `Window::open_editor`.

| Python (`DesktopEditor`) | Rust |
| :--- | :--- |
| `_step_values`, `_values_step`, `TEMPLATES`, `STEP_TYPES`, `_form_steps`, `_step_summary`, `_candidate`, `merge`, the checks of `_validate_selected`, the document part of `_delete_selected`, `_new_draft` | `draft.rs`, without GTK. `shlex.join` is missing in core: write it here |
| `__init__`, `_set_compact`, `_key_pressed`, `_sync_appearance`, `_sync_motion`, `_connect_visual_preferences`, `_disconnect_visual_preferences`, `present_desktop_editor`, `_refresh_choices`, `_refresh_labels`, `_load_selected`, `_mark_dirty` | `mod.rs` |
| `_build_ring`, `_ring_changed`, `_group_changed`, `_binding_changed`, `_haptics_changed`, `_refresh_ring_preview`, `_preview_selected`, `_update_ring_button_text`, `update_integration_status`, `_toggle_integration`, `_open_ring_application_picker`, `_add_application` | `ring_page.rs` |
| `_build_actions`, `_draft_changed`, `_action_selected`, `_add_routine`, `_delete_selected`, `_toggle_json` | `actions_page.rs` |
| `_render_steps`, `_step_changed`, `_text_step_changed`, `_move_step`, `_add_step`, `_choose_step_application` | `steps.rs` |
| `_save`, `_save_finished`, `_close_requested` | `save.rs` |
| `ApplicationPicker`, `_show_application_picker` | `picker.rs` |

The window owns the editor and forgets it when it is hidden (`_editor_visibility_changed`). Raw JSON steps are validated by inserting them into `serde_json::to_value(config)` and calling `Config::from_value`: same messages as before, minus the prefix that Python removes too.

Tests: `test_desktop_editor.py`; `test_closing_editor_*` and `test_hidden_editor_*` of `test_desktop_controller.py`.

### Merge order

runtime (*first* part), controller, runtime (rest), shell, window, editor. Files do not overlap except `window/mod.rs`, where `create_ring`, `show_utility` and `open_editor` belong to other agents; each is one function body.

## Deliberately not ported

- **The held mode of the ring.** No caller of 0.2 passes `held=True`, so `_pending_motion`, `_opening_motion`, `_pending_released` and motion events have no effect. The widget still supports it; the controller ignores `Event::Motion`. Dropped tests: `test_ring_open_pending_motion_*`, `test_batched_motion_*`, and the `_pending_motion` checks of others.
- **The ring's own window as a focus context** (`_is_ring_context`, `_ring_identity`, refocusing the popup). It existed for niri without the layer-shell library, which is now linked. On niri the ring is always a layer surface: niri then reports no focused window, and `_context_event` keeps ignoring that while the ring opens or is open. Dropped tests: `*popup_context*`, `*layer_surface_never_exempts*`, `*non_layer_reacquisition*`, `*unknown_popup_identity*`.
- Rows for `transport`, `firmware` and `serial`: no worker ever sent them.
- `WheelPreview` (`wheel.rs`) is used by nothing in 0.2 either; delete it at integration.
- `DemoBackend` writes did not update remembered settings themselves, the window did. `Backend::write` now does it for both.

## Pitfalls of gtk4-rs

- Setters emit at once. `set_selected`, `set_model`, `set_active`, `set_value` and `set_text` call `notify` handlers before they return: a held `borrow_mut` panics there. Block the handler (`widget.block_signal(&id)`) or set a `loading` cell, as Python did.
- `set_model` resets the selection to 0, which looks like a choice of the user. Use `widgets::set_dropdown_strings` and set the selection afterwards.
- A handler that captures its own widget, a parent or an `Rc` strongly is a leak. Use the first argument of the handler, or `#[weak]`. `clone!` does nothing silently once a weak reference is gone; give handlers with a result an `#[upgrade_or]`.
- `StyleManager`, `Settings` and `Display` outlive the window. Keep the handler IDs and disconnect them (`Shell::global_handlers`), also in the editor's `unmap`.
- `SignalHandlerId` and `SourceId` are not `Clone`, and `SourceId::remove` panics if the source is gone. Use `Timer`.
- `glib::timeout_add_local` always uses the default main context, so it breaks parallel tests and ignores virtual time. Use `timer.rs`, and `timer::now()` instead of `Instant::now()`.
- `is_visible` includes the ancestors; Python's `get_visible` is `WidgetExt::get_visible`.
- `display()` is ambiguous with other traits: `gtk::prelude::WidgetExt::display(&widget)`.
- The crate targets GTK 4.12 and libadwaita 1.4. `SpinButton::activate` (4.14) and `EntryRow::max_length` (1.6) are missing: use `delegate()`, as Python does. `AlertDialog` (1.5) is missing too, so `widgets::confirm` always asks in a dialog window, see its comment.
- `use_markup(false)` must come before `title` in builders of libadwaita rows, or a `&` in a name logs a markup error.
- `gio::AppInfo::all()` replaces `DesktopAppInfo.get_all()`, and finding an ID in it replaces `DesktopAppInfo.new`; `gio-unix` is not needed.
- Two traits can offer the same name on one type, above all with `Host` and `Window`: `Host::current` and `Window::current`. Inside the window, inherent functions win.
- `unwrap`, `expect` and indexing are for proven invariants and tests only. A panic in a handler aborts the process and leaves the buttons to the device process.
- Errors for the user are `error.to_string()`: the top message is complete. Do not hide the reason in `.context()`.

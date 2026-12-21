"""Readback updates preserve native controls and avoid redundant HID discovery."""

from time import monotonic, sleep
from unittest.mock import Mock
from uuid import uuid4

import pytest

pytest.importorskip("gi")
from mx4_linux.gtk_support import Adw, Gdk, Gio, GLib, Gtk
from mx4_linux.backend import BackendError
from mx4_linux.gui import ControlWindow


def settle(window):
    context = GLib.MainContext.default()
    deadline = monotonic() + 3
    while window.busy and monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        sleep(0.001)
    assert not window.busy


@pytest.fixture
def window(tmp_path, monkeypatch):
    if not Gtk.init_check() or Gdk.Display.get_default() is None:
        pytest.skip("A graphical session is needed for native control tests")
    Adw.init()
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    app = Adw.Application(application_id=f"io.github.mx4linux.GuiTests.t{uuid4().hex}", flags=Gio.ApplicationFlags.NON_UNIQUE)
    app.register(None)
    window = ControlWindow(app, demo=True)
    settle(window)
    window.backend.scan = Mock(side_effect=AssertionError("Editing must not trigger another scan"))
    yield window
    window.close()


def setting(window, name):
    return next(item for item in window.current["settings"] if item["name"] == name)


def test_close_keeps_enabled_listener_and_reopens_existing_controls(window, monkeypatch):
    from mx4_linux.gui import _control_window

    application = window.get_application()
    window.navigate("point")
    window.select_target("pointer")
    control = window.setting_widgets[("dpi", None)][0]
    window.desktop.requested_enabled = True
    window.desktop.session.ready = True
    window.desktop._active_revision = window.desktop._context_revision
    monkeypatch.setattr(window.desktop, "open_ring", Mock())
    monkeypatch.setattr(window.desktop.session, "stop", Mock())
    try:
        window.set_visible(True)
        assert window.on_close()
        assert not window.get_visible()
        assert not window.closed
        assert window in application.get_windows()
        window.desktop.session.stop.assert_not_called()
        window.desktop.event({"type": "button", "control": window.desktop.config["ring_button"], "pressed": True})
        window.desktop.open_ring.assert_called_once_with(from_button=True)
        assert _control_window(application, demo=True) is window
        window.present()
        assert window.get_visible()
        assert window.route == "point"
        assert window.selected_target == "pointer"
        assert window.setting_widgets[("dpi", None)][0] is control
        window.backend.scan.assert_not_called()
    finally:
        window.shutdown()
        window.destroy()


def test_close_without_enabled_integration_exits_and_destroys_hidden_ring(window):
    ring = Gtk.Window(application=window.get_application())
    window.desktop.ring = ring
    ring.hide_ring = Mock()
    ring.dismiss = Mock()
    application = window.get_application()
    assert not window.desktop.requested_enabled
    assert window.on_close()
    assert window.closed and window.desktop.closed
    assert window not in application.get_windows()
    assert ring not in application.get_windows()


def test_quit_and_disabled_background_wait_for_listener_restoration(window, monkeypatch):
    window.desktop.requested_enabled = True
    window.desktop.config["background"] = False
    wait = Mock()
    monkeypatch.setattr(window.desktop, "wait_stopped", wait)
    application = window.get_application()
    window.on_close()
    assert window.quitting and not window.closed
    assert not window.get_sensitive()
    assert window in application.get_windows()
    wait.assert_called_once()
    submit = Mock()
    monkeypatch.setattr(window.executor, "submit", submit)
    window.job(lambda: None, lambda _: None, "Periodic refresh")
    window.hardware_job(lambda: None, lambda _: None, "Write requested while quitting")
    submit.assert_not_called()
    window.request_quit()
    assert wait.call_count == 1
    wait.call_args.args[0](True)
    assert window.closed and window.desktop.closed
    assert window not in application.get_windows()


def test_explicit_quit_after_background_close_stops_integration(window, monkeypatch):
    window.desktop.requested_enabled = True
    window.on_close()
    wait = Mock()
    monkeypatch.setattr(window.desktop, "wait_stopped", wait)
    window.request_quit()
    assert window.quitting and not window.closed
    wait.call_args.args[0](True)
    assert window.closed
    assert not window.desktop.requested_enabled


def test_cancelled_quit_preserves_editor_draft_and_does_not_arm_later_close(window, monkeypatch):
    from mx4_linux.desktop_editor import DesktopEditor

    editor = DesktopEditor(window, window.desktop.store, lambda: None)
    window.desktop.editor = editor
    editor.dirty = True
    editor.present()
    wait = Mock()
    monkeypatch.setattr(window.desktop, "wait_stopped", wait)
    try:
        window.request_quit()
        assert editor.close_dialog is not None
        editor.close_dialog.response("cancel")
        assert editor.dirty and editor.get_visible()
        assert not window.quitting
        wait.assert_not_called()
        editor.allow_close = True
        editor.close()
        wait.assert_not_called()
    finally:
        editor.destroy()
        window.desktop.editor = None


def test_discarding_editor_draft_completes_explicit_quit(window, monkeypatch):
    from mx4_linux.desktop_editor import DesktopEditor

    editor = DesktopEditor(window, window.desktop.store, lambda: None)
    window.desktop.editor = editor
    editor.dirty = True
    editor.present()
    wait = Mock()
    monkeypatch.setattr(window.desktop, "wait_stopped", wait)
    try:
        window.request_quit()
        editor.close_dialog.response("discard")
        assert window.quitting
        wait.assert_called_once()
        wait.call_args.args[0](True)
        assert window.closed
    finally:
        editor.destroy()


def test_confirmed_edit_updates_existing_widget_without_scan(window):
    dropdown = window.setting_widgets[("dpi", None)][0]
    dropdown.set_selected(3)
    settle(window)
    assert setting(window, "dpi")["value"] == 1600
    assert window.setting_widgets[("dpi", None)][0] is dropdown
    window.backend.scan.assert_not_called()


def test_failed_toggle_refreshes_uncertain_hardware_state_without_retry(window):
    window.backend.write = Mock(side_effect=BackendError("Mouse disconnected"))
    window.backend.scan = Mock(return_value={"ok": True, "devices": [window.backend.device], "diagnostics": []})
    switch = window.setting_widgets[("hires-smooth-invert", None)][0]
    switch.set_active(True)
    settle(window)
    assert not window.setting_widgets[("hires-smooth-invert", None)][0].get_active()
    assert setting(window, "hires-smooth-invert")["value"] is False
    assert "Mouse disconnected" in window.status.get_text()
    window.backend.write.assert_called_once()
    window.backend.scan.assert_called_once()


def test_related_wheel_readback_updates_controls_without_another_write(window):
    window.backend.write = Mock(return_value={"ok": True, "value": 1, "values": {"smart-shift": 0}})
    window.setting_widgets[("scroll-ratchet", None)][0].set_selected(0)
    settle(window)
    assert setting(window, "smart-shift")["value"] == 0
    assert window.setting_widgets[("smart-shift", None)][0].get_value_as_int() == 0
    assert window.wheel.free_spin
    window.backend.write.assert_called_once()
    window.backend.scan.assert_not_called()


def test_save_profile_uses_confirmed_settings_without_scan(window):
    entry = None
    def find(widget):
        nonlocal entry
        if isinstance(widget, Gtk.Entry):
            entry = widget
        child = widget.get_first_child()
        while child:
            find(child)
            child = child.get_next_sibling()
    find(window.profile_controls)
    entry.set_text("Work")
    entry.emit("activate")
    settle(window)
    profile = window.store.read()["Work"]
    assert profile["settings"]["dpi"] == 1000
    assert "haptic-play" not in profile["settings"]
    window.backend.scan.assert_not_called()


def test_hardware_job_keeps_action_cancellation_available(window):
    window.desktop.action_busy = True
    window.change(setting(window, "haptic-level"), 60)
    assert window.cancel_action.is_sensitive()
    assert not window.controls.is_sensitive()
    settle(window)


def test_device_job_reenables_integration_in_visible_editor(window, monkeypatch):
    import threading
    from mx4_linux.desktop_editor import DesktopEditor

    monkeypatch.setattr(window, "demo", False)
    editor = DesktopEditor(window, window.desktop.store, lambda: None)
    window.desktop.editor = editor
    release = threading.Event()
    try:
        editor.set_visible(True)
        assert editor.integration_toggle.get_sensitive()

        def work():
            assert release.wait(3)

        window.job(work, lambda _result: None, "Reading settings…")
        assert not editor.integration_toggle.get_sensitive()
        release.set()
        settle(window)
        assert editor.integration_toggle.get_sensitive()
        assert editor.integration_toggle.get_label() == "Enable"
    finally:
        release.set()
        if window.busy:
            settle(window)
        window.desktop.editor = None
        editor.close()


def test_unchanged_value_does_not_write(window):
    window.backend.write = Mock()
    window.change(setting(window, "dpi"), 1000)
    assert not window.busy
    window.backend.write.assert_not_called()


def test_failed_refresh_after_uncertain_write_clears_stale_profile_state(window):
    window.backend.scan = Mock(side_effect=BackendError("Mouse still unavailable"))
    window.refresh_after_write("Profile partly applied")
    settle(window)
    assert window.current is None
    assert window.controls.get_first_child() is None
    assert not window.wheel.get_visible()
    assert not window.desktop_toggle.get_sensitive()


def test_uncertain_related_readback_refreshes_before_saving_profiles(window):
    window.backend.write = Mock(return_value={"ok": True, "value": 1, "refresh_required": True})
    window.backend.scan = Mock(side_effect=BackendError("Related settings unavailable"))
    window.change(setting(window, "scroll-ratchet"), 1)
    settle(window)
    window.backend.scan.assert_called_once()
    assert window.current is None


def test_battery_tick_is_lightweight_and_failure_clears_old_percent(window):
    window.status.set_text("Profile saved.")
    window.backend.battery = Mock(side_effect=BackendError('asleep'))
    window.refresh_battery()
    assert window.status.get_text() == "Profile saved."
    settle(window)
    window.backend.battery.assert_called_once_with('demo', 'demo:mx-master-4')
    assert window.current['battery_percent'] is None
    assert window.current['battery_observed_at'] is None
    assert window.status.get_text() == "Profile saved."
    assert window.shell.device_battery.get_text() == "Battery unavailable"
    window.backend.scan.assert_not_called()


def test_battery_refresh_updates_labels_without_replacing_operation_notice(window):
    window.status.set_text("Sensitivity saved.")
    window.backend.battery = Mock(return_value={"battery": "Battery: 75%", "battery_percent": 75,
                                               "battery_observed_at": 12345})
    window.refresh_battery()
    assert window.status.get_text() == "Sensitivity saved."
    settle(window)
    assert window.current["battery_percent"] == 75
    assert window.current["battery_observed_at"] == 12345
    assert window.shell.device_battery.get_text() == "Battery: 75%"
    assert "Battery: 75%" in window.shell.home_battery.get_text()
    assert window.status.get_text() == "Sensitivity saved."
    assert not window.spinner.get_visible()
    window.backend.scan.assert_not_called()


def test_escape_closes_inspector_then_returns_to_previous_page(window):
    window.navigate("buttons")
    window.navigate("point")
    window.select_target("pointer")
    assert window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "point" and window.selected_target is None
    assert window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "buttons"
    assert window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "home"
    assert not window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert not window.closed
    window.backend.scan.assert_not_called()


def test_back_restores_previous_inspector_after_opening_another_page(window):
    window.navigate("point")
    window.select_target("pointer")
    window.navigate("profiles")
    window.go_back()
    assert window.route == "point" and window.selected_target == "pointer"
    assert window.shell.inspector_stack.get_visible_child_name() == "pointer"


def test_escape_returns_from_configuration_to_device_settings(window):
    window.navigate("settings")
    window.navigate("configuration")
    assert window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "settings"
    assert window.shell.inspector_stack.get_visible_child_name() == "device-settings"
    assert window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "home"


def test_dismissing_device_settings_returns_to_previous_menu_without_loop(window):
    window.navigate("buttons")
    window.navigate("settings")
    window.close_inspector()
    assert window.route == "buttons"
    window.go_back()
    assert window.route == "home"


def test_escape_ignores_modifiers_and_other_keys(window):
    window.navigate("point")
    assert not window._key_pressed(None, Gdk.KEY_Escape, 0, Gdk.ModifierType.CONTROL_MASK)
    assert not window._key_pressed(None, Gdk.KEY_Left, 0, 0)
    assert window.route == "point"


def test_escape_leaves_modal_dialog_in_control(window):
    window.navigate("point")
    dialog = Gtk.Window(transient_for=window, modal=True)
    try:
        dialog.set_visible(True)
        assert not window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
        assert window.route == "point"
        assert dialog.get_visible()
    finally:
        dialog.destroy()


def test_escape_leaves_focused_native_popover_in_control(window, monkeypatch):
    window.navigate("point")
    popover = window.shell.utility_menu.get_popover()
    monkeypatch.setattr(window, "get_focus", lambda: popover.get_child().get_first_child())
    assert not window._key_pressed(None, Gdk.KEY_Escape, 0, 0)
    assert window.route == "point"


def test_remember_opt_in_and_confirmed_changes_preserve_target(window):
    window.remember_current(True)
    settle(window)
    window.setting_widgets[('dpi', None)][0].set_selected(3)
    settle(window)
    assert window.remembered.get(window.current, demo=True)['settings']['dpi'] == 1600
    window.remember_current(False)
    settle(window)
    assert window.remembered.get(window.current, demo=True) is None
    window.backend.scan.assert_not_called()


def test_switch_waits_for_restoration_and_cancel_invalidates_pending_request(window):
    pending = []
    window.desktop.wait_stopped = lambda callback, **_kw: pending.append(callback)
    window.backend.switch_host = Mock(return_value={'message': 'Switch requested; mouse may disconnect.'})
    window.request_host_switch(1)
    assert pending and not window.backend.switch_host.called
    window.cancel_hardware()
    pending[0](True)
    assert not window.backend.switch_host.called


@pytest.mark.parametrize('restored', [False, None])
def test_unconfirmed_restoration_prevents_computer_switch(window, restored):
    window.desktop.wait_stopped = lambda callback, **_kw: callback(restored)
    window.backend.switch_host = Mock()
    window.request_host_switch(1)
    assert not window.backend.switch_host.called
    assert 'not confirmed' in window.status.get_text()


def test_valid_switch_stays_unconfirmed_and_does_not_change_channel(window):
    window.backend.switch_host = Mock(return_value={'message': 'Switch requested; mouse may disconnect.'})
    window.request_host_switch(1)
    settle(window)
    window.backend.switch_host.assert_called_once_with('demo', 1, 'demo:mx-master-4')
    assert window.current['easy_switch']['current'] == 0
    assert window.status.get_text() == 'Switch requested; mouse may disconnect.'


def test_native_remap_waits_for_restoration_before_any_write(window):
    pending = []
    window.desktop.wait_stopped = lambda callback, **_kw: pending.append(callback)
    window.backend.write = Mock(return_value={'ok': True, 'value': 86})
    mapping = setting(window, 'reprogrammable-keys')
    window.change(mapping, 86, 83)
    window.backend.write.assert_not_called()
    pending[0](True)
    settle(window)
    window.backend.write.assert_called_once()
    assert mapping['value']['83'] == 86


def test_profile_operation_resumes_only_after_matching_refresh(window):
    from copy import deepcopy
    window.desktop.requested_enabled = True
    window.desktop.target_identity = window.current['stable_id']
    window.desktop.wait_stopped = lambda callback, **_kw: callback(True)
    window.desktop.start = Mock()
    window.backend.scan = Mock(return_value={'ok': True, 'devices': [deepcopy(window.current)], 'diagnostics': []})
    window.hardware_job(lambda: 1, lambda count: window.refresh_after_write(f'Applied {count} changes.'), 'Applying…')
    settle(window)
    window.desktop.start.assert_called_once_with(automatic=True)


def test_profile_refresh_failure_does_not_resume_integration(window):
    window.desktop.requested_enabled = True
    window.desktop.target_identity = window.current['stable_id']
    window.desktop.wait_stopped = lambda callback, **_kw: callback(True)
    window.desktop.start = Mock()
    window.backend.scan = Mock(side_effect=BackendError('Readback unavailable'))
    window.hardware_job(lambda: 1, lambda _count: window.refresh_after_write('Applied.'), 'Applying…')
    settle(window)
    window.desktop.start.assert_not_called()


def test_unknown_physical_identity_prevents_setting_write(window):
    window.demo = False
    window.current['stable_id'] = None
    window.backend.write = Mock()
    window.change(setting(window, 'dpi'), 1600)
    window.backend.write.assert_not_called()
    assert 'verify its identity' in window.status.get_text()


@pytest.mark.parametrize('refresh_result', ['different-unit', 'diagnostics', 'manual-stop'])
def test_profile_refresh_never_resumes_on_stale_or_uncertain_result(window, refresh_result):
    from copy import deepcopy
    import threading
    release = threading.Event()
    scan_started = threading.Event()
    device = deepcopy(window.current)
    diagnostics = []
    if refresh_result == 'different-unit':
        device['stable_id'] = 'demo:another-mouse'
    if refresh_result == 'diagnostics':
        diagnostics = [{'message': 'One setting was unavailable'}]
    window.desktop.requested_enabled = True
    window.desktop.target_identity = window.current['stable_id']
    window.desktop.wait_stopped = lambda callback, **_kw: callback(True)
    window.desktop.start = Mock()
    def scan():
        scan_started.set()
        assert release.wait(2)
        return {'ok': True, 'devices': [device], 'diagnostics': diagnostics}
    window.backend.scan = Mock(side_effect=scan)
    window.hardware_job(lambda: 1, lambda _count: window.refresh_after_write('Applied.'), 'Applying…')
    context = GLib.MainContext.default()
    deadline = monotonic() + 2
    while not scan_started.is_set() and monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        sleep(.001)
    assert scan_started.is_set()
    window.desktop.start.assert_not_called()
    if refresh_result == 'manual-stop':
        window.desktop.stop()
    release.set()
    settle(window)
    window.desktop.start.assert_not_called()


@pytest.mark.parametrize('restored', [False, None])
def test_automatic_recovery_cannot_bypass_unconfirmed_listener_stop(window, restored):
    window.desktop.session.process = object()
    window.desktop.restoration_confirmed = restored
    window.backend.recover = Mock()
    try:
        window.recover_current(replay=True, automatic=True)
        window.backend.recover.assert_not_called()
        assert not window.busy
    finally:
        window.desktop.session.process = None


def test_ownership_conflict_blocks_automatic_gui_recovery_until_explicit_recover(window):
    window.desktop.reacquire_blocked = True
    window.desktop.restoration_confirmed = True
    window.backend.recover = Mock(return_value={'ok': True, 'restored': True})
    window.recover_current(automatic=True)
    window.backend.recover.assert_not_called()
    assert not window.busy
    window.recover_current()
    settle(window)
    window.backend.recover.assert_called_once()
    assert window.desktop.reacquire_blocked is False


def test_cancel_after_first_confirmed_profile_write_keeps_partial_count_without_stale_callbacks(window):
    import threading
    from mx4_linux.profiles import apply_profile
    first_write, release = threading.Event(), threading.Event()
    original = window.backend.write
    writes = []
    done, failed = Mock(), Mock()
    def write(*args, **kwargs):
        writes.append(args)
        result = original(*args, **kwargs)
        if len(writes) == 1:
            first_write.set()
            assert release.wait(3)
        return result
    window.backend.write = write
    profile = {'model': 'MX Master 4', 'demo': True, 'settings': {'dpi': 1600, 'haptic-level': 60}}
    device = window.current
    window.hardware_job(lambda: apply_profile(window.backend, device, profile, demo=True,
                                              cancelled=window.hardware_cancelled.is_set),
                        done, 'Applying profile…', failed=failed)
    context = GLib.MainContext.default()
    deadline = monotonic() + 3
    while not first_write.is_set() and monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        sleep(.001)
    assert first_write.is_set()
    window.cancel_hardware()
    release.set()
    settle(window)
    assert len(writes) == 1
    assert '1/2' in window.status.get_text()
    assert window.current is None and window.setting_widgets == {}
    done.assert_not_called()
    failed.assert_not_called()


def test_stale_success_retains_confirmed_count_without_applying_old_readback(window):
    import threading
    started, release = threading.Event(), threading.Event()
    done, failed = Mock(), Mock()
    def work():
        started.set()
        assert release.wait(2)
        return 2
    window.job(work, done, 'Applying…', failed=failed)
    assert started.wait(1)
    window.cancel_hardware()
    release.set()
    settle(window)
    assert '2 confirmed changes' in window.status.get_text()
    assert window.current is None and window.setting_widgets == {}
    done.assert_not_called()
    failed.assert_not_called()

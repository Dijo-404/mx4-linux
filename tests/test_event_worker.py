"""Exercise the real listener and Solaar key setters without accessing hidraw."""

import io
import json
import os
import queue
import signal
import struct
import subprocess
import sys
import threading
from types import SimpleNamespace
from unittest.mock import Mock, patch

import pytest
from logitech_receiver import hidpp20

from mx4_linux import event_worker as worker
from mx4_linux.device_worker import _device_id


@pytest.fixture(autouse=True)
def private_reporting_state(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))


FEATURE = 0x1B04
HAPTIC = 0x19B0
INDEX = 9
TARGET = _device_id("/dev/hidraw-test", 255)


def notification(address=0, data=b"\0" * 8, number=255, index=INDEX):
    return SimpleNamespace(devnumber=number, sub_id=index, address=address, data=data)


class FakeDevice:
    def __init__(self):
        self.name, self.number, self.online = "MX Master 4", 255, True
        self.id = self.unitId = "a1b2c3d4"
        self.handle, self.receiver = 23, None
        self.features = {FEATURE: INDEX}
        # Persistent and analytics bits deliberately survive temporary changes.
        self.reporting = {80: (0, 80), 82: (0x104, 83), 416: (0x104, 416)}
        self.writes, self.fail_after_write = [], None
        self.ping = Mock(return_value=True)
        self.keys = [
            hidpp20.ReprogrammableKeyV4(self, i, cid, cid, 0x120, 0, 0, 0) for i, cid in enumerate(self.reporting)
        ]
        self.close = Mock()
        self.feature_request = Mock(side_effect=self._feature_request)

    def _feature_request(self, feature, function, *data):
        if feature == 3 and function == 0:
            return b"\0" + bytes.fromhex(self.id) + b"\0" * 8
        if feature == HAPTIC and function == 0x10:
            return b"\x01\x32\x00"
        assert feature == FEATURE
        payload = bytes(data)
        cid = int.from_bytes(payload[:2])
        flags, mapping = self.reporting[cid]
        if function == 0x20:
            return struct.pack("!HBHB", cid, flags & 255, mapping, flags >> 8)
        assert function == 0x30
        cid, change, remap = struct.unpack("!HBH", payload)
        self.writes.append((cid, change, remap))
        for bit in (1, 4, 16, 64):
            if change & (bit << 1):
                flags = flags | bit if change & bit else flags & ~bit
        self.reporting[cid] = (flags, remap or mapping)
        if self.fail_after_write == len(self.writes):
            raise OSError("write acknowledgement lost")
        return payload


def setup_session():
    dev, commands, events = FakeDevice(), queue.Queue(), []
    api = SimpleNamespace(
        hidpp20=hidpp20,
        hidpp20_constants=SimpleNamespace(SupportedFeature=SimpleNamespace(REPROG_CONTROLS_V4=FEATURE, HAPTIC=HAPTIC)),
        configuration=SimpleNamespace(persister=Mock()),
        hidpp10=SimpleNamespace(set_configuration_pending_flags=Mock()),
        settings_templates=SimpleNamespace(SETTINGS=[], check_feature=Mock()),
    )
    info = SimpleNamespace(path="/dev/hidraw-test", isDevice=True)
    api.base = SimpleNamespace(
        receivers_and_devices=Mock(return_value=[info]),
        open_path=Mock(return_value=23),
        close=Mock(),
        read=Mock(),
        make_notification=Mock(side_effect=lambda *args: notification(args[2][1], args[2][2:], args[1], args[2][0])),
    )

    def factory(low_level, _info):
        low_level.open_path(info.path)
        dev.close.side_effect = lambda: low_level.close(dev.handle)
        return dev

    def read(*_args):
        commands.put({"op": "stop"})
        return None

    api.device = SimpleNamespace(create_device=Mock(side_effect=factory))
    api.receiver = SimpleNamespace(create_receiver=Mock())
    api.base.read.side_effect = read
    return dev, api, commands, events


def run(dev, api, commands, events, **config):
    return worker.run({"device_id": TARGET, **config}, api, commands, events.append)


def test_real_solaar_setters_restore_flags_and_keep_all_mappings():
    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    assert run(dev, api, commands, events, controls=[82, 416])
    assert events == [
        {"type": "ready", "controls": [82, 416], "ring_button": 416, "raw_xy": True},
        {"type": "stopped", "restored": True},
    ]
    assert dev.reporting == before
    assert {cid for cid, _, _ in dev.writes} == {82, 416}
    assert all(remap == 0 for _, _, remap in dev.writes)
    assert dev.handle == 23 and type(dev.handle) is int
    dev.close.assert_called_once()
    api.base.close.assert_called_once_with(23)
    api.configuration.persister.assert_not_called()
    api.hidpp10.set_configuration_pending_flags.assert_not_called()


def test_listener_uses_separate_software_id_for_discovery_events_and_restore():
    dev, api, commands, events = setup_session()
    api.base.SOLAAR_SOFTWARE_ID = 0x0B
    original_request = dev._feature_request
    original_read = api.base.read.side_effect

    def request(*args):
        assert api.base.SOLAAR_SOFTWARE_ID == 0x0D
        return original_request(*args)

    def read(*args):
        assert api.base.SOLAAR_SOFTWARE_ID == 0x0D
        return original_read(*args)

    dev.feature_request.side_effect = request
    api.base.read.side_effect = read
    dev.ping.side_effect = lambda: api.base.SOLAAR_SOFTWARE_ID == 0x0D
    assert run(dev, api, commands, events)
    assert api.base.SOLAAR_SOFTWARE_ID == 0x0B
    assert dev.reporting[416] == (0x104, 416)


def test_hidpp_enable_failure_is_readable_and_still_stops_without_ready():
    from logitech_receiver.exceptions import FeatureCallError

    dev, api, commands, events = setup_session()
    # A live reporting read fails before the worker writes any flags.
    original = dev._feature_request

    def request(feature, function, *args):
        if feature == FEATURE and function == 0x20:
            raise FeatureCallError(number=2, request=2893, error=5, params=b"\x00")
        return original(feature, function, *args)

    dev.feature_request.side_effect = request
    assert not run(dev, api, commands, events)
    assert not dev.writes
    assert not any(event["type"] == "ready" for event in events)
    assert events[0] == {
        "type": "error",
        "message": "The mouse rejected this request with a device-specific error. (HID++ error 0x05, request 0x0B4D)",
    }
    assert events[-1] == {"type": "stopped", "restored": True}


def test_preexisting_diversion_and_raw_motion_remain_enabled_without_writes():
    dev, api, commands, events = setup_session()
    dev.reporting[416] = (0x115, 416)
    assert run(dev, api, commands, events)
    assert dev.writes == []
    assert dev.reporting[416] == (0x115, 416)


@pytest.mark.parametrize(
    "config",
    [
        {"controls": [80]},
        {"controls": [81]},
        {"controls": [416, 416]},
        {"controls": [True]},
        {"controls": []},
        {"controls": "416"},
        {"raw_xy": 1},
        {"ring_button": True},
        {"controls": [82]},
        {"device_id": "/dev/untrusted"},
    ],
)
def test_invalid_request_never_changes_any_device(config):
    dev, api, commands, events = setup_session()
    assert not run(dev, api, commands, events, **config)
    assert dev.writes == []
    assert events[0]["type"] == "error"
    assert events[-1] == {"type": "stopped", "restored": None}


@pytest.mark.parametrize("bad_flags", [0, 0x20, 0x1A0])
def test_all_control_capabilities_checked_before_first_write(bad_flags):
    dev, api, commands, events = setup_session()
    dev.keys[-1]._flags = bad_flags
    assert not run(dev, api, commands, events, controls=[82, 416])
    assert not dev.writes
    assert not any(event["type"] == "ready" for event in events)


def test_acknowledgement_failure_after_firmware_change_still_restores():
    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    dev.fail_after_write = 2  # Raw XY changed but acknowledgement was lost.
    assert not run(dev, api, commands, events)
    assert dev.reporting == before
    assert events[-2]["type"] == "error"
    assert not any(event["type"] == "ready" for event in events)
    dev.close.assert_called_once()


def test_failed_live_snapshot_never_accepts_solaar_fallback_defaults():
    dev, api, commands, events = setup_session()
    dev.feature_request.side_effect = lambda feature, function, *args: (
        dev._feature_request(feature, function, *args) if feature == 3 else None
    )
    assert not run(dev, api, commands, events)
    assert dev.writes == []
    assert "No live reporting reply" in events[0]["message"]


def test_live_readback_required_before_ready_and_restored_after_timeout():
    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    original = dev._feature_request
    reads = []

    def requests(feature, function, *data):
        if function == 0x20:
            reads.append(True)
            if len(reads) == 2:
                return None
        return original(feature, function, *data)

    dev.feature_request.side_effect = requests
    assert not run(dev, api, commands, events)
    assert dev.reporting == before
    assert not any(event["type"] == "ready" for event in events)


def test_button_edges_motion_filtering_and_release_on_stop():
    dev, api, commands, events = setup_session()
    packets = iter(
        [
            (17, 255, bytes([INDEX, 0]) + struct.pack("!4H", 416, 82, 0, 0) + b"\0" * 8),
            (17, 255, bytes([INDEX, 0]) + struct.pack("!4H", 416, 82, 0, 0) + b"\0" * 8),
            (17, 1, bytes([INDEX, 0]) + b"\0" * 16),  # Another paired mouse.
            (17, 255, bytes([INDEX + 1, 0]) + b"\0" * 16),
            (17, 255, bytes([INDEX, 16]) + struct.pack("!hh", -314, 107) + b"\0" * 12),
            (17, 255, bytes([INDEX, 0]) + struct.pack("!4H", 82, 0, 0, 0) + b"\0" * 8),
            (17, 255, bytes([INDEX, 16]) + struct.pack("!hh", 1, 1) + b"\0" * 12),
        ]
    )

    def read(*_args):
        try:
            return next(packets)
        except StopIteration:
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events, controls=[82, 416])
    assert events[1:-1] == [
        {"type": "button", "control": 82, "pressed": True},
        {"type": "button", "control": 416, "pressed": True},
        {"type": "motion", "dx": -314, "dy": 107},
        {"type": "button", "control": 416, "pressed": False},
        {"type": "button", "control": 82, "pressed": False, "cancelled": True},
    ]


def test_decoder_ignores_malformed_data_and_non_notification_addresses():
    events = []
    decoder = worker._Decoder(255, INDEX, [416], 416, True, events.append)
    decoder.active = True
    decoder(notification(data=struct.pack("!4H", 416, 0, 0, 0)))
    for data in (b"", b"\0", b"\0" * 9, b"\0" * 18, b"\0" * 15 + b"\1", b"\0" * 10):
        decoder(notification(data=data))
    for data in (b"\0", b"\0" * 6, b"\0" * 15 + b"\1"):
        decoder(notification(address=16, data=data))
    decoder(notification(address=8))  # Solaar software-ID request reply.
    assert decoder.held == {416}
    assert events == [{"type": "button", "control": 416, "pressed": True}]


def test_cleanup_releases_are_cancelled_once_and_disable_later_notifications():
    events = []
    decoder = worker._Decoder(255, INDEX, [82, 416], 416, True, events.append)
    decoder.active = True
    decoder(notification(data=struct.pack("!4H", 416, 82, 0, 0)))
    decoder.release()
    decoder.release()
    decoder(notification(data=struct.pack("!4H", 416, 82, 0, 0)))
    assert not decoder.active and not decoder.held
    assert events[-2:] == [
        {"type": "button", "control": 82, "pressed": False, "cancelled": True},
        {"type": "button", "control": 416, "pressed": False, "cancelled": True},
    ]
    assert len(events) == 4


def test_haptic_request_notifications_use_same_decoder_and_are_not_swallowed():
    dev, api, commands, events = setup_session()
    setting = SimpleNamespace(choices=[0, 1])

    def play(value, save=True):
        assert value == 1 and save is False
        dev.handle.notifications_hook(notification(data=struct.pack("!4H", 416, 0, 0, 0)))
        dev.handle.notifications_hook(notification(address=16, data=struct.pack("!hh", 8, -5)))
        return value

    setting.write = Mock(side_effect=play)
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    commands.put({"op": "haptic", "waveform": 1})
    assert run(dev, api, commands, events)
    assert events[1:-1] == [
        {"type": "button", "control": 416, "pressed": True},
        {"type": "motion", "dx": 8, "dy": -5},
        {"type": "button", "control": 416, "pressed": False, "cancelled": True},
    ]


@pytest.mark.parametrize("failure", ["discovery", "playback", "no-acknowledgement", "unsupported"])
def test_optional_haptic_failure_warns_once_and_keeps_button_and_motion_events(failure):
    from logitech_receiver.exceptions import FeatureCallError

    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    rejection = FeatureCallError(number=2, request=2893, error=5, params=b"\x00")
    setting = SimpleNamespace(choices=[0], write=Mock(return_value=0))
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    if failure == "discovery":
        api.settings_templates.check_feature.side_effect = rejection
    elif failure == "playback":
        setting.write.side_effect = rejection
    elif failure == "no-acknowledgement":
        setting.write.return_value = None
    else:
        api.settings_templates.check_feature.return_value = None

    def read(*_args):
        assert dev.reporting[416][0] & 0x11 == 0x11
        dev.handle.notifications_hook(notification(data=struct.pack("!4H", 416, 0, 0, 0)))
        dev.handle.notifications_hook(notification(address=16, data=struct.pack("!hh", 8, -5)))
        commands.put({"op": "stop"})

    api.base.read.side_effect = read
    for _ in range(3):
        commands.put({"op": "haptic", "waveform": 0})
    assert run(dev, api, commands, events)
    assert [event["type"] for event in events] == ["ready", "warning", "button", "motion", "button", "stopped"]
    warning = events[1]
    assert warning["source"] == "haptic"
    assert "Mouse integration remains enabled" in warning["message"]
    if failure in ("discovery", "playback"):
        assert "HID++ error 0x05, request 0x0B4D" in warning["message"]
        assert "'params'" not in warning["message"]
    assert events[2:4] == [
        {"type": "button", "control": 416, "pressed": True},
        {"type": "motion", "dx": 8, "dy": -5},
    ]
    assert events[-1] == {"type": "stopped", "restored": True}
    assert dev.reporting == before
    api.settings_templates.check_feature.assert_called_once()
    assert setting.write.call_count == int(failure in ("playback", "no-acknowledgement"))


@pytest.mark.parametrize("invalid", [True, -1, 256, 2])
def test_invalid_haptic_waveform_does_not_block_later_valid_feedback(invalid):
    dev, api, commands, events = setup_session()
    setting = SimpleNamespace(choices=[1], write=Mock(return_value=1))
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    commands.put({"op": "haptic", "waveform": invalid})
    commands.put({"op": "haptic", "waveform": 1})
    assert run(dev, api, commands, events)
    assert [event["type"] for event in events] == ["ready", "warning", "stopped"]
    setting.write.assert_called_once_with(1, save=False)


@pytest.mark.parametrize("status", [b"\x00\x32\x00", None, b"\x01"])
def test_haptic_disabled_or_unreadable_status_never_plays_or_changes_hardware_settings(status):
    dev, api, commands, events = setup_session()
    setting = SimpleNamespace(choices=[0], write=Mock(return_value=0))
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    original = dev._feature_request

    def request(feature, function, *data):
        if feature == HAPTIC:
            assert function == 0x10 and not data  # Only the documented state GET is allowed.
            return status
        return original(feature, function, *data)

    dev.feature_request.side_effect = request
    for _ in range(2):
        commands.put({"op": "haptic", "waveform": 0})
    assert run(dev, api, commands, events)
    assert [event["type"] for event in events] == ["ready", "warning", "stopped"]
    assert "Mouse integration remains enabled" in events[1]["message"]
    assert ("turned off on the mouse" if status and len(status) >= 2 else "did not report") in events[1]["message"]
    setting.write.assert_not_called()
    assert len([call for call in dev.feature_request.call_args_list if call.args[0] == HAPTIC]) == 1


def haptic_session():
    dev, api, commands, events = setup_session()
    setting = SimpleNamespace(choices=[0], write=Mock(return_value=0))
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    return dev, api, commands, events, setting


def run_haptic_steps(monkeypatch, dev, api, commands, events, steps, **config):
    """Request one pulse per (time, action) step on a fake clock, then stop."""
    clock, pending = [1000.0], list(steps)
    monkeypatch.setattr(worker, "time", SimpleNamespace(monotonic=lambda: clock[0]))

    def read(*_args):
        if not pending:
            commands.put({"op": "stop"})
            return
        clock[0], action = pending.pop(0)
        if action:
            action()
        commands.put({"op": "haptic", "waveform": 0})

    api.base.read.side_effect = read
    return run(dev, api, commands, events, **config)


def test_one_lost_haptic_identity_reply_skips_only_that_pulse(monkeypatch):
    dev, api, commands, events, setting = haptic_session()
    original, lost = dev._feature_request, [False]

    def request(feature, function, *data):
        if feature == 3 and lost[0]:
            lost[0] = False
            return None
        return original(feature, function, *data)

    dev.feature_request.side_effect = request
    assert run_haptic_steps(
        monkeypatch,
        dev,
        api,
        commands,
        events,
        [(1000, lambda: lost.__setitem__(0, True)), (1001, setting.write.assert_not_called), (1003, None)],
    )
    assert [event["type"] for event in events] == ["ready", "warning", "warning", "stopped"]
    assert "Mouse identity is unavailable" in events[1]["message"]
    assert events[-1] == {"type": "stopped", "restored": True}
    setting.write.assert_called_once_with(0, save=False)


@pytest.mark.parametrize("played_before", [False, True])
def test_raising_haptic_level_from_zero_restores_pulses_in_the_same_session(monkeypatch, played_before):
    dev, api, commands, events, setting = haptic_session()
    level, original = [60 if played_before else 0], dev._feature_request

    def request(feature, function, *data):
        if feature == HAPTIC:
            return bytes((bool(level[0]), level[0] or 50, 0))
        return original(feature, function, *data)

    def play(value, save):
        if not level[0]:
            raise RuntimeError("Playback rejected while disabled")
        return value

    dev.feature_request.side_effect = request
    setting.write.side_effect = play
    off, on = lambda: level.__setitem__(0, 0), lambda: level.__setitem__(0, 60)
    steps = [(1000, None)] if played_before else []
    steps += [(1001, off), (1002, None), (1005, None), (1006, on), (1008, None)]
    assert run_haptic_steps(monkeypatch, dev, api, commands, events, steps)
    # One warning for the outage, not one per hover; the last pulse plays and replaces it.
    assert [event["type"] for event in events] == ["ready", "warning", "warning", "stopped"]
    assert events[2]["source"] == "haptic" and "available again" in events[2]["message"]
    assert setting.write.call_count == (3 if played_before else 1)
    assert events[-1] == {"type": "stopped", "restored": True}


@pytest.mark.parametrize("answered", [True, False])
def test_only_a_confirmed_missing_haptic_feature_is_never_retried(monkeypatch, answered):
    dev, api, commands, events, _setting = haptic_session()
    api.settings_templates.check_feature.return_value = None
    if answered:
        dev.features[HAPTIC] = False  # Solaar records an absent feature; a lost reply leaves no entry.
    assert run_haptic_steps(monkeypatch, dev, api, commands, events, [(1000, None), (1010, None), (1020, None)])
    assert [event["type"] for event in events] == ["ready", "warning", "stopped"]
    assert api.settings_templates.check_feature.call_count == (1 if answered else 3)


def test_wake_retries_haptic_feedback_without_waiting(monkeypatch):
    dev, api, commands, events, setting = haptic_session()
    setting.write.side_effect = [None, 0]
    dev.ping.side_effect = [True, False] + [True] * 10  # Discovery pings first.
    monkeypatch.setattr(worker, "_HAPTIC_RETRY_SECONDS", 1000)
    # The first pulse fails, 1006 finds the mouse asleep and 1008 wakes it before the last pulse.
    assert run_haptic_steps(monkeypatch, dev, api, commands, events, [(1000, None), (1006, None), (1008, None)])
    assert setting.write.call_count == 2


@pytest.mark.parametrize("stage", ["discovery", "playback"])
def test_haptic_path_never_downgrades_reporting_ownership_conflicts(stage):
    dev, api, commands, events = setup_session()
    setting = SimpleNamespace(choices=[0], write=Mock(return_value=0))
    api.settings_templates.SETTINGS = [SimpleNamespace(name="haptic-play")]
    api.settings_templates.check_feature.return_value = setting
    operation = api.settings_templates.check_feature if stage == "discovery" else setting.write
    operation.side_effect = worker.OwnershipConflict("Reporting ownership changed.")
    commands.put({"op": "haptic", "waveform": 0})
    assert not run(dev, api, commands, events)
    assert events[1] == {"type": "error", "reason": "ownership-conflict", "message": "Reporting ownership changed."}
    assert not any(event["type"] == "warning" for event in events)
    assert events[-1] == {"type": "stopped", "restored": True}


def test_eof_command_reader_and_malformed_command_are_handled():
    dev, api, commands, events = setup_session()
    worker._read_commands(io.BytesIO(b"{bad\n[]\n"), commands)
    assert run(dev, api, commands, events)
    assert [event["type"] for event in events] == ["ready", "error", "error", "stopped"]
    assert dev.reporting[416] == (0x104, 416)


def test_sigterm_uses_normal_restore_path_and_restores_signal_handlers():
    dev, api, commands, events = setup_session()
    stop = threading.Event()
    old_handler = signal.getsignal(signal.SIGTERM)

    def read(*_args):
        signal.getsignal(signal.SIGTERM)(signal.SIGTERM, None)

    api.base.read.side_effect = read
    with worker._stop_signals(stop):
        assert worker.run({"device_id": TARGET}, api, commands, events.append, stop)
    assert signal.getsignal(signal.SIGTERM) == old_handler
    assert dev.reporting[416] == (0x104, 416)
    assert events[-1] == {"type": "stopped", "restored": True}


def test_unplug_reports_error_and_attempts_all_restoration():
    dev, api, commands, events = setup_session()
    api.base.read.side_effect = OSError("receiver unplugged")
    assert not run(dev, api, commands, events)
    assert dev.reporting[416] == (0x104, 416)
    assert "unplugged" in events[-2]["message"]
    dev.close.assert_called_once()


def test_cleanup_failure_is_reported_and_other_controls_still_restore():
    dev, api, commands, events = setup_session()
    original = dev._feature_request

    def requests(feature, function, *data):
        # Firmware accepts enabling diversion, but refuses its restoration on
        # the ring. RawXY and the other selected control must still restore.
        if function == 0x30 and bytes(data) == struct.pack("!HBH", 416, 2, 0):
            raise OSError("firmware unavailable")
        return original(feature, function, *data)

    dev.feature_request.side_effect = requests
    assert not run(dev, api, commands, events, controls=[82, 416])
    assert dev.reporting[82] == (0x104, 83)
    assert not dev.reporting[416][0] & 16
    assert "Could not restore mouse reporting" in events[-2]["message"]
    assert events[-1] == {"type": "stopped", "restored": False}
    dev.close.assert_called_once()


def test_receiver_handle_is_retained_and_owns_child_notifications():
    dev, api, commands, events = setup_session()
    receiver = SimpleNamespace(handle=23)
    dev.receiver, dev.handle = receiver, None
    info = SimpleNamespace(path="/dev/hidraw-test", isDevice=False)
    api.base.receivers_and_devices.return_value = [info]

    class Receiver:
        handle = 23

        def count(self):
            return 1

        def __getitem__(self, number):
            return dev if number == 1 else None

        def close(self):
            api.base.close(self.handle)

    receiver = Receiver()
    dev.receiver, dev.number = receiver, 1

    def factory(low_level, _info):
        low_level.open_path(info.path)
        return receiver

    def read(handle, _timeout):
        assert handle is receiver.handle
        handle.notifications_hook(notification(number=1, data=struct.pack("!4H", 416, 0, 0, 0)))
        commands.put({"op": "stop"})

    api.receiver.create_receiver.side_effect = factory
    api.base.read.side_effect = read
    assert worker.run({"device_id": _device_id(info.path, 1)}, api, commands, events.append)
    assert receiver.handle == 23 and type(receiver.handle) is int
    assert dev.handle is None
    assert events[1:-1] == [
        {"type": "button", "control": 416, "pressed": True},
        {"type": "button", "control": 416, "pressed": False, "cancelled": True},
    ]
    api.base.close.assert_called_once_with(23)


@pytest.mark.parametrize("asleep", [False, "unknown-device"])
def test_sleep_keeps_listener_and_wake_reapplies_reset_flags_without_error(asleep):
    from logitech_receiver.exceptions import NoSuchDevice

    if asleep:  # Solaar raises for the receiver's UNKNOWN_DEVICE ping reply.
        asleep = NoSuchDevice(number=1)
    dev, api, commands, events = setup_session()
    dev.ping.side_effect = [True, asleep, asleep] + [True] * 10  # Discovery pings first.
    count = 0

    def read(*_args):
        nonlocal count
        count += 1
        if count == 1:
            dev.handle.notifications_hook(notification(data=struct.pack("!4H", 416, 0, 0, 0)))
        elif count == 2:
            commands.put({"op": "haptic", "waveform": 0})  # Never addressed to a sleeping mouse.
            dev.reporting[416] = (0x104, 416)  # Firmware cleared temporary reporting while asleep.
        elif count == 4:
            assert dev.reporting[416][0] & 0x11 == 0x11
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    with patch.object(worker, "_HEARTBEAT_SECONDS", -1), patch.object(worker, "_WAKE_POLL_SECONDS", -1):
        assert run(dev, api, commands, events)
    assert events[1] == {"type": "button", "control": 416, "pressed": True}
    assert events[2] == {"type": "button", "control": 416, "pressed": False, "cancelled": True}
    assert [e["message"] for e in events if e["type"] == "warning"] == [
        "The mouse is asleep or out of range; its buttons resume when it wakes.",
        "The mouse reconnected; configured buttons are active again.",
    ]
    assert [bool(e.get("reconnected")) for e in events if e["type"] == "warning"] == [False, True]
    assert not any(e["type"] == "error" for e in events)
    assert events[-1] == {"type": "stopped", "restored": True}
    assert dev.reporting[416] == (0x104, 416)


@pytest.mark.parametrize("trigger", ["heartbeat", "link"])
def test_firmware_reset_while_awake_is_reapplied_not_a_conflict(trigger):
    dev, api, commands, events = setup_session()
    count = 0

    def read(*_args):
        nonlocal count
        count += 1
        if count == 1:
            dev.reporting[416] = (0x104, 416)
            if trigger == "link":  # Receiver 0x41: link established for this device number.
                return (0x10, 255, bytes((0x41, 0x10, 0x00, 0x01, 0x02)))
        elif count == 3:
            assert dev.reporting[416][0] & 0x11 == 0x11
            commands.put({"op": "stop"})
        return None

    api.base.read.side_effect = read
    with patch.object(worker, "_HEARTBEAT_SECONDS", -1 if trigger == "heartbeat" else 60):
        assert run(dev, api, commands, events)
    assert any(e["type"] == "warning" and "reconnected" in e["message"] for e in events)
    assert not any(e["type"] == "error" for e in events)
    assert dev.reporting[416] == (0x104, 416)


@pytest.mark.parametrize("lost,asleep,outcome", [(1, False, "kept"), (9, True, "resumed"), (9, False, "stopped")])
def test_lost_heartbeat_reply_waits_for_the_next_ping(lost, asleep, outcome):
    dev, api, commands, events = setup_session()
    original, count, armed = dev._feature_request, 0, False

    def request(feature, function, *data):
        nonlocal lost
        if armed and lost and feature == FEATURE and function == 0x20:
            lost -= 1
            return None
        return original(feature, function, *data)

    def read(*_args):
        nonlocal count, armed, lost
        count += 1
        if count == 1:
            armed = True
        elif count == 2 and asleep:
            dev.ping.return_value = False
        elif count == 3 and asleep:
            dev.ping.return_value, lost = True, 0
        elif count == 6:
            commands.put({"op": "stop"})

    dev.feature_request.side_effect = request
    api.base.read.side_effect = read
    with patch.object(worker, "_HEARTBEAT_SECONDS", -1), patch.object(worker, "_WAKE_POLL_SECONDS", -1):
        assert run(dev, api, commands, events) is (outcome != "stopped")
    assert any(e.get("reconnected") for e in events) is (outcome == "resumed")
    assert [e["message"] for e in events if e["type"] == "error"] == (
        ["No live reporting reply for control 416"] if outcome == "stopped" else []
    )


def test_lost_heartbeat_replies_with_a_good_one_between_them_are_tolerated():
    dev, api, commands, events = setup_session()
    original, count, lose = dev._feature_request, 0, False

    def request(feature, function, *data):
        nonlocal lose
        if lose and feature == FEATURE and function == 0x20:
            lose = False
            return None
        return original(feature, function, *data)

    def read(*_args):
        nonlocal count, lose
        count += 1
        if count in (1, 4):
            lose = True
        elif count == 7:
            assert not lose
            commands.put({"op": "stop"})

    dev.feature_request.side_effect = request
    api.base.read.side_effect = read
    with patch.object(worker, "_HEARTBEAT_SECONDS", -1), patch.object(worker, "_WAKE_POLL_SECONDS", -1):
        assert run(dev, api, commands, events)
    assert not any(e["type"] == "error" for e in events)


def test_link_lost_notification_does_not_trigger_reverification():
    dev, api, commands, events = setup_session()
    count = 0

    def read(*_args):
        nonlocal count
        count += 1
        if count == 1:
            return (0x10, 255, bytes((0x41, 0x10, 0x40, 0x01, 0x02)))
        commands.put({"op": "stop"})
        return None

    api.base.read.side_effect = read
    with patch.object(worker, "_HEARTBEAT_SECONDS", 60):
        assert run(dev, api, commands, events)
    assert dev.ping.call_count == 1  # Discovery only.


def test_configure_after_firmware_reset_reapplies_instead_of_blocking():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    count = 0

    def read(*_args):
        nonlocal count
        count += 1
        if count == 1:
            dev.reporting[416] = (0x104, 416)
            commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        else:
            assert dev.reporting[416][0] & 0x11 == 0x11 and dev.reporting[83][0] & 1
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events)
    assert [e["config_id"] for e in events if e["type"] == "configured"] == [1]
    assert not any(e["type"] == "error" for e in events)


def test_press_during_configure_write_cancels_press_and_keeps_session():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    original = dev._feature_request
    armed = False
    count = 0

    def request(feature, function, *data):
        nonlocal armed
        result = original(feature, function, *data)
        if armed and function == 0x30:
            armed = False
            dev.handle.notifications_hook(notification(data=struct.pack("!4H", 82, 0, 0, 0)))
        return result

    def read(*_args):
        nonlocal count, armed
        count += 1
        if count == 1:
            armed = True
            commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        else:
            assert dev.reporting[83][0] & 1 and not dev.reporting[82][0] & 1
            commands.put({"op": "stop"})

    dev.feature_request.side_effect = request
    api.base.read.side_effect = read
    assert run(dev, api, commands, events, controls=[82, 416])
    assert {"type": "button", "control": 82, "pressed": False, "cancelled": True} in events
    assert [e["config_id"] for e in events if e["type"] == "configured"] == [1]
    assert not any(e["type"] == "error" for e in events)


def test_unreachable_cleanup_does_not_mask_listener_error():
    dev, api, commands, events = setup_session()

    def read(*_args):
        dev.id = dev.unitId = "deadbeef"  # Cleanup identity check now fails too.
        raise RuntimeError("Receiver link lost")

    api.base.read.side_effect = read
    assert not run(dev, api, commands, events)
    assert events[-2] == {"type": "error", "message": "Receiver link lost"}
    assert events[-1] == {"type": "stopped", "restored": False}


def test_parent_output_closes_without_skipping_reporting_restoration():
    dev, api, commands, _ = setup_session()
    emit = Mock(side_effect=BrokenPipeError)
    assert worker.run({"device_id": TARGET}, api, commands, emit)
    assert dev.reporting[416] == (0x104, 416)


@pytest.mark.parametrize("raw", [b"{bad\n", b"[]\n", b"{}\n", b"x" * 65537 + b"\n"])
def test_bad_subprocess_configuration_returns_only_ndjson(raw):
    result = subprocess.run(
        [sys.executable, "-m", "mx4_linux.event_worker"], input=raw, capture_output=True, check=True
    )
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert [event["type"] for event in events] == ["error", "stopped"]


def test_fd_lines_preserves_commands_read_ahead_and_enforces_bounds():
    read_fd, write_fd = os.pipe()
    try:
        os.write(write_fd, b'{"device_id":"x"}\n{"op":"stop"}\nabcdef')
        os.close(write_fd)
        write_fd = None
        reader = worker._FDLines(read_fd)
        assert reader.readline(100) == b'{"device_id":"x"}\n'
        assert reader.readline(100) == b'{"op":"stop"}\n'
        assert reader.readline(3) == b"abc"
        assert reader.readline(100) == b"def"
        assert reader.readline(100) == b""
    finally:
        os.close(read_fd)
        if write_fd is not None:
            os.close(write_fd)


@pytest.mark.parametrize("raw", [b"[]\n", b"{}\n", b'{"device_id":"x","controls":[80]}\n'])
def test_invalid_initial_configuration_exits_with_parent_stdin_still_open(raw):
    process = subprocess.Popen(
        [sys.executable, "-m", "mx4_linux.event_worker"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        process.stdin.write(raw)
        process.stdin.flush()
        assert process.wait(timeout=5) == 0
        events = [json.loads(line) for line in process.stdout.readlines()]
        assert [event["type"] for event in events] == ["error", "stopped"]
        assert b"Fatal Python error" not in process.stderr.read()
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdin.close()
        process.stdout.close()
        process.stderr.close()


def test_fd_command_reader_can_remain_blocked_during_normal_interpreter_exit():
    # Simulate valid configuration failing discovery while the parent retains
    # its stdin pipe. This helper never imports/opens real device discovery.
    program = """
import threading
import sys
from mx4_linux.event_worker import _FDLines, _read_commands
import queue
started = threading.Event()
class Reader(_FDLines):
    def readline(self, limit):
        started.set()
        return super().readline(limit)
threading.Thread(target=_read_commands, args=(Reader(sys.stdin.fileno()), queue.Queue()), daemon=True).start()
started.wait()
print('finished', flush=True)
"""
    process = subprocess.Popen(
        [sys.executable, "-c", program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )
    try:
        assert process.wait(timeout=5) == 0
        assert process.stdout.read() == b"finished\n"
        assert b"Fatal Python error" not in process.stderr.read()
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdin.close()
        process.stdout.close()
        process.stderr.close()


def test_valid_configuration_discovery_failure_exits_with_stdin_still_open():
    program = """
from mx4_linux import event_worker
def unavailable():
    raise RuntimeError('injected unavailable mouse; no hardware accessed')
event_worker._load_solaar = unavailable
event_worker.main()
"""
    process = subprocess.Popen(
        [sys.executable, "-c", program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )
    try:
        process.stdin.write(json.dumps({"device_id": TARGET}).encode() + b"\n")
        process.stdin.flush()
        assert process.wait(timeout=5) == 0
        events = [json.loads(line) for line in process.stdout.readlines()]
        assert [event["type"] for event in events] == ["error", "stopped"]
        assert "injected unavailable mouse" in events[0]["message"]
        assert b"Fatal Python error" not in process.stderr.read()
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdin.close()
        process.stdout.close()
        process.stderr.close()


def add_control(dev, cid):
    dev.reporting[cid] = (0x104, cid)
    dev.keys.append(hidpp20.ReprogrammableKeyV4(dev, len(dev.keys), cid, cid, 0x120, 0, 0, 0))


def test_profile_transition_restores_native_mapping_and_retains_original_on_reacquire():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    before = dict(dev.reporting)
    phases = []

    def read(*_):
        phases.append(dict(dev.reporting))
        if len(phases) == 1:
            commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        elif len(phases) == 2:
            commands.put({"op": "configure", "config_id": 2, "controls": [82, 416], "ring_button": 416, "raw_xy": True})
        else:
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events, controls=[82, 416])
    assert phases[0][82] == (0x105, 83) and phases[0][83] == before[83]
    assert phases[1][82] == before[82] and phases[1][83] == (0x105, 83)
    assert phases[2][82] == (0x105, 83) and phases[2][83] == before[83]
    assert dev.reporting == before
    assert [e["config_id"] for e in events if e["type"] == "configured"] == [1, 2]


def test_profile_transition_defers_until_held_button_released_without_false_edges():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    count = 0

    def read(*_):
        nonlocal count
        count += 1
        if count == 1:
            dev.handle.notifications_hook(notification(data=struct.pack("!4H", 82, 0, 0, 0)))
            commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        elif count == 2:
            assert dev.reporting[82][0] & 1
            assert not any(e["type"] == "configured" for e in events)
            dev.handle.notifications_hook(notification(data=b"\0" * 8))
        else:
            assert not dev.reporting[82][0] & 1
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events, controls=[82, 416])
    assert [e for e in events if e["type"] == "button"] == [
        {"type": "button", "control": 82, "pressed": True},
        {"type": "button", "control": 82, "pressed": False},
    ]


@pytest.mark.parametrize(
    "command",
    [
        {"op": "configure", "controls": [80], "config_id": 1},
        {"op": "configure", "controls": [416], "config_id": True},
        {"op": "configure", "controls": [416], "config_id": 1, "raw_xy": 1},
        {"op": "configure", "controls": [416], "config_id": 1, "device_id": "other"},
    ],
)
def test_invalid_profile_transition_stops_and_restores(command):
    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    commands.put(command)
    assert not run(dev, api, commands, events)
    assert dev.reporting == before
    assert events[-2]["type"] == "error"


def test_failed_profile_transition_restores_old_and_newly_touched_controls():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    before = dict(dev.reporting)

    def read(*_):
        commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        dev.fail_after_write = len(dev.writes) + 2

    api.base.read.side_effect = read
    assert not run(dev, api, commands, events, controls=[82, 416])
    assert dev.reporting == before
    assert not any(e["type"] == "configured" for e in events)


def test_press_received_during_transition_snapshot_defers_before_any_write():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    original = dev._feature_request
    trigger = False
    count = 0

    def request(feature, function, *data):
        nonlocal trigger
        if trigger and function == 0x20:
            trigger = False
            dev.handle.notifications_hook(notification(data=struct.pack("!4H", 82, 0, 0, 0)))
        return original(feature, function, *data)

    def read(*_):
        nonlocal count, trigger
        count += 1
        if count == 1:
            trigger = True
            commands.put({"op": "configure", "config_id": 1, "controls": [83, 416], "ring_button": 416, "raw_xy": True})
        elif count == 2:
            assert dev.reporting[82][0] & 1
            assert not any(e["type"] == "configured" for e in events)
            dev.handle.notifications_hook(notification(data=b"\0" * 8))
        else:
            commands.put({"op": "stop"})

    dev.feature_request.side_effect = request
    api.base.read.side_effect = read
    assert run(dev, api, commands, events, controls=[82, 416])
    assert any(e["type"] == "configured" for e in events)


def test_malformed_configure_requires_explicit_control_and_reporting_fields():
    dev, api, commands, events = setup_session()
    commands.put({"op": "configure", "config_id": 1})
    assert not run(dev, api, commands, events)
    assert dev.reporting[416] == (0x104, 416)


def test_journal_precedes_each_setter_and_clears_only_after_confirmed_stop(monkeypatch):
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    original = dev._feature_request

    def request(feature, function, *args):
        if feature == FEATURE and function == 0x30:
            # Both acquire and restore have a durable original snapshot first.
            record = Ownership("unit:a1b2c3d4").read()
            assert record and record["controls"][0]["flags"] == 0x104
        return original(feature, function, *args)

    dev.feature_request.side_effect = request
    assert run(dev, api, commands, events)
    assert events[-1]["restored"] is True
    assert Ownership("unit:a1b2c3d4").read() is None


def test_persistence_failure_before_setter_does_not_change_firmware(monkeypatch):
    monkeypatch.setattr("mx4_linux.reporting_state.atomic_json", Mock(side_effect=OSError("disk full")))
    dev, api, commands, events = setup_session()
    assert not run(dev, api, commands, events)
    assert dev.writes == []


def test_orphan_recovers_before_new_baseline_and_already_restored_needs_no_write():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 416, 17)
    dev.reporting[416] = (0x115, 416)
    assert run(dev, api, commands, events)
    assert dev.reporting[416] == (0x104, 416)
    assert dev.writes[:2] == [(416, 32, 0), (416, 2, 0)]
    assert Ownership("unit:a1b2c3d4").read() is None
    before = list(dev.writes)
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 416, 17)
        worker.recover_reporting(dev, api, owner)
        assert owner.read() is None
    assert before == dev.writes


def test_orphan_mapping_conflict_validated_before_any_recovery_write():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(82, 0x104, 83, 1)
        owner.touch(416, 0x104, 416, 17)
    dev.reporting[82] = (0x105, 83)
    dev.reporting[416] = (0x115, 86)
    assert not run(dev, api, commands, events)
    assert dev.writes == []
    assert events[-1]["restored"] is False
    assert Ownership("unit:a1b2c3d4").read()


def test_reset_volatile_remap_with_original_flags_clears_journal_without_conflict():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 86, 17)
    # The remap target reset to the CID itself, and the owned bits are already original.
    dev.reporting[416] = (0x104, 416)
    with Ownership("unit:a1b2c3d4") as owner:
        worker.recover_reporting(dev, api, owner)
        assert owner.read() is None
    assert dev.writes == []


def test_reset_remap_still_conflicts_while_an_owned_bit_needs_restoring():
    from mx4_linux.reporting_state import Ownership, OwnershipConflict

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 86, 17)
    dev.reporting[416] = (0x105, 416)
    with Ownership("unit:a1b2c3d4") as owner:
        with pytest.raises(OwnershipConflict):
            worker.recover_reporting(dev, api, owner)
        assert owner.read()
    assert dev.writes == []


def test_reporting_lock_contention_never_writes():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4"):
        assert not run(dev, api, commands, events)
    assert not dev.writes
    assert events[-1]["restored"] is None


def test_fresh_identity_change_stops_before_setter_and_keeps_orphan():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    original = dev._feature_request
    id_reads = 0

    def requests(feature, function, *args):
        nonlocal id_reads
        if feature == 3:
            id_reads += 1
            if id_reads > 2:
                return b"\0" + bytes.fromhex("d1e2f3a4") + b"\0" * 8
        return original(feature, function, *args)

    dev.feature_request.side_effect = requests
    assert not run(dev, api, commands, events)
    assert len(dev.writes) <= 1
    assert Ownership("unit:a1b2c3d4").read()


def test_restore_timeout_after_firmware_change_can_be_confirmed_live():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    # Enabling writes two flags; the first restore write changes firmware then
    # raises. Its live original value still authorizes confirmed cleanup.
    dev.fail_after_write = 3
    assert run(dev, api, commands, events)
    assert events[-1]["restored"] is True
    assert dev.reporting[416] == (0x104, 416)
    assert Ownership("unit:a1b2c3d4").read() is None


def test_external_owned_bit_change_is_not_reasserted_by_reconfiguration():
    dev, api, commands, events = setup_session()
    changed_at = []

    def emit(event):
        events.append(event)
        if event["type"] == "ready":
            flags, mapping = dev.reporting[416]
            dev.reporting[416] = (flags & ~16, mapping)
            changed_at.append(len(dev.writes))
            commands.put({"op": "configure", "config_id": 1, "controls": [416], "ring_button": 416, "raw_xy": True})

    assert not worker.run({"device_id": TARGET}, api, commands, emit)
    assert not any(event["type"] == "configured" for event in events)
    # Cleanup may restore the remaining diverted bit, but never re-enable RAW_XY.
    assert all(not (change & 16) for _cid, change, _mapping in dev.writes[changed_at[0] :])


@pytest.mark.parametrize("swap_on_reporting_read", [1, 2, 3])
def test_recovery_never_clears_original_journal_using_reused_slot_readback(swap_on_reporting_read):
    from mx4_linux.reporting_state import Ownership

    dev, api, _commands, _events = setup_session()
    original = dev._feature_request
    reporting_reads = 0

    def request(feature, function, *args):
        nonlocal reporting_reads
        if feature == FEATURE and function == 0x20:
            reporting_reads += 1
            if reporting_reads == swap_on_reporting_read:
                # Another mouse now answers the same receiver slot with flags
                # that coincidentally match the original mouse's baseline.
                dev.id = dev.unitId = "d1e2f3a4"
        return original(feature, function, *args)

    dev.feature_request.side_effect = request
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 416, 17)
        before = owner.path.read_bytes()
        with pytest.raises(RuntimeError, match="identity|restore"):
            worker.recover_reporting(dev, api, owner)
        assert owner.path.read_bytes() == before
    assert dev.writes == []


def test_even_empty_recovery_requires_fresh_matching_unit_identity():
    from mx4_linux.reporting_state import Ownership

    dev, api, _commands, _events = setup_session()
    dev.id = dev.unitId = "d1e2f3a4"
    with Ownership("unit:a1b2c3d4") as owner:
        with pytest.raises(RuntimeError, match="identity"):
            worker.recover_reporting(dev, api, owner)
        assert owner.read() is None
    assert dev.writes == []


def test_recovery_persistence_failure_is_fatal_even_if_later_flags_would_match():
    from mx4_linux.reporting_state import Ownership

    dev, api, _commands, _events = setup_session()
    dev.reporting[416] = (0x115, 416)
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 416, 17)
        before = owner.path.read_bytes()

        def failed_touch(*_args):
            dev.reporting[416] = (0x104, 416)
            raise OSError("Journal fsync failed")

        owner.touch = failed_touch
        with pytest.raises(OSError, match="fsync"):
            worker.recover_reporting(dev, api, owner)
        assert owner.path.read_bytes() == before
    assert not dev.writes


def test_manual_idle_session_has_no_reporting_writes_but_keeps_ownership():
    dev, api, commands, events = setup_session()
    assert run(dev, api, commands, events, controls=[], ring_button=None, raw_xy=False)
    assert dev.writes == []
    assert events == [
        {"type": "ready", "controls": [], "ring_button": None, "raw_xy": False},
        {"type": "stopped", "restored": True},
    ]


def test_trigger_transitions_to_ordinary_idle_and_new_trigger_restore_exactly():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    before = dict(dev.reporting)
    phases = []
    changes = [([416], None, False), ([], None, False), ([83], 83, True), ([416], 416, True)]

    def read(*_):
        phases.append(dict(dev.reporting))
        if len(phases) <= len(changes):
            controls, trigger, raw = changes[len(phases) - 1]
            commands.put(
                {
                    "op": "configure",
                    "config_id": len(phases),
                    "controls": controls,
                    "ring_button": trigger,
                    "raw_xy": raw,
                }
            )
        else:
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events)
    assert phases[1][416][0] & 1 and not phases[1][416][0] & 16
    assert phases[2] == before
    assert phases[3][83][0] & 17 == 17 and phases[3][416] == before[416]
    assert dev.reporting == before
    assert [e["config_id"] for e in events if e["type"] == "configured"] == [1, 2, 3, 4]


def test_null_trigger_cannot_request_raw_motion():
    dev, api, commands, events = setup_session()
    assert not run(dev, api, commands, events, controls=[416], ring_button=None, raw_xy=True)
    assert dev.writes == [] and not api.base.open_path.called


def test_idle_manual_session_recovers_orphan_and_refuses_owned_lock():
    from mx4_linux.reporting_state import Ownership

    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4") as owner:
        owner.touch(416, 0x104, 416, 17)
    dev.reporting[416] = (0x115, 416)
    assert run(dev, api, commands, events, controls=[], ring_button=None, raw_xy=False)
    assert dev.reporting[416] == (0x104, 416)
    assert len(dev.writes) == 2  # Recovery only; idle acquisition makes no setters.
    assert Ownership("unit:a1b2c3d4").read() is None
    dev, api, commands, events = setup_session()
    with Ownership("unit:a1b2c3d4"):
        assert not run(dev, api, commands, events, controls=[], ring_button=None, raw_xy=False)
    assert dev.writes == [] and events[-1]["restored"] is None


def test_trigger_to_manual_ordinary_waits_for_held_release_before_ack():
    dev, api, commands, events = setup_session()
    before = dict(dev.reporting)
    phases = 0

    def read(*_):
        nonlocal phases
        phases += 1
        if phases == 1:
            dev.handle.notifications_hook(notification(data=struct.pack("!4H", 416, 0, 0, 0)))
            commands.put({"op": "configure", "config_id": 1, "controls": [416], "ring_button": None, "raw_xy": False})
        elif phases == 2:
            assert not any(e["type"] == "configured" for e in events)
            assert dev.reporting[416][0] & 17 == 17
            dev.handle.notifications_hook(notification(data=b"\0" * 8))
        else:
            assert dev.reporting[416][0] & 1 and not dev.reporting[416][0] & 16
            commands.put({"op": "stop"})

    api.base.read.side_effect = read
    assert run(dev, api, commands, events)
    types = [e["type"] for e in events]
    release = next(i for i, e in enumerate(events) if e["type"] == "button" and not e["pressed"])
    assert release < types.index("configured")
    assert dev.reporting == before


def test_new_trigger_lost_ack_restores_old_and_new_originals():
    dev, api, commands, events = setup_session()
    add_control(dev, 83)
    before = dict(dev.reporting)

    def read(*_):
        dev.fail_after_write = len(dev.writes) + 1
        commands.put({"op": "configure", "config_id": 1, "controls": [83], "ring_button": 83, "raw_xy": True})

    api.base.read.side_effect = read
    assert not run(dev, api, commands, events)
    assert dev.reporting == before and events[-1]["restored"] is True
    assert not any(e["type"] == "configured" for e in events)

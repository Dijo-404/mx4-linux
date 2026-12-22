"""Opt-in, long-lived HID++ event stream for Actions Ring and Smart Actions.

One JSON configuration line is followed by optional ``stop`` / ``haptic``
commands on stdin. Stdout is flushed NDJSON; Solaar output goes to stderr.
Every HID operation stays on this process's main thread. Temporary reporting
flags are read from hardware and restored before the owning handles close.
"""

from __future__ import annotations

import contextlib
import importlib
import json
import logging
import os
import queue
import signal
import struct
import sys
import threading
import time

from .device_worker import _device_id, _devices, _isolated_solaar, _load_solaar
from .hardware_errors import format_hardware_error
from .reporting_state import Ownership, OwnershipConflict, configuration_lock, require_identity
from .thumb_wheel import read_info as thumb_info, read_status as thumb_status, write_owned as thumb_write


ALLOWED_CONTROLS = frozenset((82, 83, 86, 195, 196, 416))
_MAX_LINE = 65536
_POLL_SECONDS = 0.05
_HEARTBEAT_SECONDS = 5.0
_WAKE_POLL_SECONDS = 1.0
_HAPTIC_RETRY_SECONDS = 3.0
_LINK_NOTIFICATION = 0x41  # HID++ 1.0 receiver device connection/disconnection
_LOG = logging.getLogger(__name__)


class _StopRequested(Exception):
    pass


class _HapticUnavailable(RuntimeError):
    """Optional feedback failed without changing button reporting ownership."""


class _HapticUnsupported(_HapticUnavailable):
    """The mouse answered that it has no haptic playback; retrying cannot help."""


class _FDLines:
    """Bounded lines without Python buffered-stdio locks in a daemon thread.

    A parent may leave stdin open while configuration/discovery fails. A
    daemon blocked on ``sys.stdin.buffer.readline`` then holds its lock during
    interpreter shutdown and can abort Python. ``os.read`` has no such lock.
    The same reader owns the initial line and subsequent commands so bytes
    read beyond a newline are retained when ownership moves to the thread.
    """

    def __init__(self, fd):
        self.fd, self.buffer, self.eof = fd, bytearray(), False

    def readline(self, limit=_MAX_LINE + 1):
        if limit <= 0:
            return b""
        while True:
            newline = self.buffer.find(b"\n", 0, limit)
            if newline >= 0:
                count = newline + 1
            elif len(self.buffer) >= limit:
                count = limit
            elif self.eof:
                count = len(self.buffer)
            else:
                chunk = os.read(self.fd, min(4096, limit - len(self.buffer)))
                if chunk:
                    self.buffer.extend(chunk)
                else:
                    self.eof = True
                continue
            result = bytes(self.buffer[:count])
            del self.buffer[:count]
            return result


class _NotificationHandle(int):
    """Preserve notifications encountered inside synchronous Solaar requests.

    Solaar requests drain the input queue before writing and while awaiting a
    reply. Its supported ``notifications_hook`` handle interface lets those reads
    use the same decoder as the event loop. An int subclass retains its normal
    handle ownership/closing behavior and does not open another hidraw handle.
    """

    def __new__(cls, handle, hook):
        result = super().__new__(cls, handle)
        result.notifications_hook = hook
        return result


def _validate(request):
    if not isinstance(request, dict):
        raise ValueError("Configuration must be a JSON object")
    target = request.get("device_id")
    if not isinstance(target, str) or not target or len(target) > 1024:
        raise ValueError("A valid device_id from discovery is required")
    controls = request.get("controls", [416])
    if not isinstance(controls, list) or len(controls) > len(ALLOWED_CONTROLS):
        raise ValueError("Select at least one supported mouse control")
    if any(type(cid) is not int or cid not in ALLOWED_CONTROLS for cid in controls):
        raise ValueError("Only middle, back, forward, gesture, shift, and haptic controls can be diverted")
    if len(set(controls)) != len(controls):
        raise ValueError("Controls must not contain duplicates")
    ring = request.get("ring_button", 416)
    raw_xy = request.get("raw_xy", True)
    if ring is not None and (type(ring) is not int or ring not in ALLOWED_CONTROLS):
        raise ValueError("Invalid ring control")
    if type(raw_xy) is not bool:
        raise ValueError("raw_xy must be a JSON boolean")
    if not controls and ring is not None:
        raise ValueError("Select at least one supported mouse control")
    if raw_xy and ring not in controls:
        raise ValueError("The ring control must be selected for raw motion reporting")
    if type(request.get("thumb_wheel", False)) is not bool:
        raise ValueError("thumb_wheel must be a JSON boolean")
    return target, controls, ring, raw_xy


class _Decoder:
    def __init__(self, number, feature_index, controls, ring, raw_xy, emit):
        self.number, self.feature_index = number, feature_index
        self.controls, self.ring, self.raw_xy = set(controls), ring, raw_xy
        self.emit, self.held, self.active = emit, set(), False
        self.pressed = set()

    def __call__(self, notification):
        if not self.active or notification.devnumber != self.number or notification.sub_id != self.feature_index:
            return
        data = notification.data
        if not isinstance(data, bytes):
            return
        if notification.address == 0x00:
            # Long HID reports include zero padding after the four CID slots.
            if not data or len(data) % 2 or len(data) > 16:
                return
            if len(data) > 8 and (len(data) != 16 or any(data[8:])):
                return
            payload = data[:8]
            self.pressed = set(struct.unpack(f"!{len(payload) // 2}H", payload)) & ALLOWED_CONTROLS
            pressed = self.pressed & self.controls
            for cid in sorted(self.held - pressed):
                self.emit({"type": "button", "control": cid, "pressed": False})
            for cid in sorted(pressed - self.held):
                self.emit({"type": "button", "control": cid, "pressed": True})
            self.held = pressed
        elif notification.address == 0x10 and self.raw_xy and self.ring in self.held:
            if len(data) not in (4, 16) or any(data[4:]):
                return
            dx, dy = struct.unpack("!hh", data[:4])
            if dx or dy:
                self.emit({"type": "motion", "dx": dx, "dy": dy})

    def release(self):
        self.active = False
        for cid in sorted(self.held):
            self.emit({"type": "button", "control": cid, "pressed": False, "cancelled": True})
        self.held.clear()
        self.pressed.clear()


class _ThumbDecoder:
    def __init__(self, number, index, emit):
        self.number, self.index, self.emit = number, index, emit
        self.active = False

    def __call__(self, notification):
        if (
            not self.active
            or notification.devnumber != self.number
            or notification.sub_id != self.index
            or notification.address != 0
        ):
            return
        data = notification.data
        if not isinstance(data, bytes) or len(data) not in (6, 16) or any(data[6:]) or data[4] > 3:
            return
        rotation, timestamp, status, flags = struct.unpack("!hHBB", data[:6])
        self.emit({"type": "thumb", "rotation": rotation, "timestamp": timestamp, "status": status, "flags": flags})


def _reporting(dev, api, key):
    """Require an addressed, live reply; Solaar's fallback defaults are unsafe."""
    cid = int(key._cid)
    reply = dev.feature_request(
        api.hidpp20_constants.SupportedFeature.REPROG_CONTROLS_V4, 0x20, *struct.pack("!H", cid)
    )
    if not reply or len(reply) < 5:
        raise RuntimeError(f"No live reporting reply for control {cid}")
    returned, low_flags, mapped_to = struct.unpack("!HBH", reply[:5])
    if returned != cid:
        raise RuntimeError(f"Reporting reply identifies another control: {returned}")
    flags = low_flags | (reply[5] << 8 if len(reply) > 5 else 0)
    key._mapping_flags, key._mapped_to = flags, mapped_to or cid
    return flags, mapped_to or cid


def _selected_keys(dev, api, controls, ring, raw_xy):
    key_flag = api.hidpp20.KeyFlag
    result = []
    # Validate and snapshot ALL requested controls before making any writes.
    for cid in controls:
        key = next((key for key in dev.keys if int(key._cid) == cid), None)
        if key is None or key_flag.DIVERTABLE not in key.flags or key_flag.VIRTUAL in key.flags:
            raise ValueError(f"Control {cid} does not support temporary diversion")
        if raw_xy and cid == ring and key_flag.RAW_XY not in key.flags:
            raise ValueError(f"Control {cid} does not support raw motion reporting")
        flags, mapped_to = _reporting(dev, api, key)
        result.append((key, flags, mapped_to))
    return result


def _play_haptic(dev, api, waveform, cached, expected_stable_id=None):
    if type(waveform) is not int or not 0 <= waveform <= 255:
        raise ValueError("waveform must be an integer between 0 and 255")
    if not cached:
        try:
            for template in api.settings_templates.SETTINGS:
                if template.name == "haptic-play":
                    setting = api.settings_templates.check_feature(dev, template)
                    if setting is not None:
                        status = dev.feature_request(api.hidpp20_constants.SupportedFeature.HAPTIC, 0x10)
                        if not isinstance(status, bytes) or len(status) < 2:
                            raise _HapticUnavailable("The mouse did not report its haptic feedback state.")
                        if not status[0] & 1:
                            raise _HapticUnavailable("Haptic feedback is turned off on the mouse.")
                        cached.append(setting)
                        break
        except (_HapticUnavailable, OwnershipConflict):
            raise
        except Exception as error:
            raise _HapticUnavailable(format_hardware_error(error)) from error
    if not cached:
        # Solaar stores False for an absent feature, but nothing when the lookup reply was lost.
        if dev.features.get(api.hidpp20_constants.SupportedFeature.HAPTIC) is None:
            raise _HapticUnavailable("The mouse did not report its haptic feedback capability.")
        raise _HapticUnsupported("Haptic playback is not supported by this device.")
    setting = cached[0]
    if waveform not in [int(choice) for choice in setting.choices]:
        raise ValueError("This waveform is not supported by the device")
    # One lost identity reply must only skip this pulse: nothing has been written,
    # and every reporting change still makes its own fatal identity check.
    try:
        require_identity(dev, expected_stable_id)
    except RuntimeError as error:
        raise _HapticUnavailable(str(error)) from error
    try:
        acknowledged = setting.write(waveform, save=False)
    except OwnershipConflict:
        raise
    except Exception as error:
        raise _HapticUnavailable(format_hardware_error(error)) from error
    if acknowledged is None:
        raise _HapticUnavailable("Device did not acknowledge haptic playback.")


def recover_reporting(dev, api, ownership):
    """Restore only durable owned bits, confirming the same unit through cleanup."""
    require_identity(dev, ownership.stable_id)
    record = ownership.read()
    if record is None:
        return
    controls = [item["cid"] for item in record["controls"]]
    selected = {
        int(key._cid): (key, flags, mapping) for key, flags, mapping in _selected_keys(dev, api, controls, 416, False)
    }
    require_identity(dev, ownership.stable_id)
    for item in record["controls"]:
        key, flags, mapping = selected[item["cid"]]
        # A changed mapping only conflicts when an owned bit still needs a write;
        # a volatile remap reset to default leaves nothing of ours to restore.
        if mapping != item["mapping"] and flags & item["touched"] != item["flags"] & item["touched"]:
            raise OwnershipConflict(
                "Previous reporting mapping conflicts with the current mouse; recovery remains pending."
            )
        if item["touched"] & 16 and api.hidpp20.KeyFlag.RAW_XY not in key.flags:
            raise OwnershipConflict("Previous raw reporting capability is unavailable; recovery remains pending.")
    # Validate both feature families before restoring either.
    if "thumb" in record:
        thumb_info(dev)
        thumb_status(dev)
        require_identity(dev, ownership.stable_id)
    failures = []
    for item in reversed(record["controls"]):
        key = selected[item["cid"]][0]
        require_identity(dev, ownership.stable_id)
        flags, mapping = _reporting(dev, api, key)
        require_identity(dev, ownership.stable_id)
        needed = flags & item["touched"] != item["flags"] & item["touched"]
        if needed and mapping != item["mapping"]:
            raise OwnershipConflict("Mapping changed during reporting restoration")
        write_errors = []
        for bit, setter in ((16, key.set_rawXY_reporting), (1, key.set_diverted)):
            if item["touched"] & bit and flags & bit != item["flags"] & bit:
                # Preconditions are fatal. Only a setter's lost acknowledgement
                # may be resolved by a subsequent same-unit live readback.
                ownership.touch(item["cid"], item["flags"], item["mapping"], bit)
                require_identity(dev, ownership.stable_id)
                try:
                    setter(bool(item["flags"] & bit))
                except Exception as exc:
                    write_errors.append(str(exc))
        try:
            actual, mapping = _reporting(dev, api, key)
        except Exception as exc:
            failures.append(f"control {item['cid']}: {exc}")
            continue
        require_identity(dev, ownership.stable_id)
        if actual & item["touched"] != item["flags"] & item["touched"] or needed and mapping != item["mapping"]:
            detail = ": " + "; ".join(write_errors) if write_errors else ""
            failures.append(f"control {item['cid']}: Reporting restoration was not confirmed{detail}")
    if "thumb" in record:
        try:
            thumb_write(dev, bool(record["thumb"]["original"][0] & 1), ownership.stable_id)
        except Exception as exc:
            failures.append("thumb wheel: " + str(exc))
    if failures:
        raise RuntimeError(
            "Could not restore mouse reporting; wake/reconnect this mouse and retry recovery. " + "; ".join(failures)
        )
    # Even an already-native/no-setter path must never clear another unit's
    # original snapshot after a receiver-slot change during its final GET.
    require_identity(dev, ownership.stable_id)
    ownership.clear()


def _listen(dev, api, controls, ring, raw_xy, commands, emit, stop_event, ownership, outcome, thumb=False):
    from logitech_receiver import exceptions

    feature = api.hidpp20_constants.SupportedFeature.REPROG_CONTROLS_V4
    index = dev.features[feature] if dev.features is not None else None
    if type(index) is not int or not 0 < index < 256:
        raise ValueError("Device does not expose REPROG_CONTROLS_V4 notifications")
    decoder = _Decoder(dev.number, index, controls, ring, raw_xy, emit)
    owner = dev if dev.handle else dev.receiver
    if owner is None or not owner.handle:
        raise RuntimeError("Device has no available HID handle")
    thumb_decoder = _ThumbDecoder(dev.number, None, emit)
    original = owner.handle
    heartbeat = float("inf")

    def decode(notification):
        nonlocal heartbeat
        decoder(notification)
        thumb_decoder(notification)
        data = notification.data
        if (
            notification.sub_id == _LINK_NOTIFICATION
            and notification.devnumber == dev.number
            and isinstance(data, bytes)
            and data
            and not data[0] & 0x40
        ):
            # Link established: verify reporting on the next loop pass, never
            # with HID I/O inside a hook that runs within Solaar requests.
            heartbeat = 0.0

    handle = _NotificationHandle(original, decode)
    owner.handle = handle
    snapshots = {}
    expected_owned = {}
    active = set()
    diversion = api.hidpp20.MappingFlag.DIVERTED.value
    raw = api.hidpp20.MappingFlag.RAW_XY_DIVERTED.value
    haptic = []
    haptic_retry_at, haptic_warned = 0.0, False
    thumb_snapshot, thumb_expected, thumb_details = None, None, None

    def transition(selected, selected_ring, selected_raw, selected_thumb=False):
        nonlocal thumb_snapshot, thumb_expected, thumb_details
        thumb_decoder.active = False
        # Read and validate additions AND removals before the first write.
        live = {
            int(key._cid): (key, flags, mapping)
            for key, flags, mapping in _selected_keys(dev, api, selected, selected_ring, selected_raw)
        }
        for cid in active - set(selected):
            key = snapshots[cid][0]
            flags, mapping = _reporting(dev, api, key)
            live[cid] = (key, flags, mapping)
        for cid, (key, flags, mapping) in live.items():
            if cid in snapshots and mapping != snapshots[cid][2]:
                raise OwnershipConflict(f"Control {cid} mapping changed during mouse integration")
            # Firmware clears temporary reporting on sleep/reconnect: owned bits back
            # at native or at their original value are re-applied below. Only another
            # pattern is a foreign owner. shortcut: a tool writing exactly native
            # looks like a reset and is re-diverted; Solaar does so only on reconnect.
            if cid in expected_owned and flags & (diversion | raw) not in (
                expected_owned[cid],
                0,
                snapshots[cid][1] & (diversion | raw),
            ):
                raise OwnershipConflict(
                    f"Control {cid} reporting changed outside this integration; use Recover or enable integration explicitly to continue"
                )
            snapshots.setdefault(cid, [key, flags, mapping, 0])
        # Snapshot/validate thumb additions and removals before either family mutates.
        if selected_thumb or thumb_snapshot is not None:
            details = thumb_info(dev)
            status = thumb_status(dev)
            require_identity(dev, ownership.stable_id)
            if thumb_expected is not None and status[0] & 1 not in (thumb_expected, 0):
                raise OwnershipConflict(
                    "Thumb reporting changed outside this integration; use Recover or enable integration explicitly to continue"
                )
            if thumb_snapshot is None:
                if status[0] & 1:
                    raise OwnershipConflict(
                        "Thumb wheel is already diverted by another owner; restore it before enabling this assignment"
                    )
                thumb_snapshot = status
            thumb_details = details
        relevant = active | set(selected)
        if decoder.active and decoder.pressed & relevant:
            return False
        interrupted = False
        for cid, (key, flags, mapped_to) in live.items():
            if stop_event.is_set():
                raise _StopRequested()
            desired = snapshots[cid][1]
            if cid in selected:
                desired |= diversion
                if selected_raw and cid == selected_ring:
                    desired |= raw
            setters = ((diversion, key.set_diverted), (raw, key.set_rawXY_reporting))
            if not desired & diversion:
                setters = tuple(reversed(setters))
            for bit, setter in setters:
                if flags & bit != desired & bit:
                    # A timed-out write can already have changed the firmware.
                    snapshots[cid][3] |= bit
                    ownership.touch(cid, snapshots[cid][1], snapshots[cid][2], bit)
                    require_identity(dev, ownership.stable_id)
                    setter(bool(desired & bit))
                    interrupted = interrupted or bool(decoder.active and decoder.pressed & relevant)
            actual_flags, actual_mapping = _reporting(dev, api, key)
            interrupted = interrupted or bool(decoder.active and decoder.pressed & relevant)
            owned = diversion | raw
            if actual_flags & owned != desired & owned or actual_mapping != mapped_to:
                raise RuntimeError(f"Device did not confirm reporting configuration for control {key._cid}")
            expected_owned[cid] = actual_flags & owned
        active.clear()
        active.update(selected)
        if thumb_snapshot is not None:
            desired_thumb = True if selected_thumb else bool(thumb_snapshot[0] & 1)
            # Persist before every potential write; original/live status are distinct.
            ownership.touch_thumb(thumb_snapshot)
            actual_thumb = thumb_write(dev, desired_thumb, ownership.stable_id)
            thumb_expected = actual_thumb[0] & 1
            thumb_decoder.index = thumb_details["feature_index"]
        thumb_decoder.active = selected_thumb
        decoder.controls, decoder.ring, decoder.raw_xy = set(selected), selected_ring, selected_raw
        if interrupted:
            # A press during the writes may straddle the reporting change; cancel
            # it instead of stopping. Every touched bit is already journaled.
            decoder.release()
        decoder.active = True
        return True

    primary = None
    asleep = missed = False
    try:
        transition(controls, ring, raw_xy, thumb)
        if stop_event.is_set():
            raise _StopRequested()

        def thumb_ack(enabled):
            return {**(thumb_details or {}), "diverted": enabled}

        ready = {"type": "ready", "controls": controls, "ring_button": ring, "raw_xy": raw_xy}
        if thumb or thumb_snapshot is not None:
            ready["thumb_wheel"] = thumb_ack(thumb)
        emit(ready)
        decoder.active = True
        pending = None
        last_config_id = 0
        heartbeat = min(heartbeat, time.monotonic() + _HEARTBEAT_SECONDS)
        # Feature notifications are delivered by diversion itself. Receiver
        # connection notifications only shorten the heartbeat when they arrive;
        # no receiver register or persistent configuration changes are made.
        while not stop_event.is_set():
            for _ in range(32):
                try:
                    command = commands.get_nowait()
                except queue.Empty:
                    break
                if not isinstance(command, dict):
                    emit({"type": "error", "message": "Command must be a JSON object"})
                elif command.get("op") == "stop":
                    stop_event.set()
                    break
                elif command.get("op") == "haptic":
                    if asleep or time.monotonic() < haptic_retry_at:
                        continue
                    try:
                        _play_haptic(dev, api, command.get("waveform"), haptic, ownership.stable_id)
                    except _HapticUnavailable as error:
                        # Recheck the mouse later: its level may be raised or the link may recover.
                        haptic.clear()
                        haptic_retry_at = (
                            float("inf")
                            if isinstance(error, _HapticUnsupported)
                            else time.monotonic() + _HAPTIC_RETRY_SECONDS
                        )
                        _LOG.debug("Optional haptic feedback unavailable", exc_info=True)
                        if not haptic_warned:
                            haptic_warned = True
                            emit(
                                {
                                    "type": "warning",
                                    "source": "haptic",
                                    "message": "Haptic feedback is unavailable. Mouse integration remains enabled. "
                                    + str(error),
                                }
                            )
                    except ValueError as error:
                        emit({"type": "warning", "source": "haptic", "message": str(error)})
                    else:
                        if haptic_warned:
                            haptic_warned = False
                            emit(
                                {
                                    "type": "warning",
                                    "source": "haptic",
                                    "message": "Haptic feedback is available again.",
                                }
                            )
                elif command.get("op") == "configure":
                    if (
                        set(command) - {"thumb_wheel"} != {"op", "config_id", "controls", "ring_button", "raw_xy"}
                        or type(command.get("config_id")) is not int
                        or command["config_id"] <= last_config_id
                    ):
                        raise ValueError("Invalid configure command")
                    _, selected, selected_ring, selected_raw = _validate({"device_id": "configure", **command})
                    last_config_id = command["config_id"]
                    pending = selected, selected_ring, selected_raw, last_config_id, command.get("thumb_wheel", False)
                else:
                    emit({"type": "error", "message": command.get("message", "Unknown command; use haptic or stop")})
            if stop_event.is_set():
                break
            if pending and not asleep and not decoder.pressed & (active | set(pending[0])):
                selected, selected_ring, selected_raw, config_id, selected_thumb = pending
                if transition(selected, selected_ring, selected_raw, selected_thumb):
                    ack = {
                        "type": "configured",
                        "config_id": config_id,
                        "controls": selected,
                        "ring_button": selected_ring,
                        "raw_xy": selected_raw,
                    }
                    if selected_thumb or thumb_snapshot is not None:
                        ack["thumb_wheel"] = thumb_ack(selected_thumb)
                    emit(ack)
                    pending = None
            reply = api.base.read(handle, _POLL_SECONDS)
            if reply:
                if len(reply) == 3 and isinstance(reply[2], bytes) and len(reply[2]) >= 2:
                    notification = api.base.make_notification(*reply)
                    if notification is not None:
                        decode(notification)
            if time.monotonic() >= heartbeat:
                heartbeat = time.monotonic() + _HEARTBEAT_SECONDS
                try:
                    alive = dev.ping()
                except (exceptions.NoSuchDevice, exceptions.DeviceUnreachable):
                    alive = False  # The receiver's UNKNOWN_DEVICE reply for a sleeping mouse.
                if not alive:
                    # A sleeping mouse keeps its receiver hidraw node: wait for it
                    # here instead of tearing down and rescanning on every sleep.
                    if not asleep:
                        decoder.release()
                        emit(
                            {
                                "type": "warning",
                                "message": "The mouse is asleep or out of range; its buttons resume when it wakes.",
                            }
                        )
                    asleep, missed = True, False
                    heartbeat = time.monotonic() + _WAKE_POLL_SECONDS
                    continue
                owned = diversion | raw
                try:
                    stale = asleep or any(
                        _reporting(dev, api, snapshots[cid][0])[0] & owned != expected_owned[cid] for cid in active
                    )
                    if thumb_expected is not None:
                        stale = stale or thumb_status(dev)[0] & 1 != thumb_expected
                    if stale:
                        require_identity(dev, ownership.stable_id)
                except (RuntimeError, exceptions.FeatureCallError):
                    # One lost reply: the next ping tells a sleeping mouse from a real fault.
                    if missed:
                        raise
                    missed = True
                    heartbeat = time.monotonic() + _WAKE_POLL_SECONDS
                    continue
                missed = False
                if stale:
                    # transition() re-applies flags the firmware reset and still
                    # raises OwnershipConflict for any other external change.
                    selected_thumb = thumb_decoder.active
                    decoder.release()
                    transition(sorted(active), decoder.ring, decoder.raw_xy, selected_thumb)
                    asleep = False
                    haptic.clear()
                    if haptic_retry_at != float("inf"):
                        haptic_retry_at = 0.0
                    emit(
                        {
                            "type": "warning",
                            "reconnected": True,
                            "message": "The mouse reconnected; configured buttons are active again.",
                        }
                    )
    except BaseException as error:
        primary = error
        raise
    finally:
        thumb_decoder.active = False
        decoder.release()
        try:
            recover_reporting(dev, api, ownership)
            outcome[0] = True
        except Exception:
            # Keep the listener's real error (and its ownership-conflict reason);
            # the durable journal remains for the reconnect's same-unit recovery.
            if primary is None or isinstance(primary, _StopRequested):
                raise
            _LOG.warning("Reporting restoration deferred until the mouse is reachable", exc_info=True)
        finally:
            owner.handle = original


def run(request, api=None, commands=None, emit=None, stop_event=None):
    """Run one opt-in session; dependencies can be injected for hardware-free tests."""
    commands = commands if commands is not None else queue.Queue()
    stop_event = stop_event if stop_event is not None else threading.Event()
    emit = emit if emit is not None else lambda event: None

    def send(event):
        try:
            emit(event)
        except (BrokenPipeError, OSError):
            # The parent disappeared. Finish restoration with stdout closed.
            stop_event.set()

    outcome = [None]
    try:
        target, controls, ring, raw_xy = _validate(request)
        with contextlib.redirect_stdout(sys.stderr):
            api = api or _load_solaar()
            if not hasattr(api, "hidpp20"):
                api.hidpp20 = importlib.import_module("logitech_receiver.hidpp20")
            with _isolated_solaar(api, software_id=0x0D):
                diagnostics = []
                with contextlib.closing(_devices(api, diagnostics, target)) as devices:
                    for dev, path in devices:
                        if _device_id(path, dev.number) != target:
                            continue
                        if not dev.online:
                            raise RuntimeError("Mouse is offline; wake it and scan again")
                        stable_id = require_identity(dev, request.get("expected_stable_id"))
                        with configuration_lock(stable_id), Ownership(stable_id) as ownership:
                            outcome[0] = False
                            recover_reporting(dev, api, ownership)
                            _listen(
                                dev,
                                api,
                                controls,
                                ring,
                                raw_xy,
                                commands,
                                send,
                                stop_event,
                                ownership,
                                outcome,
                                request.get("thumb_wheel", False),
                            )
                        return True
                detail = "; ".join(item["message"] for item in diagnostics)
                raise RuntimeError("Selected mouse is unavailable; scan again" + (": " + detail if detail else ""))
    except _StopRequested:
        return True
    except Exception as error:
        _LOG.debug("Event listener stopped", exc_info=True)
        event = {"type": "error", "message": format_hardware_error(error)}
        if isinstance(error, OwnershipConflict):
            event["reason"] = "ownership-conflict"
        send(event)
        return False
    finally:
        send({"type": "stopped", "restored": outcome[0]})


def _read_commands(stream, commands):
    try:
        while True:
            line = stream.readline(_MAX_LINE + 1)
            if not line:
                break
            if len(line) > _MAX_LINE:
                commands.put({"op": "_error", "message": "Command is too large"})
                break
            try:
                commands.put(json.loads(line))
            except (ValueError, UnicodeError):
                commands.put({"op": "_error", "message": "Invalid JSON command"})
    finally:
        commands.put({"op": "stop"})


@contextlib.contextmanager
def _stop_signals(stop_event):
    previous = {}
    try:
        for number in (signal.SIGTERM, signal.SIGINT):
            previous[number] = signal.signal(number, lambda *_args: stop_event.set())
        yield
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


def main():
    output, stream = sys.stdout, _FDLines(sys.stdin.fileno())

    def emit(event):
        output.write(json.dumps(event, ensure_ascii=True, allow_nan=False) + "\n")
        output.flush()

    commands, stop_event = queue.Queue(), threading.Event()
    with _stop_signals(stop_event):
        try:
            line = stream.readline(_MAX_LINE + 1)
            if len(line) > _MAX_LINE:
                raise ValueError("Configuration is too large")
            request = json.loads(line)
            _validate(request)
        except (ValueError, UnicodeError) as error:
            emit({"type": "error", "message": str(error)})
            emit({"type": "stopped", "restored": None})
            return
        threading.Thread(target=_read_commands, args=(stream, commands), daemon=True, name="mx4-event-commands").start()
        run(request, commands=commands, emit=emit, stop_event=stop_event)


if __name__ == "__main__":
    main()

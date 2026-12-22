import json
import subprocess
from types import SimpleNamespace

import pytest

from mx4_linux.backend import Backend, BackendError, DemoBackend
from mx4_linux.cli import main, select_device


def test_worker_timeout_becomes_actionable_error(monkeypatch):
    def timeout(*args, **kwargs):
        raise subprocess.TimeoutExpired(args[0], 90)

    monkeypatch.setattr(subprocess, "run", timeout)
    with pytest.raises(BackendError, match="Wake it"):
        Backend().scan()


def test_worker_malformed_response_surfaces_stderr(monkeypatch):
    monkeypatch.setattr(
        subprocess, "run", lambda *a, **kw: SimpleNamespace(returncode=1, stdout="", stderr="missing Solaar")
    )
    with pytest.raises(BackendError, match="missing Solaar"):
        Backend().scan()


def test_confirmed_write_is_remembered_even_when_a_related_read_failed(monkeypatch, tmp_path):
    from mx4_linux.profiles import RememberedSettingsStore

    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    monkeypatch.setattr(Backend, "request", lambda _self, _payload: {"ok": True, "value": 25, "refresh_required": True})
    seen = []
    monkeypatch.setattr(RememberedSettingsStore, "update_confirmed", lambda _self, *args, **kw: seen.append((args, kw)))
    Backend().write("id", "smart-shift", 25, expected_stable_id="unit:a1b2c3d4")
    assert seen == [(("unit:a1b2c3d4", {"smart-shift": 25}), {"key": None})]


@pytest.mark.parametrize("broken", ["content", "directory"])
def test_unwritable_remembered_settings_do_not_fail_confirmed_writes(monkeypatch, tmp_path, broken):
    from mx4_linux.profiles import RememberedSettingsStore, apply_profile

    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    path = RememberedSettingsStore().path
    if broken == "content":
        path.parent.mkdir(parents=True)
    else:
        (tmp_path / "elsewhere").mkdir()
        path.parent.parent.mkdir()
        path.parent.symlink_to(tmp_path / "elsewhere")
    path.write_text('{"version": 2, "units": {}}')
    device = {**DemoBackend().device, "stable_id": "unit:a1b2c3d4"}
    sent = []

    def request(_self, payload):
        if payload["op"] == "scan":
            return {"ok": True, "devices": [device]}
        sent.append((payload["setting"], payload["value"]))
        return {"ok": True, "value": payload["value"]}

    monkeypatch.setattr(Backend, "request", request)
    response = Backend().write("demo", "dpi", 1600, expected_stable_id="unit:a1b2c3d4")
    assert response["value"] == 1600 and str(path) in response["remember_error"]
    sent.clear()
    profile = {"model": "MX Master 4", "demo": False, "settings": {"dpi": 1600, "haptic-level": 35}}
    with pytest.raises(BackendError, match="Applied 2/2 changes, but remembered settings were not updated"):
        apply_profile(Backend(), device, profile)
    assert sent == [("dpi", 1600), ("haptic-level", 35)]


def test_device_selection_requires_exact_unambiguous_target():
    scan = {"devices": [{"id": "a", "online": True}, {"id": "b", "online": True}]}
    with pytest.raises(BackendError):
        select_device(scan)
    assert select_device(scan, "b")["id"] == "b"
    with pytest.raises(BackendError):
        select_device(scan, "c")


def test_cli_rejects_unparsed_values_before_worker(monkeypatch, capsys):
    monkeypatch.setattr(Backend, "write", lambda *args: pytest.fail("Must not contact hardware"))
    assert main(["set", "id", "haptic-level", "fifty"]) == 1
    assert "JSON boolean" in capsys.readouterr().err


def test_cli_forwards_numeric_key_and_boolean(monkeypatch, capsys):
    seen = []
    monkeypatch.setattr(
        Backend, "scan", lambda _self: {"devices": [{"id": "id", "online": True, "stable_id": "unit:a1b2c3d4"}]}
    )
    monkeypatch.setattr(Backend, "write", lambda *args, **kw: seen.append(args) or {"ok": True})
    assert main(["set", "id", "reprogrammable-keys", "86", "--key", "83"]) == 0
    assert seen[0][1:] == ("id", "reprogrammable-keys", 86, 83)


def test_cli_profile_saves_and_applies_by_name(monkeypatch, tmp_path, capsys):
    from mx4_linux import cli
    from mx4_linux.profiles import ProfileStore

    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    backend = DemoBackend()
    monkeypatch.setattr(cli, "Backend", lambda: backend)
    calls = []
    monkeypatch.setattr(cli, "apply_profile", lambda *args: calls.append(args) or 2)
    assert main(["profile", "save", "Work"]) == 0
    capsys.readouterr()
    assert main(["profile", "apply", "Work"]) == 0
    assert json.loads(capsys.readouterr().out) == {"applied": "Work", "changes": 2}
    assert calls == [(backend, backend.device, ProfileStore().read()["Work"])]
    assert main(["profile", "apply", "Missing"]) == 1
    assert "Unknown profile: Missing" in capsys.readouterr().err
    assert len(calls) == 1


def test_actions_cli_dry_run_never_runs_a_desktop_command(monkeypatch, tmp_path, capsys):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    monkeypatch.setattr("mx4_linux.actions._run", lambda *a, **kw: pytest.fail("Dry-run must not execute anything"))
    assert main(["actions", "run", "copy", "--dry-run"]) == 0
    assert '"dry_run": true' in capsys.readouterr().out


def test_actions_cli_rejects_bad_import_without_overwriting_config(monkeypatch, tmp_path, capsys):
    from mx4_linux.actions import DesktopConfigStore, default_config

    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    store = DesktopConfigStore()
    store.save(default_config())
    before = store.path.read_bytes()
    bad = tmp_path / "bad.json"
    bad.write_text('{"version":9}')
    assert main(["actions", "import", str(bad)]) == 1
    assert "Invalid desktop configuration" in capsys.readouterr().err
    assert store.path.read_bytes() == before


def test_gui_background_flag_reaches_application(monkeypatch):
    calls = []
    monkeypatch.setattr("mx4_linux.gui.run", lambda **kwargs: calls.append(kwargs) or 0)
    assert main(["gui", "--background"]) == 0
    assert main(["gui"]) == 0
    assert [call["background"] for call in calls] == [True, False]


def test_doctor_reports_missing_persistent_rule_and_running_solaar(monkeypatch, tmp_path, capsys):
    from mx4_linux import cli

    proc = tmp_path / "proc"
    for pid, cmdline in [
        ("10", b"python3\0-m\0mx4_linux.event_worker\0"),
        ("11", b"python3\0/usr/bin/solaar\0--window=hide\0"),
    ]:
        (proc / pid).mkdir(parents=True)
        (proc / pid / "cmdline").write_bytes(cmdline)
    assert cli.solaar_running(proc)
    (proc / "11" / "cmdline").unlink()
    assert not cli.solaar_running(proc)
    monkeypatch.setattr(cli, "UDEV_RULES", (tmp_path / "absent.rules",))
    monkeypatch.setattr(cli, "solaar_running", lambda: True)
    assert main(["doctor"]) == 0
    out = capsys.readouterr().out
    script = cli.SCRIPTS_DIR / "install-udev-rule.sh"
    assert "Persistent access rule: not installed" in out
    assert f"Run {script}, then refresh the app." in out and script.is_absolute() and script.is_file()
    assert "Solaar is running" in out


def test_doctor_reports_installed_rule_and_docs_fallback(monkeypatch, tmp_path, capsys):
    from mx4_linux import cli

    rule = tmp_path / "70-mx4-linux.rules"
    rule.write_text("")
    monkeypatch.setattr(cli, "UDEV_RULES", (tmp_path / "absent.rules", rule))
    monkeypatch.setattr(cli, "SCRIPTS_DIR", tmp_path / "no-scripts")
    monkeypatch.setattr(cli, "solaar_running", lambda: False)
    assert main(["doctor", "--json"]) == 0
    result = json.loads(capsys.readouterr().out)
    assert result["udev_rule"] == str(rule) and result["solaar_running"] is False
    assert cli.DOCS_URL in result["permission_help"]


def test_demo_smart_shift_range_matches_the_mouse():
    shift = next(s for s in DemoBackend().device["settings"] if s["name"] == "smart-shift")
    assert (shift["minimum"], shift["maximum"]) == (1, 50)

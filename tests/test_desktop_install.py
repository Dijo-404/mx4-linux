"""The desktop installer writes an opt-in systemd user unit with correctly quoted paths."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

import pytest

ROOT = Path(__file__).resolve().parents[1]
ICON = "src/mx4_linux/icons/io.github.mx4linux.Control.svg"


@pytest.fixture
def install(tmp_path, request):
    project = tmp_path / getattr(request, "param", "checkout with spaces %h $HOME")
    (project / "scripts").mkdir(parents=True)
    shutil.copy2(ROOT / "scripts/install-desktop.sh", project / "scripts")
    (project / ICON).parent.mkdir(parents=True)
    shutil.copy2(ROOT / ICON, project / ICON)
    venv = project / ".venv/bin"
    venv.mkdir(parents=True)
    (venv / "python").symlink_to(sys.executable)
    (venv / "mx4-linux").write_text("#!/bin/sh\n")
    (venv / "mx4-linux").chmod(0o755)
    commands = tmp_path / "commands"
    commands.mkdir()
    (commands / "systemctl").write_text(
        f"#!{sys.executable}\nimport json, os, sys\n"
        "open(os.environ['TEST_LOG'], 'a').write(json.dumps(sys.argv[1:]) + '\\n')\n"
    )
    (commands / "systemctl").chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{commands}:{os.environ['PATH']}",
        "TEST_LOG": str(tmp_path / "log"),
        "XDG_DATA_HOME": str(tmp_path / "data"),
        "XDG_CONFIG_HOME": str(tmp_path / "config"),
    }

    def run(*args):
        result = subprocess.run(
            [str(project / "scripts/install-desktop.sh"), *args], env=env, text=True, capture_output=True
        )
        log = Path(env["TEST_LOG"])
        calls = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
        return result, calls

    return run, project, tmp_path / "config/systemd/user/mx4-linux.service"


def test_plain_install_adds_no_autostart(install):
    run, _project, unit = install
    result, calls = run()
    assert result.returncode == 0, result.stderr
    assert not unit.exists() and calls == []


def test_autostart_unit_quotes_path_and_enables_service(install):
    run, project, unit = install
    result, calls = run("--autostart")
    assert result.returncode == 0, result.stderr
    text = unit.read_text()
    escaped = str(project / ".venv/bin/mx4-linux").replace("%", "%%")
    assert f'ExecStart="{escaped}" gui --background\n' in text
    for line in (
        "PartOf=graphical-session.target",
        "After=graphical-session.target",
        "Restart=on-failure",
        "RestartSec=3",
        "KillMode=process",
        "StartLimitBurst=5",
        "WantedBy=graphical-session.target",
    ):
        assert line in text.splitlines()
    assert calls == [["--user", "daemon-reload"], ["--user", "enable", "--now", "mx4-linux.service"]]


def test_remove_autostart_disables_and_deletes_unit(install):
    run, _project, unit = install
    run("--autostart")
    result, calls = run("--remove-autostart")
    assert result.returncode == 0, result.stderr
    assert not unit.exists()
    assert calls[-2:] == [["--user", "disable", "--now", "mx4-linux.service"], ["--user", "daemon-reload"]]


def test_unknown_option_is_rejected(install):
    result, calls = install[0]("--bogus")
    assert result.returncode == 2 and calls == []


@pytest.mark.parametrize("install", ['quote"d', "back\\slash"], indirect=True)
def test_autostart_refuses_paths_systemd_cannot_execute(install):
    run, _project, unit = install
    result, calls = run("--autostart")
    assert result.returncode != 0 and "Autostart needs" in result.stderr
    assert not unit.exists() and calls == []


@pytest.mark.parametrize("enabled, restart", [(True, "restart"), (False, "try-restart")])
def test_update_starts_the_enabled_login_service_again(tmp_path, enabled, restart):
    project, home, commands, log = (tmp_path / name for name in ("checkout", "home", "commands", "log"))
    unit = home / ".config/systemd/user/mx4-linux.service"
    for directory in (project / "scripts", unit.parent, commands):
        directory.mkdir(parents=True)
    shutil.copy2(ROOT / "install.sh", project)
    (project / "pyproject.toml").touch()
    unit.write_text(f'ExecStart="{project}/.venv/bin/mx4-linux" gui --background\n')
    for path, body in [
        (project / "scripts/setup.sh", ""),
        (project / "scripts/install-desktop.sh", ""),
        (commands / "python", ""),  # every system package is present
        (commands / "git", ""),
        (commands / "systemctl", f'echo "$*" >> "{log}"\n[ "$2" != is-enabled ] || exit {0 if enabled else 1}\n'),
    ]:
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(0o755)
    env = {
        **os.environ,
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "PYTHON": str(commands / "python"),
        "PATH": f"{commands}:{os.environ['PATH']}",
    }
    result = subprocess.run(
        [str(project / "install.sh"), "--no-access-rule"],
        env=env,
        stdin=subprocess.DEVNULL,
        text=True,
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert log.read_text().splitlines()[-1] == f"--user {restart} mx4-linux.service"

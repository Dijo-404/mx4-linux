import pytest


@pytest.fixture(autouse=True)
def private_state_home(tmp_path, monkeypatch):
    """Keep explicit Enable/Disable intent writes out of the real state directory."""
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "xdg-state"))

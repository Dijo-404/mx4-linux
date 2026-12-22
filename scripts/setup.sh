#!/usr/bin/env bash
set -euo pipefail
project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$project_dir"
"$project_dir/scripts/setup-font.sh"
python_bin="${PYTHON:-python3}"
"$python_bin" - <<'PY'
try:
    import gi
    gi.require_version('Gtk', '4.0')
    gi.require_version('Adw', '1')
    gi.require_foreign('cairo')
    from gi.repository import Gtk, Adw
except (ImportError, ValueError) as exc:
    raise SystemExit(f'Install Python GObject with Cairo support, GTK 4 and Libadwaita first (see README): {exc}')
PY
# A Python minor upgrade leaves .venv pointing at an interpreter that no longer reads its site-packages.
if [[ -e .venv ]] && ! .venv/bin/python -c 'import os, sys, sysconfig; sys.exit(not os.path.isdir(sysconfig.get_path("purelib")))' 2>/dev/null; then
    printf 'Recreating .venv: it no longer matches the installed Python.\n' >&2
    rm -rf -- .venv
fi
if [[ ! -x .venv/bin/python ]]; then
    "$python_bin" -m venv --system-site-packages .venv
fi
# Not uv: it ignores the distribution's evdev, D-Bus and GObject packages and compiles its own copies.
.venv/bin/python -m pip install -e '.[test,dev]'
# Recreating .venv removes the optional pointer helper; the built copy does not depend on Python.
if [[ -x .tools/pointer-build/mx4-pointer && ! -e .venv/bin/mx4-pointer ]]; then
    install -Dm755 .tools/pointer-build/mx4-pointer .venv/bin/mx4-pointer
fi
if [[ -n "${WAYLAND_DISPLAY:-}" ]] && ! command -v wtype >/dev/null 2>&1; then
    if ! "$project_dir/scripts/setup-wtype.sh"; then
        printf 'Optional Wayland keyboard helper was not built. Install wtype or use scripts/install-input-access.sh for keyboard shortcuts.\n' >&2
    fi
fi
printf '\nReady. Launch with: %s/.venv/bin/mx4-linux\n' "$project_dir"
printf 'Check hardware access with: %s/.venv/bin/mx4-linux doctor\n' "$project_dir"
if [[ ! -e /etc/udev/rules.d/70-mx4-linux.rules && ! -e /usr/lib/udev/rules.d/70-mx4-linux.rules ]]; then
    printf '\nWarning: the MX4 device access rule is not installed. Access granted by hand is lost after reboot.\n' >&2
    printf 'Install it with: %s/scripts/install-udev-rule.sh\n' "$project_dir" >&2
fi

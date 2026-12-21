#!/usr/bin/env bash
set -euo pipefail
project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
autostart=0
case "${1:-}" in
    --autostart) autostart=1 ;;
    --remove-autostart) autostart=-1 ;;
    '') ;;
    *) printf 'Usage: %s [--autostart|--remove-autostart]\n' "$0" >&2; exit 2 ;;
esac
if (( $# > 1 )); then
    printf 'Usage: %s [--autostart|--remove-autostart]\n' "$0" >&2
    exit 2
fi
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
unit="$unit_dir/mx4-linux.service"
if (( autostart < 0 )); then
    if [[ -f "$unit" ]]; then
        systemctl --user disable --now mx4-linux.service
        rm -f -- "$unit"
        systemctl --user daemon-reload
    fi
    printf 'Login autostart removed.\n'
    exit 0
fi
if [[ ! -x "$project_dir/.venv/bin/mx4-linux" ]]; then
    printf 'Run ./scripts/setup.sh first.\n' >&2
    exit 1
fi
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$data_dir"
# Desktop Exec values use their own quoting rules, rather than shell quoting.
"$project_dir/.venv/bin/python" - "$project_dir" "$data_dir" "$autostart" "$unit" <<'PY'
from pathlib import Path
import shutil
import sys
root, dest = map(Path, sys.argv[1:3])
icon_name = 'io.github.mx4linux.Control'
icon_dir = dest.parent / 'icons/hicolor/scalable/apps'
icon_dir.mkdir(parents=True, exist_ok=True)
shutil.copyfile(root / 'src/mx4_linux/icons' / f'{icon_name}.svg', icon_dir / f'{icon_name}.svg')
executable = str(root / '.venv/bin/mx4-linux')
if sys.argv[3] == '1':
    # systemd rejects these in an executable path; spaces are quoted, $ is literal there and % is a specifier.
    if any(char in executable for char in '"\\\n'):
        sys.exit('Autostart needs a project path without quotes, backslashes or newlines.')
    command = executable.replace('%', '%%')
    unit = Path(sys.argv[4])
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text(f'''[Unit]
Description=MX4 Linux mouse integration
PartOf=graphical-session.target
After=graphical-session.target
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
ExecStart="{command}" gui --background
Restart=on-failure
RestartSec=3
# Apps opened by Smart Actions share this cgroup; stopping the service must not kill them.
KillMode=process

[Install]
WantedBy=graphical-session.target
''')
for old, new in [('\\', '\\\\'), ('"', '\\"'), ('`', '\\`'), ('$', '\\$'), ('%', '%%')]:
    executable = executable.replace(old, new)
text = f'''[Desktop Entry]
Type=Application
Name=MX4 Linux
Comment=Control MX Master 4 scrolling, buttons and haptics
Exec="{executable}"
Icon={icon_name}
Terminal=false
Categories=Settings;HardwareSettings;
StartupNotify=true
'''
(dest / 'io.github.mx4linux.Control.desktop').write_text(text)
print('Installed desktop launcher. Keep the project directory at:', root)
PY
icon_theme_dir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
touch -- "$icon_theme_dir"
if [[ -f "$icon_theme_dir/icon-theme.cache" ]] && command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$icon_theme_dir"
fi
if (( autostart )); then
    systemctl --user daemon-reload
    systemctl --user enable --now mx4-linux.service
    printf 'Login autostart enabled: %s\n' "$unit"
    printf 'If MX4 Linux was already running, quit it so the service runs it from the next login.\n'
fi

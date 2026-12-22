#!/usr/bin/env bash
# Add the launcher, icon and font of this installation, and its login service if asked.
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
unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mx4-linux.service"
if (( autostart < 0 )); then
    if [[ -f "$unit" ]]; then
        systemctl --user disable --now mx4-linux.service
        rm -f -- "$unit"
        systemctl --user daemon-reload
    fi
    printf 'Login autostart removed.\n'
    exit 0
fi
program="$project_dir/bin/mx4-linux"
if [[ ! -x "$program" ]]; then
    printf 'This is not an installation. Run install.sh first; it uses this script.\n' >&2
    exit 1
fi
# Replace the line of a template that starts with KEY=. The value is used as it is.
fill() {
    local line
    while IFS= read -r line; do
        if [[ "$line" == "$2="* ]]; then line="$2=$3"; fi
        printf '%s\n' "$line"
    done <"$1"
}

# A unit that an earlier version left must not keep starting the program of that version.
if (( autostart )) || [[ -f "$unit" ]]; then
    # systemd rejects these in an executable path; spaces are quoted, $ is literal there and % is a specifier.
    if [[ "$program" == *[\"\\$'\n']* ]]; then
        printf 'Autostart needs a path without quotes, backslashes or newlines.\n' >&2
        exit 1
    fi
    mkdir -p -- "$(dirname -- "$unit")"
    fill "$project_dir/data/mx4-linux.service" ExecStart "\"${program//%/%%}\" gui --background" >"$unit"
    # Without a user session, as over SSH, systemd reads the unit at the next login anyway.
    systemctl --user daemon-reload || (( ! autostart ))
fi

data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
icon_theme_dir="$data_home/icons/hicolor"
install -Dm644 -t "$icon_theme_dir/scalable/apps" "$project_dir/data/io.github.mx4linux.Control.svg"
touch -- "$icon_theme_dir"
if [[ -f "$icon_theme_dir/icon-theme.cache" ]] && command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$icon_theme_dir"
fi

# Desktop entries quote like a shell first, and then escape the backslashes again as in any of their strings.
quoted="$program"
for char in '\' '"' '`' '$'; do quoted="${quoted//"$char"/\\"$char"}"; done
quoted="${quoted//\\/\\\\}"
mkdir -p -- "$data_home/applications"
fill "$project_dir/data/io.github.mx4linux.Control.desktop" Exec "\"${quoted//%/%%}\"" \
    >"$data_home/applications/io.github.mx4linux.Control.desktop"

# Fontconfig answers with another family or weight when the font is missing.
has_font() { [[ "$(fc-match --format '%{family}|%{weight}|%{slant}' "JetBrains Mono:weight=$1:slant=0" 2>/dev/null)" == *"JetBrains Mono"*"|$1|0" ]]; }
if ! has_font 80 || ! has_font 200; then
    install -Dm644 -t "$data_home/fonts/mx4-linux-jetbrains-mono" "$project_dir"/fonts/*
    # The parent too: its cache may be older than the new directory by less than one timestamp.
    if command -v fc-cache >/dev/null 2>&1; then fc-cache --force "$data_home/fonts"; fi
fi

printf 'Launcher added for %s\n' "$program"
if (( autostart )); then
    systemctl --user enable --now mx4-linux.service
    printf 'Login autostart enabled: %s\n' "$unit"
fi

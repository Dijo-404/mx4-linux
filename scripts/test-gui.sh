#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
home=$(mktemp -d)
# Server and tests meet here; without it, each would use its own cache directory.
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-$home}"
display=$((RANDOM % 900 + 100))
gtk4-broadwayd --port=$((8080 + display)) ":$display" >/dev/null 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || true; rm -rf -- "$home"' EXIT
sleep 0.5
env -u NIRI_SOCKET -u WAYLAND_DISPLAY -u DISPLAY \
    XDG_CONFIG_HOME="$home/config" XDG_STATE_HOME="$home/state" XDG_CACHE_HOME="$home/cache" \
    DBUS_SESSION_BUS_ADDRESS=disabled: GDK_BACKEND=broadway BROADWAY_DISPLAY=":$display" \
    cargo test -p mx4-linux --lib -- --include-ignored "$@"

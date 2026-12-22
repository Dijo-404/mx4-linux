#!/usr/bin/env bash
# Check an unpacked release: its libraries, its highest glibc version, and an installation in an empty home.
set -euo pipefail
(( $# == 1 )) || { printf 'Usage: %s DIRECTORY\n' "$0" >&2; exit 2; }
tree="$(cd -- "$1" && pwd)"
fail() { printf 'Release check: %s\n' "$*" >&2; exit 1; }

libraries="$(ldd "$tree/bin/mx4-linux")"
[[ "$libraries" != *'not found'* ]] || fail "$libraries"
# Loaded after libwayland-client, or from elsewhere, gtk4-layer-shell cannot place the Actions Ring.
first="$(grep -m 1 -oE 'libgtk4-layer-shell[^(]*|libwayland-client[^(]*' <<<"$libraries")"
[[ "$first" == *"$tree/"* ]] || fail "the bundled gtk4-layer-shell is not loaded first: $first"
glibc="$(objdump -T "$tree/bin/mx4-linux" "$tree"/lib/* | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -n 1)"
[[ "$(printf '%s\nGLIBC_2.39\n' "$glibc" | sort -V | tail -n 1)" == GLIBC_2.39 ]] || fail "needs $glibc"

home="$(mktemp -d)"
trap 'rm -rf -- "$home"' EXIT
env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_STATE_HOME HOME="$home" "$tree/install.sh" --no-access-rule
"$home/.local/bin/mx4-linux" doctor --json
printf 'The release is complete; highest glibc symbol: %s\n' "$glibc"

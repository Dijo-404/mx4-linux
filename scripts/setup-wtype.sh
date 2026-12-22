#!/usr/bin/env bash
# Build the native Wayland keyboard helper next to the installed program, where it is found without PATH.
# Only for systems without a wtype package.
# Source: https://github.com/atx/wtype (MIT), release v0.4.
set -euo pipefail

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
wtype_commit="d71be3a7b3f93b534a2823fd68cabd7ac2a02359"
wtype_sha256="0e16ae99778082fa4c85a52b3a9222291b776c79dffb31085c275c2b5da11360"
helper="$project_dir/bin/wtype"

if [[ ! -x "$project_dir/bin/mx4-linux" ]]; then
    printf 'This is not an installation. Run install.sh, then this script in the install folder.\n' >&2
    exit 1
fi
if [[ -x "$helper" ]]; then
    printf 'Native Wayland keyboard helper is ready: %s\n' "$helper"
    exit 0
fi
for tool in curl sha256sum tar meson ninja pkg-config cc wayland-scanner install; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'Cannot build wtype: install %s, or install your distribution\x27s wtype package.\n' "$tool" >&2
        exit 1
    fi
done
if ! pkg-config --exists wayland-client wayland-cursor xkbcommon; then
    printf 'Cannot build wtype: install Wayland and xkbcommon development packages, or your distribution\x27s wtype package.\n' >&2
    exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
curl --fail --location --proto '=https' --tlsv1.2 --connect-timeout 10 --max-time 60 \
    "https://codeload.github.com/atx/wtype/tar.gz/$wtype_commit" -o "$work/wtype.tar.gz"
if ! printf '%s  %s\n' "$wtype_sha256" "$work/wtype.tar.gz" | sha256sum --check --status; then
    printf 'wtype source checksum failed. Nothing was installed.\n' >&2
    exit 1
fi
tar --extract --gzip --file "$work/wtype.tar.gz" --directory "$work" --no-same-owner
source_dir="$work/wtype-$wtype_commit"
meson setup "$work/build" "$source_dir" --buildtype=release
meson compile -C "$work/build"

# v0.4 has no --help or --version option. With no arguments it prints Usage
# and exits before connecting to Wayland. Never send a test keystroke here.
if usage_output="$(WAYLAND_DISPLAY=mx4-wtype-build-check-no-display "$work/build/wtype" 2>&1)"; then
    printf 'Unexpected wtype usage-check result.\n' >&2
    exit 1
fi
if [[ "$usage_output" != Usage:* ]]; then
    printf 'wtype binary verification failed: %s\n' "$usage_output" >&2
    exit 1
fi

install -Dm644 "$source_dir/LICENSE" "$project_dir/licenses/wtype.txt"
install -Dm755 "$work/build/wtype" "$helper"
printf 'Installed native Wayland keyboard helper: %s\n' "$helper"

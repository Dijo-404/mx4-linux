#!/usr/bin/env bash
set -euo pipefail
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl desktop-file-utils fontconfig git libadwaita-1-dev libgtk-4-bin libgtk-4-dev \
    libwayland-dev meson ninja-build pkg-config shellcheck udev wayland-protocols
# Ubuntu 24.04 has no package of gtk4-layer-shell.
"$(dirname -- "${BASH_SOURCE[0]}")/setup-layer-shell.sh"

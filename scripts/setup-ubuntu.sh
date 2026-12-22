#!/usr/bin/env bash
# Install what CI and release builds need on Ubuntu 24.04. Rust comes from rustup. Run as root.
set -euo pipefail
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl desktop-file-utils fontconfig git libadwaita-1-dev libgtk-4-bin libgtk-4-dev \
    libwayland-dev meson ninja-build pkg-config shellcheck udev wayland-protocols
# Ubuntu 24.04 has no package of it.
"$(dirname -- "${BASH_SOURCE[0]}")/setup-layer-shell.sh"

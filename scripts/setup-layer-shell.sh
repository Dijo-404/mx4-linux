#!/usr/bin/env bash
# Build the pinned gtk4-layer-shell for systems without a package of it, such as Ubuntu 24.04.
# Source: https://github.com/wmww/gtk4-layer-shell (MIT), release v1.3.0.
set -euo pipefail

if (( $# > 1 )) || [[ "${1:-/}" != /* ]]; then
    printf 'Usage: %s [ABSOLUTE_PREFIX]\nInstalls gtk4-layer-shell to the prefix, /usr/local by default.\n' "$0" >&2
    exit 2
fi
prefix="${1:-/usr/local}"
commit="1c963c51514581c41b9bdae08cdf69171265cdda"
sha256="22be5f5edf487cfb87266f0e71c400b11322082a4dc99832e5a54a4fca3d5a7c"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 --connect-timeout 10 --max-time 120 \
    "https://codeload.github.com/wmww/gtk4-layer-shell/tar.gz/$commit" -o "$work/source.tar.gz"
printf '%s  %s\n' "$sha256" "$work/source.tar.gz" | sha256sum --check --status \
    || { printf 'gtk4-layer-shell source checksum failed.\n' >&2; exit 1; }
tar --extract --gzip --file "$work/source.tar.gz" --directory "$work" --no-same-owner
source_dir="$work/gtk4-layer-shell-$commit"
meson setup "$work/build" "$source_dir" --buildtype=release --prefix "$prefix" --libdir lib \
    -Dintrospection=false -Dvapi=false -Dexamples=false -Ddocs=false -Dtests=false
meson compile -C "$work/build"
meson install -C "$work/build"
install -Dm644 "$source_dir/LICENSE" "$prefix/share/licenses/gtk4-layer-shell/LICENSE"
if (( EUID == 0 )); then ldconfig; fi

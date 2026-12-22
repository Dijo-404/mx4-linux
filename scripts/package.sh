#!/usr/bin/env bash
set -euo pipefail

bundle=0
if [[ "${1:-}" == --bundle ]]; then bundle=1; shift; fi
if (( $# != 1 )) || [[ -e "$1" ]]; then
    printf 'Usage: %s [--bundle] NEW_DIRECTORY\n' "$0" >&2
    printf '  --bundle  Include gtk4-layer-shell and all licences, for use on other computers.\n' >&2
    exit 2
fi
mkdir -p -- "$1"
tree="$(cd -- "$1" && pwd)"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

cargo rustc --release --locked --package mx4-linux --bin mx4-linux -- -C 'link-arg=-Wl,-rpath,$ORIGIN/../lib'
target_dir="$(cargo metadata --format-version 1 --no-deps --locked | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"

install -Dm755 "$target_dir/release/mx4-linux" "$tree/bin/mx4-linux"
install -Dm755 -t "$tree" install.sh
install -Dm644 -t "$tree" LICENSE README.md CHANGELOG.md
install -Dm644 -t "$tree/data" data/* crates/app/icons/io.github.mx4linux.Control.svg
install -Dm644 -t "$tree/fonts" crates/app/assets/fonts/*
install -Dm755 -t "$tree/scripts" scripts/install-*.sh scripts/setup-wtype.sh
install -Dm644 -t "$tree/scripts" scripts/lib-device-access.sh
install -Dm644 -t "$tree/docs" docs/{install,configuration,desktop-features,local-utilities,architecture}.md

if (( bundle )); then
    prefix="$(pkg-config --variable=prefix gtk4-layer-shell-0)"
    install -Dm755 -t "$tree/lib" "$(pkg-config --variable=libdir gtk4-layer-shell-0)/libgtk4-layer-shell.so.0"
    install -Dm644 "$prefix/share/licenses/gtk4-layer-shell/LICENSE" "$tree/licenses/gtk4-layer-shell.txt"
    registry="${CARGO_HOME:-$HOME/.cargo}/registry/src"
    cargo tree --locked --package mx4-linux --edges normal --prefix none --format '{p}|{l}' | sort -u |
        while IFS='|' read -r crate licence; do
            read -r name version source <<<"$crate"
            [[ "$source" != "("/* ]] || continue
            printf '\n===== %s %s: %s\n\n' "$name" "$version" "${licence% (\*)}"
            text="$(find "$registry"/*/"$name-${version#v}" -maxdepth 1 -type f \
                \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'notice*' \) -exec cat {} +)"
            if [[ "$name" == gtk4-layer-shell?(-sys) ]]; then text="$(<licenses/gtk4-layer-shell-gir.txt)"; fi
            [[ -n "$text" ]] || { printf 'No licence text found for %s %s\n' "$name" "$version" >&2; exit 1; }
            printf '%s\n' "$text"
        done >"$tree/licenses/crates.txt"
fi

#!/usr/bin/env bash
# One-command install or update of MX4 Linux for the current user.
#
#   curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash -s -- --deps --autostart
#
# Run from a checkout (./install.sh) to install that checkout instead of downloading one.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: install.sh [options]

Installs MX4 Linux for your user: Python environment, device access rule,
app launcher and a `mx4-linux` command in ~/.local/bin. Run again to update.

Options:
  --autostart        Also start MX4 Linux hidden at login, so enabled mouse
                     integration comes back after a reboot.
  --deps             Install missing system packages with pacman, apt or dnf
                     (uses sudo). Without it, the command to run is printed.
  --no-access-rule   Skip the udev device access rule (needs sudo otherwise).
  --ref REF          Git tag or branch to install. Default: the latest release
                     tag, or main if there is none.
  --dir PATH         Install location when downloading. Default:
                     ${XDG_DATA_HOME:-~/.local/share}/mx4-linux/app
  -h, --help         Show this help.

Environment: MX4_LINUX_REPO overrides the git URL to download from.
EOF
}

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

missing_system() {
    command -v git >/dev/null 2>&1 || return 0
    "${PYTHON:-python3}" - >/dev/null 2>&1 <<'PY' || return 0
import sys
if sys.version_info < (3, 11):
    raise SystemExit(1)
import gi
gi.require_version('Gtk', '4.0')
gi.require_version('Adw', '1')
gi.require_foreign('cairo')
from gi.repository import Gtk, Adw  # noqa: F401
# Solaar needs these; PyPI only has source builds, which need a compiler and headers.
import evdev, dbus  # noqa: F401,E401
PY
    return 1
}

package_command() {
    if command -v pacman >/dev/null 2>&1; then
        echo 'sudo pacman -S --needed git python python-gobject python-cairo gtk4 libadwaita python-pip python-evdev python-dbus fontconfig gtk4-layer-shell wtype'
    elif command -v apt-get >/dev/null 2>&1; then
        echo 'sudo apt-get install -y git python3-venv python3-pip python3-gi python3-gi-cairo gir1.2-gtk-4.0 gir1.2-adw-1 python3-evdev python3-dbus fontconfig'
    elif command -v dnf >/dev/null 2>&1; then
        echo 'sudo dnf install -y git python3 python3-gobject python3-cairo gtk4 libadwaita python3-pip python3-evdev python3-dbus fontconfig'
    fi
}

main() {
    local autostart=0 deps=0 access_rule=1 ref='' dir=''
    while (( $# )); do
        case "$1" in
            --autostart) autostart=1 ;;
            --deps) deps=1 ;;
            --no-access-rule) access_rule=0 ;;
            --ref) [[ $# -ge 2 && -n "$2" ]] || die '--ref needs a value'; ref="$2"; shift ;;
            --dir) [[ $# -ge 2 && -n "$2" ]] || die '--dir needs a value'; dir="$2"; shift ;;
            -h|--help) usage; exit 0 ;;
            *) usage >&2; exit 2 ;;
        esac
        shift
    done

    (( EUID != 0 )) || die 'Run this as your normal desktop user, not as root. It asks for sudo only when needed.'
    [[ "$(uname -s)" == Linux ]] || die 'MX4 Linux runs on Linux only.'

    # --- System packages ---------------------------------------------------
    if missing_system; then
        local command_line
        command_line="$(package_command)"
        [[ -n "$command_line" ]] || die 'Install git, Python 3.11+, Python GObject with Cairo, GTK 4, Libadwaita, python-evdev and dbus-python, then run this again. See docs/install.md.'
        if (( ! deps )); then
            printf 'Some system packages are missing. Install them with:\n\n  %s\n\nor run this installer again with --deps.\n' "$command_line" >&2
            exit 1
        fi
        # With curl | bash, stdin is this script: prompts must read the terminal instead.
        { : </dev/tty; } 2>/dev/null || die '--deps needs a terminal to ask for confirmation. Run the command above yourself.'
        say 'Installing system packages'
        $command_line </dev/tty
        ! missing_system || die 'System packages are still missing after installation. See docs/install.md.'
    fi

    # --- Source ------------------------------------------------------------
    local script="$script_path" project_dir
    if [[ -f "$script" && -f "$(dirname -- "$script")/scripts/setup.sh" && -f "$(dirname -- "$script")/pyproject.toml" ]]; then
        project_dir="$(cd -- "$(dirname -- "$script")" && pwd)"
        [[ -z "$ref" && -z "$dir" ]] || die '--ref and --dir only apply when downloading; you are running from a checkout.'
        say "Using this checkout: $project_dir"
    else
        local repo="${MX4_LINUX_REPO:-https://github.com/Dijo-404/mx4-linux.git}" tags
        project_dir="$(realpath -m -- "${dir:-${XDG_DATA_HOME:-$HOME/.local/share}/mx4-linux/app}")"
        if [[ -z "$ref" ]]; then
            tags="$(git ls-remote --tags --refs "$repo" 'v*')" || die "Cannot reach $repo"
            # Final releases only (vX.Y.Z); pre-release tags are never picked by default.
            ref="$(printf '%s\n' "$tags" | sed -n 's|.*refs/tags/\(v[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)$|\1|p' | sort -rV | head -n 1)"
            ref="${ref:-main}"
        fi
        if [[ -d "$project_dir/.git" ]]; then
            [[ -z "$(git -C "$project_dir" status --porcelain)" ]] \
                || die "$project_dir has local changes; commit or remove them, or choose another --dir."
            say "Updating $project_dir to $ref"
            git -C "$project_dir" fetch --quiet --depth 1 origin "$ref"
            git -C "$project_dir" checkout --quiet --detach FETCH_HEAD
        elif [[ -e "$project_dir" && -n "$(ls -A -- "$project_dir")" ]]; then
            die "$project_dir exists and is not an MX4 Linux checkout; choose another --dir."
        else
            say "Downloading MX4 Linux $ref to $project_dir"
            git clone --quiet --depth 1 --branch "$ref" -- "$repo" "$project_dir"
        fi
    fi

    # --- Install -----------------------------------------------------------
    say 'Setting up the Python environment'
    "$project_dir/scripts/setup.sh"

    local rule=/etc/udev/rules.d/70-mx4-linux.rules
    if (( access_rule )) && ! cmp -s -- "$project_dir/data/70-mx4-linux.rules" "$rule"; then
        say 'Installing the mouse access rule (asks for your sudo password)'
        "$project_dir/scripts/install-udev-rule.sh"
    fi

    say 'Adding the app launcher'
    if (( autostart )); then
        "$project_dir/scripts/install-desktop.sh" --autostart
    else
        "$project_dir/scripts/install-desktop.sh"
    fi

    local bin_dir="$HOME/.local/bin"
    local link="$bin_dir/mx4-linux" target="$project_dir/.venv/bin/mx4-linux"
    mkdir -p -- "$bin_dir"
    if [[ ! -e "$link" && ! -L "$link" ]] || [[ -L "$link" && "$(readlink -- "$link")" == */.venv/bin/mx4-linux ]]; then
        ln -sfn -- "$target" "$link"
    else
        printf 'Note: %s already exists and was left alone. Run %s directly.\n' "$link" "$target" >&2
    fi

    # A running login service keeps the old code until it restarts, and Quit before the update leaves it stopped.
    local unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mx4-linux.service"
    if [[ -f "$unit" ]] && grep -qF -- "$target" "$unit"; then
        if systemctl --user is-enabled --quiet mx4-linux.service 2>/dev/null; then
            systemctl --user restart mx4-linux.service 2>/dev/null || true
        else
            systemctl --user try-restart mx4-linux.service 2>/dev/null || true
        fi
    fi

    printf '\n'
    say 'MX4 Linux is installed.'
    printf '  Open it from your app menu, or run: mx4-linux\n'
    printf '  Check mouse access with:            mx4-linux doctor\n'
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) printf '  Add %s to your PATH to use the mx4-linux command.\n' "$bin_dir" ;;
    esac
}

# Piped (curl | bash) there is no script file; inside a function BASH_SOURCE would name the function.
script_path="${BASH_SOURCE[0]:-}"
# Everything runs from main, so bash has read the whole script before any command can read stdin.
main "$@"

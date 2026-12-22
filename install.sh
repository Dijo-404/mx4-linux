#!/usr/bin/env bash
# One-command install or update of MX4 Linux for the current user.
#
#   curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/Dijo-404/mx4-linux/main/install.sh | bash -s -- --deps --autostart
#
# Run from a checkout (./install.sh) to build and install that checkout instead of downloading a release.
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: install.sh [options]

Installs MX4 Linux for your user: the program, device access rule, app
launcher and a `mx4-linux` command in ~/.local/bin. Run again to update.

Options:
  --autostart        Also start MX4 Linux hidden at login, so enabled mouse
                     integration comes back after a reboot.
  --deps             Install missing system packages with pacman, apt or dnf
                     (uses sudo). Without it, the command to run is printed.
  --no-access-rule   Skip the udev device access rule (needs sudo otherwise).
  --ref REF          Release tag to install, or a branch to build from source,
                     which needs Rust. Default: the latest release.
  --dir PATH         Install location. Default:
                     ${XDG_DATA_HOME:-~/.local/share}/mx4-linux/app
  -h, --help         Show this help.

Environment: MX4_LINUX_REPO overrides the git URL to download from.
USAGE
}

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

# Packages for `run` (use a release) or `build` (compile a checkout).
package_command() {
    if command -v pacman >/dev/null 2>&1; then
        case "$1" in
            run) echo 'sudo pacman -S --needed gtk4 libadwaita fontconfig wtype' ;;
            build) echo 'sudo pacman -S --needed git base-devel rust gtk4 libadwaita gtk4-layer-shell fontconfig wtype' ;;
        esac
    elif command -v apt-get >/dev/null 2>&1; then
        case "$1" in
            run) echo 'sudo apt-get install -y libgtk-4-1 libadwaita-1-0 fontconfig wtype' ;;
            build) echo 'sudo apt-get install -y git build-essential pkg-config cargo libgtk-4-dev libadwaita-1-dev libgtk4-layer-shell-dev fontconfig wtype' ;;
        esac
    elif command -v dnf >/dev/null 2>&1; then
        case "$1" in
            run) echo 'sudo dnf install -y gtk4 libadwaita fontconfig wtype' ;;
            build) echo 'sudo dnf install -y git gcc pkgconf-pkg-config cargo gtk4-devel libadwaita-devel gtk4-layer-shell-devel fontconfig wtype' ;;
        esac
    fi
}

# The reason why this computer cannot compile the program, or nothing.
missing_to_build() {
    local tool
    for tool in git cargo cc pkg-config; do
        command -v "$tool" >/dev/null 2>&1 || { printf '%s is missing' "$tool"; return; }
    done
    pkg-config --print-errors --errors-to-stdout --exists \
        'gtk4 >= 4.12' 'libadwaita-1 >= 1.5' gtk4-layer-shell-0 2>&1 | head -n 1 || true
}

# The reason why the program does not start, or nothing. The dynamic linker names a missing or too old library.
missing_to_run() {
    local output
    output="$("$tree/bin/mx4-linux" --version 2>&1)" && return
    output="$(head -n 1 <<<"${output:-it ended without a message}")"
    printf '%s' "${output#"$tree/bin/"}"
}

# Call the check named $1 and install packages if it finds something missing. $2 selects the packages.
require() {
    local reason command_line
    reason="$("$1")"
    if [[ -z "$reason" ]] && { (( ! deps )) || command -v wtype >/dev/null 2>&1; }; then return; fi
    command_line="$(package_command "$2")"
    if (( ! deps )); then
        printf 'MX4 Linux cannot %s here: %s\n' "$2" "$reason" >&2
        [[ -n "$command_line" ]] || die 'Install the packages listed in docs/install.md, then run this again.'
        printf 'Install the system packages with:\n\n  %s\n\nor run this installer again with --deps.\n' "$command_line" >&2
        exit 1
    fi
    if [[ -n "$command_line" ]]; then
        # With curl | bash, stdin is this script: prompts must read the terminal instead.
        if { : </dev/tty; } 2>/dev/null; then
            say 'Installing system packages'
            # shellcheck disable=SC2086  # one word per argument
            $command_line </dev/tty || true
        elif [[ -n "$reason" ]]; then
            die "--deps needs a terminal to ask for confirmation. Run this yourself: $command_line"
        fi
    fi
    reason="$("$1")"
    [[ -z "$reason" ]] || die "MX4 Linux still cannot $2 here: $reason. See docs/install.md."
}

# Only a folder that an installer made may be replaced.
check_app_dir() {
    [[ -e "$app" ]] || return 0
    [[ -d "$app" ]] || die "$app is not a folder; choose another --dir."
    if [[ -x "$app/bin/mx4-linux" && -f "$app/data/mx4-linux.service" ]]; then return; fi
    [[ -n "$(ls -A -- "$app")" ]] || return 0
    # 0.2 was a clone without history. Anything beyond that is the work of its user.
    [[ -d "$app/.git" && -f "$app/src/mx4_linux/__init__.py" ]] \
        || die "$app exists and is not an MX4 Linux installation; choose another --dir."
    [[ "$(git -C "$app" status --porcelain && git -C "$app" stash list && git -C "$app" rev-list --count HEAD)" == 1 ]] \
        || die "$app has local changes or commits; move it away, or choose another --dir."
}

# Runs at every end: nothing temporary stays, and a failed update leaves the old version in place and running.
finish() {
    if [[ -n "$work" ]]; then
        if [[ -d "$work/old" && ! -e "$app" ]]; then mv -- "$work/old" "$app"; fi
        rm -rf -- "$work"
    fi
    if (( restart )); then systemctl --user start mx4-linux.service 2>/dev/null || true; fi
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

    app="$(realpath -m -- "${dir:-${XDG_DATA_HOME:-$HOME/.local/share}/mx4-linux/app}")"
    check_app_dir
    local here=''
    if [[ -f "$script_path" ]]; then here="$(cd -- "$(dirname -- "$script_path")" && pwd)"; fi
    trap finish EXIT
    # Beside the target, so that the new version only has to be renamed.
    mkdir -p -- "$(dirname -- "$app")"
    work="$(mktemp -d -- "$(dirname -- "$app")/.mx4-linux-install.XXXXXX")"
    local tree="$work/tree"

    # --- Program -----------------------------------------------------------
    if [[ -n "$here" && -f "$here/scripts/package.sh" && -f "$here/Cargo.toml" ]]; then
        [[ -z "$ref" ]] || die '--ref only applies when downloading; you are running from a checkout.'
        require missing_to_build build
        say "Building this checkout: $here"
        "$here/scripts/package.sh" "$tree"
    elif [[ -n "$here" && -x "$here/bin/mx4-linux" && "$here" != "$app" ]]; then
        [[ -z "$ref" ]] || die '--ref only applies when downloading; you are running from an unpacked release.'
        say "Using this unpacked release: $here"
        cp -a -- "$here" "$tree"
    else
        download
    fi
    require missing_to_run run

    # --- Install -----------------------------------------------------------
    local unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mx4-linux.service"
    if [[ -f "$unit" ]]; then
        # Start it again also if Quit before the update left it stopped.
        if systemctl --user is-enabled --quiet mx4-linux.service 2>/dev/null \
            || systemctl --user is-active --quiet mx4-linux.service 2>/dev/null; then restart=1; fi
        say 'Stopping the running MX4 Linux'
        systemctl --user stop mx4-linux.service 2>/dev/null || true
    fi
    # The new program would only bring the window of a running old one to the front.
    if busctl --user status io.github.mx4linux.Control >/dev/null 2>&1; then
        die 'MX4 Linux is running. Choose Quit MX4 Linux from its menu, then run this again.'
    fi

    say "Installing to $app"
    local helper
    for helper in "$app/bin/wtype" "$app/.venv/bin/wtype" "$here/.venv/bin/wtype"; do
        # Built by setup-wtype.sh, so it is in no package.
        if [[ -x "$helper" && ! -e "$tree/bin/wtype" ]]; then cp -- "$helper" "$tree/bin/wtype"; fi
    done
    if [[ -e "$app" ]]; then mv -- "$app" "$work/old"; fi
    mv -- "$tree" "$app"

    local bin_dir="$HOME/.local/bin"
    local link="$bin_dir/mx4-linux" target="$app/bin/mx4-linux"
    mkdir -p -- "$bin_dir"
    if [[ ! -e "$link" && ! -L "$link" ]] || [[ -L "$link" && "$(readlink -- "$link")" == */bin/mx4-linux ]]; then
        ln -sfn -- "$target" "$link"
    else
        printf 'Note: %s already exists and was left alone. Run %s directly.\n' "$link" "$target" >&2
    fi

    say 'Adding the app launcher'
    if (( autostart )); then
        "$app/scripts/install-desktop.sh" --autostart
    else
        "$app/scripts/install-desktop.sh"
    fi

    if (( access_rule )) && ! cmp -s -- "$app/data/70-mx4-linux.rules" /etc/udev/rules.d/70-mx4-linux.rules; then
        say 'Installing the mouse access rule (asks for your sudo password)'
        "$app/scripts/install-udev-rule.sh" \
            || printf 'The access rule is not installed. Run %s later.\n' "$app/scripts/install-udev-rule.sh" >&2
    fi

    printf '\n'
    say "$("$target" --version) is installed."
    printf '  Open it from your app menu, or run: mx4-linux\n'
    printf '  Check mouse access with:            mx4-linux doctor\n'
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) printf '  Add %s to your PATH to use the mx4-linux command.\n' "$bin_dir" ;;
    esac
    if ! command -v wtype >/dev/null 2>&1 && [[ ! -x "$app/bin/wtype" ]]; then
        printf '  Install the wtype package for keyboard shortcuts and text, or run this again with --deps.\n'
    fi
    if [[ -d "$here/.venv" ]]; then
        printf '  %s/.venv and .tools belong to the old Python version. You can delete them.\n' "$here"
    fi
}

# Put a release, or for other references and computers a build of the source, into $tree.
download() {
    local repo="${MX4_LINUX_REPO:-https://github.com/Dijo-404/mx4-linux.git}"
    local releases="${repo%.git}/releases"
    command -v curl >/dev/null 2>&1 || die 'curl is missing. Install it, then run this again.'
    if [[ -z "$ref" ]]; then
        # Redirects to the newest final release; pre-releases are never picked by default.
        ref="$(curl -fsSL -o /dev/null -w '%{url_effective}' "$releases/latest")" || die "Cannot reach $releases"
        ref="${ref##*/}"
        [[ "$ref" == v[0-9]* ]] || die "No release found at $releases. Use --ref main to build from source."
    fi
    if [[ "$ref" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ && "$(uname -m)" == x86_64 ]]; then
        local name="mx4-linux-${ref#v}-x86_64-linux" file
        say "Downloading MX4 Linux $ref"
        for file in SHA256SUMS "$name.tar.gz"; do
            curl -fsSL --proto-redir '=https' -o "$work/$file" "$releases/download/$ref/$file" \
                || die "Release $ref has no $file. Choose another --ref."
        done
        awk -v name="$name.tar.gz" '$2 == name' "$work/SHA256SUMS" >"$work/expected"
        # An empty list is an error for sha256sum too.
        (cd -- "$work" && sha256sum --check --status expected 2>/dev/null) \
            || die "The checksum of $name.tar.gz is wrong. Nothing was installed."
        tar --extract --gzip --file "$work/$name.tar.gz" --directory "$work" --no-same-owner
        mv -- "$work/$name" "$tree"
    else
        require missing_to_build build
        say "Downloading and building MX4 Linux $ref"
        git clone --quiet --depth 1 --branch "$ref" -- "$repo" "$work/source"
        [[ -f "$work/source/scripts/package.sh" ]] || die "$ref is a version before 0.3.0, which this installer cannot build."
        "$work/source/scripts/package.sh" "$tree"
    fi
}

app='' work='' restart=0
# Piped (curl | bash) there is no script file; inside a function BASH_SOURCE would name the function.
script_path="${BASH_SOURCE[0]:-}"
# Everything runs from main, so bash has read the whole script before any command can read stdin.
main "$@"

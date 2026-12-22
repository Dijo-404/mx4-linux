#!/usr/bin/env bash
set -Eeuo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
trap 'printf "FAILED %s: line %s\n" "${name:-}" "$LINENO" >&2; cat -- "$work/out" >&2 || true' ERR

failed() { printf 'FAILED %s: %s\n' "$name" "$*" >&2; [[ ! -f "$work/out" ]] || cat -- "$work/out" >&2; exit 1; }
equal() { [[ "$1" == "$2" ]] || failed "expected '$2', got '$1'"; }
contains() { grep -qF -- "$2" "$1" || failed "'$2' is not in $1: $(cat -- "$1")"; }
absent() { [[ ! -e "$1" && ! -L "$1" ]] || failed "$1 exists"; }

fakes="$work/fakes"
mkdir "$fakes"
export LOG="$work/log" STATE="$work/state" RELEASES="$work/server/mx4-linux/releases"
for command in udevadm modprobe; do
    printf '#!/bin/sh\necho "%s $*" >>"$LOG"\n' "$command" >"$fakes/$command"
done
cat >"$fakes/sudo" <<'FAKE'
#!/bin/sh
echo "sudo $*" >>"$LOG"
[ ! -e "$STATE/hang-up" ] || kill -HUP "$PPID"
FAKE
cat >"$fakes/systemctl" <<'FAKE'
#!/bin/sh
case "$2" in
    is-enabled|is-active) [ -e "$STATE/$2" ] ;;
    daemon-reload|enable) echo "systemctl $*" >>"$LOG"; [ ! -e "$STATE/no-session" ] ;;
    *) echo "systemctl $*" >>"$LOG" ;;
esac
FAKE
printf '#!/bin/sh\n[ -e "$STATE/running" ]\n' >"$fakes/busctl"
cat >"$fakes/curl" <<'FAKE'
#!/bin/sh
case "$*" in
    *releases/latest) printf 'https://github.com/x/mx4-linux/releases/tag/v9.9.9' ;;
    *) exec /usr/bin/curl "$@" ;;
esac
FAKE
chmod +x "$fakes"/*
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME
export PATH="$fakes:$PATH" MX4_LINUX_REPO="file://$work/server/mx4-linux.git" GIT_CONFIG_GLOBAL=/dev/null

release="mx4-linux-9.9.9-x86_64-linux"
pack() {
    local program_body="$1" tree="$work/$release"
    rm -rf -- "$tree"
    mkdir -p "$tree/bin" "$tree/data" "$tree/fonts" "$tree/scripts" "$RELEASES/download/v9.9.9"
    printf '#!/bin/sh\n%s\n' "$program_body" >"$tree/bin/mx4-linux"
    chmod +x "$tree/bin/mx4-linux"
    cp "$root"/data/* "$root/crates/app/icons/io.github.mx4linux.Control.svg" "$tree/data"
    cp "$root"/crates/app/assets/fonts/* "$tree/fonts"
    cp "$root"/scripts/{install-*,lib-*,setup-wtype}.sh "$tree/scripts"
    cp "$root/install.sh" "$tree"
    tar -czf "$RELEASES/download/v9.9.9/$release.tar.gz" -C "$work" "$release"
    (cd "$RELEASES/download/v9.9.9" && sha256sum "$release.tar.gz" >SHA256SUMS)
}

begin() {
    name="$1"
    export HOME="$work/home with spaces"
    rm -rf -- "$HOME" "$STATE" "$LOG" "$work/out"
    mkdir -p "$HOME" "$STATE"
    : >"$LOG"
    app="$HOME/.local/share/mx4-linux/app"
    unit="$HOME/.config/systemd/user/mx4-linux.service"
    link="$HOME/.local/bin/mx4-linux"
    pack 'echo "mx4-linux 9.9.9"'
}
install() { bash -s -- --no-access-rule "$@" <"$root/install.sh" >"$work/out" 2>&1; }
refused() { if install "$@"; then failed 'was not refused'; fi; }
nothing_left() { equal "$(find "$HOME/.local/share/mx4-linux" -name '.mx4-linux-install.*')" ''; }
old_version() {
    mkdir -p "$work/old-source/src/mx4_linux" "$(dirname -- "$unit")" "$(dirname -- "$link")" "$HOME/.config/mx4-linux"
    if [[ ! -d "$work/old-source/.git" ]]; then
        printf '.venv/\n' >"$work/old-source/.gitignore"
        touch "$work/old-source/src/mx4_linux/__init__.py"
        git -C "$work/old-source" init -q -b main
        for message in one two; do
            git -C "$work/old-source" add .
            git -C "$work/old-source" -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m "$message"
        done
        git -C "$work/old-source" tag v0.2.1
    fi
    git -c advice.detachedHead=false clone -q --depth 1 --branch v0.2.1 "file://$work/old-source" "$app"
    mkdir -p "$app/.venv/bin"
    printf '#!/bin/sh\necho old\n' | tee "$app/.venv/bin/mx4-linux" >"$app/.venv/bin/wtype"
    chmod +x "$app/.venv/bin"/*
    ln -s "$app/.venv/bin/mx4-linux" "$link"
    printf '[Service]\nExecStart="%s" gui --background\n' "$app/.venv/bin/mx4-linux" >"$unit"
    printf 'mine' >"$HOME/.config/mx4-linux/desktop.json"
}

begin 'first installation'
install
equal "$("$link" --version)" 'mx4-linux 9.9.9'
desktop="$HOME/.local/share/applications/io.github.mx4linux.Control.desktop"
contains "$desktop" "Exec=\"$app/bin/mx4-linux\""
[[ -f "$HOME/.local/share/icons/hicolor/scalable/apps/io.github.mx4linux.Control.svg" ]] || failed 'no icon'
absent "$unit"
equal "$(cat "$LOG")" ''
nothing_left

begin 'autostart and its removal'
install --autostart
contains "$unit" "ExecStart=\"$app/bin/mx4-linux\" gui --background"
contains "$unit" 'KillMode=process'
equal "$(grep -c '^ExecStart=' "$unit")" 1
equal "$(cat "$LOG")" $'systemctl --user daemon-reload\nsystemctl --user enable --now mx4-linux.service'
"$app/scripts/install-desktop.sh" --remove-autostart >/dev/null
absent "$unit"
contains "$LOG" 'systemctl --user disable --now mx4-linux.service'

begin 'migration of 0.2 with its login service'
old_version
touch "$STATE/is-enabled"
install
absent "$app/.venv"
absent "$app/src"
equal "$("$link" --version)" 'mx4-linux 9.9.9'
equal "$(readlink "$link")" "$app/bin/mx4-linux"
equal "$("$app/bin/wtype")" old
equal "$(cat "$HOME/.config/mx4-linux/desktop.json")" mine
contains "$unit" "ExecStart=\"$app/bin/mx4-linux\" gui --background"
equal "$(cat "$LOG")" $'systemctl --user stop mx4-linux.service\nsystemctl --user daemon-reload\nsystemctl --user start mx4-linux.service'
nothing_left
install
equal "$("$app/bin/wtype")" old

begin 'a service that is off stays off'
old_version
install
equal "$(grep -c 'user start' "$LOG" || true)" 0

begin 'migration without a user session'
old_version
touch "$STATE/no-session"
install
contains "$unit" "ExecStart=\"$app/bin/mx4-linux\" gui --background"
[[ -f "$HOME/.local/share/applications/io.github.mx4linux.Control.desktop" ]] || failed 'no launcher'

begin 'a running window is not replaced'
old_version
touch "$STATE/is-enabled" "$STATE/running"
refused
contains "$work/out" 'Quit MX4 Linux'
equal "$("$link")" old
equal "$(tail -n 1 "$LOG")" 'systemctl --user start mx4-linux.service'
nothing_left

begin 'a running program is not replaced without busctl'
old_version
touch "$STATE/running"
mkdir "$work/no-busctl"
ln -s /usr/bin/* "$work/no-busctl"
cp --remove-destination "$fakes"/* "$work/no-busctl"
mv -f -- "$work/no-busctl/busctl" "$work/no-busctl/pgrep"
PATH="$work/no-busctl" refused
contains "$work/out" 'Quit MX4 Linux'
equal "$("$link")" old
nothing_left
rm "$STATE/running"
PATH="$work/no-busctl" install
equal "$("$link" --version)" 'mx4-linux 9.9.9'

for change in 'touch new' 'git -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m mine'; do
    begin "work in the old folder is kept: $change"
    old_version
    (cd "$app" && $change)
    refused
    contains "$work/out" 'local changes or commits'
    equal "$("$link")" old
    equal "$(cat "$LOG")" ''
done

begin 'a folder of something else is kept'
mkdir -p "$HOME/data"
touch "$HOME/data/file"
refused --dir "$HOME/data"
[[ -f "$HOME/data/file" ]] || failed 'file is gone'

begin 'a damaged download changes nothing'
old_version
printf 'x' >>"$RELEASES/download/v9.9.9/$release.tar.gz"
refused
contains "$work/out" 'checksum'
equal "$("$link")" old
nothing_left

begin 'an archive missing from the checksums changes nothing'
printf '%064d  other.tar.gz\n' 0 >"$RELEASES/download/v9.9.9/SHA256SUMS"
refused
contains "$work/out" 'checksum'
absent "$app"

begin 'a program that cannot start changes nothing'
old_version
pack 'echo "error while loading shared libraries: libadwaita-1.so.0" >&2; exit 127'
refused
contains "$work/out" 'libadwaita-1.so.0'
equal "$(grep -c 'install -y' "$work/out" || true)" 0
equal "$("$link")" old
equal "$(cat "$LOG")" ''

begin 'an unknown release'
refused --ref v1.2.3
contains "$work/out" 'Release v1.2.3 has no'

begin 'a command of the user is kept, and another folder can be used'
mkdir -p "$(dirname -- "$link")"
echo mine >"$link"
install --ref v9.9.9 --dir "$HOME/else where"
equal "$(cat "$link")" mine
equal "$("$HOME/else where/bin/mx4-linux")" 'mx4-linux 9.9.9'

begin 'an unpacked release'
"$work/$release/install.sh" --no-access-rule >"$work/out" 2>&1
equal "$("$link")" 'mx4-linux 9.9.9'
[[ -x "$work/$release/bin/mx4-linux" ]] || failed 'the unpacked release was moved away'

begin 'the installed installer updates through a symlinked home'
install
ln -s -- "$HOME" "$work/linked home"
HOME="$work/linked home" "$work/linked home/.local/share/mx4-linux/app/install.sh" --no-access-rule >"$work/out" 2>&1
contains "$work/out" 'Downloading MX4 Linux v9.9.9'

begin 'the installed installer updates its own folder'
install --dir "$HOME/custom"
pack 'echo "mx4-linux 9.9.10"'
"$HOME/custom/install.sh" --no-access-rule >"$work/out" 2>&1
equal "$("$link" --version)" 'mx4-linux 9.9.10'
equal "$(readlink "$link")" "$HOME/custom/bin/mx4-linux"
absent "$app"

begin 'the access rule is installed through sudo when it differs'
printf '#!/bin/sh\nexit 1\n' >"$fakes/cmp"
chmod +x "$fakes/cmp"
bash "$root/install.sh" --help >/dev/null
"$work/$release/install.sh" >"$work/out" 2>&1
[[ "$(cat "$LOG")" == "sudo -- "*/tree/scripts/install-udev-rule.sh ]] || failed "$(cat "$LOG")"

begin 'closing the terminal at the sudo prompt keeps the old version'
old_version
touch "$STATE/is-enabled" "$STATE/hang-up"
code=0
"$work/$release/install.sh" >"$work/out" 2>&1 || code=$?
equal "$code" 129
equal "$("$link")" old
contains "$unit" "$app/.venv/bin/mx4-linux"
equal "$(tail -n 1 "$LOG")" 'systemctl --user start mx4-linux.service'
nothing_left

begin 'autostart without a user session still adds the access rule and launcher'
touch "$STATE/no-session"
code=0
"$work/$release/install.sh" --autostart >"$work/out" 2>&1 || code=$?
rm "$fakes/cmp"
equal "$code" 1
contains "$LOG" '/tree/scripts/install-udev-rule.sh'
[[ -f "$desktop" ]] || failed 'no launcher'

begin 'wrong options'
code=0
install --bogus || code=$?
equal "$code" 2

begin 'names that need quoting'
odd="$HOME/a%b\$c"
install --dir "$odd" --autostart
contains "$HOME/.local/share/applications/io.github.mx4linux.Control.desktop" "Exec=\"$HOME/a%%b\\\\\$c/bin/mx4-linux\""
contains "$unit" "ExecStart=\"$HOME/a%%b\$c/bin/mx4-linux\" gui --background"
begin 'a name that systemd cannot start'
refused --dir "$HOME/quote\"d" --autostart
contains "$work/out" 'Autostart needs'
absent "$unit"

name='rule scripts change nothing in a dry run'
for script in install-udev-rule install-input-access; do
    : >"$LOG"
    "$root/scripts/$script.sh" --dry-run >"$work/out"
    contains "$work/out" 'nothing changed'
    contains "$work/out" 'udevadm control --reload-rules'
    equal "$(cat "$LOG")" ''
done

name='only the devices of the rule are triggered'
# shellcheck source=scripts/lib-device-access.sh
source "$root/scripts/lib-device-access.sh"
mkdir -p "$work/hidraw/hidraw4/device"
while read -r id expected; do
    printf 'HID_NAME=Mouse\nHID_ID=%s\n' "$id" >"$work/hidraw/hidraw4/device/uevent"
    equal "$id $(mx4_hidraw_paths "$work/hidraw" | tr '\0' '\n' | wc -l)" "$id $expected"
done <<'IDS'
0003:0000046D:0000C548 1
0005:0000046D:0000B042 1
0005:0000046D:0000B048 1
0003:0000046D:0000C52B 0
0003:0000320F:0000C548 0
0003:0000046D:0000B042 0
0005:0000046D:0000C548 0
IDS

printf 'All installer tests passed.\n'

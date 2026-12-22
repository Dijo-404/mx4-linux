#!/usr/bin/env bash
set -euo pipefail
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/scripts" "$work/crates/sample"
touch "$work/install.sh"
cp -- "$(dirname -- "${BASH_SOURCE[0]}")/check-clean.sh" "$work/scripts"

expect() {
    local wanted="$1" code="$2" output status=0
    { printf '%b\n' "$code"; printf 'fn a() {}\n%.0s' {1..300}; } >"$work/crates/sample/lib.rs"
    output="$("$work/scripts/check-clean.sh")" || status=$?
    if [[ -z "$wanted" ]]; then
        [[ "$status $output" == '0 ' ]] && return
    else
        [[ "$status $output" == "1 "*"$wanted"* ]] && return
    fi
    printf 'Expected "%s", got %s "%s" for:\n%b\n' "$wanted" "$status" "$output" "$code" >&2
    exit 1
}

expect '' 'let x = 1;'
expect '' '// If the mouse sleeps, the first reply is lost\nlet x = 1;\n\n// The panel needs a second write'
expect '' '// SAFETY: the pointer is valid\n// until the window closes'
expect '' '// let the mouse settle before the read'
expect '' '// Does the mouse answer (or not)?'
expect '' 'let x = "a { /* flat */ }";'
expect '' "let a = '\"'; let b = \"x // y\";"
expect '' 'let x = "https://example.org/"; let y = 1;'
expect 'doc or block comment' '/// Text'
expect 'doc or block comment' 'let x = /* why */ 3;'
expect 'doc or block comment' 'let x = 1; /* one\ntwo */'
expect 'doc or block comment' '#[cfg_attr(all(), doc = "Text")]'
expect 'more than one comment line' '// one\n\n// two'
expect 'commented-out code' '// let x = foo(bar)'
expect 'commented-out code' 'let x = foo // let y = 2;'
expect 'commented-out code' 'let x = foo; // let y = 2;'
expect 'commented-out code' 'foo(); //let y = 2;'
expect 'commented-out code' '// SAFETY: the pointer is valid\n// foo(bar);'

printf 'All comment rule tests passed.\n'

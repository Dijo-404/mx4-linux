#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

mapfile -d '' files < <(find install.sh scripts crates -type f \( -name '*.rs' -o -name '*.sh' \) -print0 | sort -z)
awk '
function fail(problem) { printf "%s:%d: %s\n", FILENAME, FNR, problem; failed = 1 }
FNR == 1 {
    rust = FILENAME ~ /\.rs$/
    split(FILENAME, path, "/")
    crate = path[1] == "crates" ? path[2] : ""
    run = 0
}
{ text = $0; sub(/^[ \t]+/, "", text) }
crate && rust { lines[crate]++ }
rust && text ~ /^(\/\/\/|\/\/!|\/\*|#!?\[(.*[ (,])?doc *=)|[;,(){}] *\/\*/ { fail("doc or block comment") }
text !~ (rust ? "^//" : "^#([^!]|$)") || text ~ /^# shellcheck / {
    if (text != "") run = 0
    if (crate && rust && text ~ /[;,(){}] *\/\/ /) comments[crate]++
    next
}
{ if (crate && rust) comments[crate]++ }
++run == 1 { exempt = text ~ /SAFETY:|SPDX|GPL-|\(MIT\)/ }
run == 2 && !exempt { fail("more than one comment line") }
rust && text ~ /([;{}]|\)[?,]|=>.*,)$|^\/\/ *(#!?\[|let |fn |pub |use [a-z_]+::)/ { fail("commented-out code") }
!rust && text ~ /([;{}\\]|; (then|do))$|^# *(fi|done|esac|else)$|^# *(local |export |[A-Za-z_]+=|(echo|printf|cd|rm|cp|mv|install|sudo) +[-"$\/])/ { fail("commented-out code") }
END {
    for (crate in lines) if (comments[crate] * 100 > lines[crate]) {
        printf "crates/%s: %d comment lines in %d lines are more than 1 percent\n", crate, comments[crate], lines[crate]
        failed = 1
    }
    exit failed
}' "${files[@]}"

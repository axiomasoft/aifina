#!/usr/bin/env bash
# Scan both tracked and new files, including changes made before staging.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

reject_matches() {
    local rc
    if git grep --untracked -nI -E "$@"; then
        echo 'Disallowed relative dependency, floating branch or unused patch' >&2
        exit 1
    else
        rc=$?
        if (( rc != 1 )); then exit "$rc"; fi
    fi
}

quote="[\"']"
assign="${quote}?[[:space:]]*[:=][[:space:]]*${quote}?"
reject_matches "(^|[^[:alnum:]_])(path|url)${assign}\.\./|(file|link):\.\./|branch${assign}main${quote}|(COPY|ADD)[[:space:]]+.*\.\./" \
    -- Cargo.toml '*/Cargo.toml' composer.json '*/composer.json' package.json '*/package.json' \
       'Containerfile*' '*/Containerfile*'
reject_matches '^\[\[patch\.unused\]\]' -- Cargo.lock

#!/usr/bin/env bash
# Keep producer profiles at the bridge boundary. Run from the repository root.
# git grep scans tracked and untracked, non-ignored files (so target/ and node_modules/ stay
# out) and needs no extra tool on the CI runners, which do not ship ripgrep.
set -euo pipefail

boundary=(crates apps packs migrations infra contracts)
excludes=(':(exclude,glob)**/target/**' ':(exclude,glob)**/node_modules/**'
          ':(exclude,glob)crates/aifina-rs/crates/aifina-bridges/**')
tokens='flexcrm|airesto|agelto|billium|x-flex-sibling-token|crm_policy_epoch'

# git grep and grep exit 1 for an empty result and >1 for an incomplete scan.
require_no_matches() {
    if "$@"; then
        return 1
    else
        test "$?" -eq 1
    fi
}

require_no_matches git grep --untracked -I -n -i -E "$tokens" -- "${boundary[@]}" "${excludes[@]}" \
    ':(exclude,glob)**/Cargo.lock' \
    ':(exclude)crates/aifina-rs/crates/aifina-ci/src/statutory_vector.rs'
paths=$(git ls-files --cached --others --exclude-standard -- "${boundary[@]}" "${excludes[@]}")
require_no_matches grep -i -E "$tokens" <<< "$paths"
require_no_matches git grep --untracked -I -n -E 'aifina_bridges::(flexcrm|finbridge::billium)' \
    -- crates packs "${excludes[@]}"

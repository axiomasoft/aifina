#!/usr/bin/env bash
# Keep producer profiles at the bridge boundary. Run from the repository root.
set -euo pipefail

boundary=(crates apps packs migrations infra contracts)
filters=(--glob '!**/target/**' --glob '!**/node_modules/**'
         --glob '!crates/aifina-rs/crates/aifina-bridges/**')
tokens='flexcrm|airesto|agelto|billium|x-flex-sibling-token|crm_policy_epoch'

# rg exits 1 for an empty result and 2 for an incomplete scan.
require_no_matches() {
    if "$@"; then
        return 1
    else
        test "$?" -eq 1
    fi
}

require_no_matches rg -in "${filters[@]}" --glob '!**/Cargo.lock' \
    --glob '!crates/aifina-rs/crates/aifina-ci/src/statutory_vector.rs' \
    "$tokens" "${boundary[@]}"
paths=$(find "${boundary[@]}" \
    \( -name target -o -name node_modules -o -path crates/aifina-rs/crates/aifina-bridges \) -prune -o -print)
require_no_matches rg -i "$tokens" <<< "$paths"
require_no_matches rg -n "${filters[@]}" 'aifina_bridges::(flexcrm|finbridge::billium)' crates packs

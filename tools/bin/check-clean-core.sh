#!/usr/bin/env bash
# Keep producer profiles at the bridge boundary and enforce Clean Core invariants.
# Run from the repository root.
# git grep scans tracked and untracked, non-ignored files (so target/ and node_modules/ stay
# out) and needs no extra tool on the CI runners, which do not ship ripgrep.
set -euo pipefail

boundary=(crates apps packs migrations infra contracts)
excludes=(':(exclude,glob)**/target/**' ':(exclude,glob)**/node_modules/**'
          ':(exclude,glob)crates/aifina-bridges/**')
tokens='flexcrm|airesto|agelto|billium|x-flex-sibling-token|crm_policy_epoch'

# git grep and grep exit 1 for an empty result and >1 for an incomplete scan.
require_no_matches() {
    if "$@"; then
        return 1
    else
        test "$?" -eq 1
    fi
}

# 1. Producer profiles must stay at the bridge boundary.
require_no_matches git grep --untracked -I -n -i -E "$tokens" -- "${boundary[@]}" "${excludes[@]}" \
    ':(exclude,glob)**/Cargo.lock' \
    ':(exclude)crates/aifina-ci/src/statutory_vector.rs'
paths=$(git ls-files --cached --others --exclude-standard -- "${boundary[@]}" "${excludes[@]}")
require_no_matches grep -i -E "$tokens" <<< "$paths"
require_no_matches git grep --untracked -I -n -E 'aifina_bridges::(flexcrm|finbridge::billium)' \
    -- crates packs "${excludes[@]}"

# 2. Core-to-Pack Ban: axioma-* and core aifina-* crates must not depend on packs/*.
core_manifests=(
    'crates/axioma-*/Cargo.toml'
    'crates/aifina-*/Cargo.toml'
    ':(exclude)crates/aifina-server/Cargo.toml'
    ':(exclude)crates/aifina-testkit/Cargo.toml'
    ':(exclude)crates/aifina-api/Cargo.toml'
    ':(exclude)crates/aifina-client-bridge/Cargo.toml'
    ':(exclude)crates/aifina-store-sqlite/Cargo.toml'
)
require_no_matches git grep --untracked -I -n -E '(packs/|aifina-pack-)' -- "${core_manifests[@]}"

# 3. Clean Core Token Ban inside axioma-* crates.
# Known legacy discrepancy: `crates/axioma-banking/src/domain/mod.rs` destructures
# `aifina_parties::domain::BankAccountRef::RuBikAcc { bik, .. }`.
axioma_tokens='\b(fns|knd|mchd|58n|54fz|63fz|402fz|rsbu|inn|snils|bik|usn|osno|kudir|pbu18|egais|diadoc|saby|proxyma|astral|kontur)\b'
if hits=$(git grep --untracked -I -n -i -E "$axioma_tokens" -- 'crates/axioma-*' ':(exclude,glob)**/target/**'); then
    filtered=$(grep -v -F 'Self::RuBikAcc { bik,' <<< "$hits" || true)
    if [[ -n "$filtered" ]]; then
        echo "$filtered" >&2
        exit 1
    fi
fi

# 4. No Cross-Store / TaxStorePort / Cross-Crate Relative Include Ban.
# Note: `aifina-store-pg -> aifina-store-sqlite` is tracked in shrink-only `workspace-boundaries.allow` (R1).
require_no_matches git grep --untracked -I -n -E 'aifina-store-pg' -- 'crates/aifina-store-sqlite/Cargo.toml'

# TaxStorePort must not be imported outside aifina-tax, store adapters, or allowlisted legacy crates.
require_no_matches git grep --untracked -I -n -E '\bTaxStorePort\b' -- \
    'crates/' \
    ':(exclude,glob)**/target/**' \
    ':(exclude)crates/aifina-tax/**' \
    ':(exclude)crates/aifina-store-pg/**' \
    ':(exclude)crates/aifina-store-sqlite/**' \
    ':(exclude)crates/aifina-analytics/**' \
    ':(exclude)crates/aifina-docs/**' \
    ':(exclude)crates/aifina-migration/**' \
    ':(exclude)crates/aifina-ci/**'

# Cross-crate relative include_str!("../.. is forbidden inside axioma-* crates.
require_no_matches git grep --untracked -I -n -E 'include_str!\("\.\./\.\.' -- 'crates/axioma-*' ':(exclude,glob)**/target/**'

# Product studios and migration must resolve local chart numbers and tax labels through profiles.
require_no_matches git grep --untracked -I -n -i -E '(^|[^0-9])76[.]|ИНН|ФНС|КНД|СНИЛС|\bОСНО\b|УСН|НДС|ЕГРЮЛ|Росси[ия]' -- \
    crates/aifina-migration/src crates/aifina-studio/src
require_no_matches git grep --untracked -I -n -E '(^|[^0-9])76[.]' -- crates/aifina-migration crates/aifina-studio
require_no_matches git grep --untracked -I -n -i -E '\b(fns|knd|mchd|osno|snils|kudir|pbu18|egais|diadoc|saby|proxyma|astral|kontur)\b|2, *4, *10, *3, *5, *9, *4, *6, *8' -- \
    crates/aifina-migration/src crates/aifina-studio/src

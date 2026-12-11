#!/usr/bin/env bash
# =============================================================================
# AiFina 2.0 — M4 GA 6-Block Release Acceptance Harness (`tools/bin/aifina-acceptance.sh`)
# Exit Codes:
#   0  = All 6 qualification blocks passed
#   1  = Gate / repro / SBOM / SLSA / review failure
#   2  = Invalid CLI arguments or missing mandatory flags
#   11 = Negative canary failure (`CANARY_SILENT_FAILURE`)
#   12 = Zero-Skip violation (`ZERO_SKIP_VIOLATION`)
#   62 = Broken 13-phase Git ancestor lineage (`ANCESTOR_BROKEN`)
#   64 = HARD STOP D6-4 (`AUTHOR_HISTORY_COLLISION`)
# =============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="${AIFINA_REPO_DIR:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
EVIDENCE_DIR="${AIFINA_EVIDENCE_DIR:-$REPO_DIR/build/release-evidence}"

STAGE=""
PROFILE="fast"
RECEIPTS_RO=""
LINEAGE_FILE=""
VERIFY_REPRO_OCI=0
EMIT_SBOM_SLSA=0
PRINT_PLAN=0

usage() {
  cat <<'EOF'
Usage: tools/bin/aifina-acceptance.sh --stage=<candidate|premerge|postmerge> \
  [--profile=<fast|full>] [--supervisor-receipts-ro=<path>] [--lineage=<path>] \
  [--verify-reproducible-oci] [--emit-sbom-slsa] [--print-plan]
EOF
}

assert_no_matches() {
  if "$@"; then
    return 1
  else
    test "$?" -eq 1
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --stage=*) STAGE="${1#*=}"; shift ;;
    --stage) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; STAGE="$2"; shift 2 ;;
    --profile=*) PROFILE="${1#*=}"; shift ;;
    --profile) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; PROFILE="$2"; shift 2 ;;
    --supervisor-receipts-ro=*) RECEIPTS_RO="${1#*=}"; shift ;;
    --supervisor-receipts-ro) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; RECEIPTS_RO="$2"; shift 2 ;;
    --lineage=*) LINEAGE_FILE="${1#*=}"; shift ;;
    --lineage) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; LINEAGE_FILE="$2"; shift 2 ;;
    --verify-reproducible-oci) VERIFY_REPRO_OCI=1; shift ;;
    --emit-sbom-slsa) EMIT_SBOM_SLSA=1; shift ;;
    --print-plan) PRINT_PLAN=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

case "$STAGE" in
  candidate|premerge|postmerge) ;;
  *) echo "Mandatory --stage=candidate|premerge|postmerge required" >&2; usage >&2; exit 2 ;;
esac

case "$PROFILE" in
  fast|full) ;;
  *) echo "Invalid --profile=$PROFILE (expected fast|full)" >&2; exit 2 ;;
esac

if [[ "$PRINT_PLAN" -eq 1 ]]; then
  echo "AIFINA_GA_ACCEPTANCE_PLAN stage=$STAGE profile=$PROFILE"
  echo "  [B1] Clean Core, Canary (EXIT 11), Workspace Boundaries, Lint, Pooler Tx, fmt/clippy/deny, ctx, Thin UI"
  echo "  [B2] 3-Contour E2E-01..E2E-24, UiSchemaV2 Parity, DDL Parity, FORCE RLS, PII Gate, 3-OS Sandbox Matrix"
  echo "  [B3] Corpus Lock (D6-2), 324 Golden + packs/ru+ae Parity, L3 MCP, 440/440 RFC 8785 JCS"
  echo "  [B4] VOPR 10k, Chaos F01..F15, H10 Coverage >= 0.90, Zero-Skip (EXIT 12)"
  echo "  [B5] Reproducible Double-Build & Rootless OCI, 5-OS ABI, CycloneDX 1.6, SPDX 2.3, cargo-auditable, SLSA v1.0, 4-Role TUF"
  echo "  [B6] 13-Phase Git Ancestor Lineage (EXIT 62) + Mandatory Double Review (RO Receipts, D6-4 EXIT 64)"
  exit 0
fi

cd "$REPO_DIR"
mkdir -p "$EVIDENCE_DIR"
CANDIDATE_SHA="${CANDIDATE_SHA:-$(git rev-parse HEAD)}"
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1765000000}"

echo "[B1/6] Clean Core, Canary (EXIT 11), Boundaries, Lint, fmt/clippy/deny, ctx & Thin UI..."
"$SCRIPT_DIR/check-clean-core.sh"
test ! -d "$REPO_DIR/apps/aifina-client/web"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary-gate --expect=17
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- workspace-boundaries
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint-workspace
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo fmt --manifest-path "$MANIFEST" --all -- --check
if [[ "$PROFILE" == "full" ]]; then
  cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
else
  cargo clippy --manifest-path "$MANIFEST" -p aifina-release-gate --all-targets -- -D warnings
fi
if cargo deny --version >/dev/null 2>&1; then
  cargo deny --manifest-path "$MANIFEST" check
else
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- deny-check
fi
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness
if [[ -d "$REPO_DIR/apps/aifina-web" && -x "$REPO_DIR/apps/aifina-web/node_modules/.bin/tsc" ]]; then
  (cd "$REPO_DIR/apps/aifina-web" && ./node_modules/.bin/tsc --noEmit)
fi
if [[ "$PROFILE" == "full" && -d "$REPO_DIR/apps/aifina-client" ]]; then
  (cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test --no-pub)
fi

echo "[B2/6] 3-Contour E2E-01..E2E-24, UiSchemaV2 Parity, FORCE RLS, PII & 3-OS Sandbox Matrix..."
cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- \
  e2e-matrix --repo "$REPO_DIR" --emit "$EVIDENCE_DIR/e2e-matrix.jcs.json"
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- ddl-parity --check-idempotent
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
if [[ "$PROFILE" == "full" ]]; then
  cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test paired_force_rls_and_8guc_isolation
fi

echo "[B3/6] Corpus Lock (D6-2), 324 Golden + packs/ru+ae Parity, L3 MCP & 440/440 RFC 8785 JCS..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- \
  verify-corpus-lock --manifest=tools/statutory_harness/vectors.lock.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- jcs-gate --vectors=440
if [[ "$PROFILE" == "full" ]]; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- \
    statutory-gate --target-phases=P04,P05,P06,P09,P10,P11,P12 --mode=full --offline-xsd --shadow-uppsala --parity-pack=ae
fi

echo "[B4/6] VOPR 10k, Chaos F01..F15, H10 Coverage >= 0.90 & Zero-Skip (EXIT 12)..."
if [[ "$PROFILE" == "full" ]]; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- vopr --traces=10000 --steps=500
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- chaos --scenarios=F01..F15
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- h10-coverage-gate --min-coverage=0.90
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode=full --suite=dual-db
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode=full --suite=property
else
  cargo test --manifest-path "$MANIFEST" -p aifina-release-gate --lib
fi

echo "[B5/6] Reproducible OCI, 5-OS ABI, CycloneDX 1.6 / SPDX 2.3 SBOM, SLSA v1.0 & 4-Role TUF..."
for cf in \
  "$REPO_DIR/deploy/oci/Containerfile.aifina-server" \
  "$REPO_DIR/deploy/oci/Containerfile.aifina-parser-sandbox" \
  "$REPO_DIR/deploy/oci/Containerfile.aifina-web"; do
  test -f "$cf"
  grep -Fq "USER 65532:65532" "$cf"
done
grep -Fq 'panic = "unwind"' "$MANIFEST"
assert_no_matches rg -n 'panic\s*=\s*"abort"' "$MANIFEST"

SBOM_ARGS=(
  audit-sbom
  --cargo-lock "$REPO_DIR/crates/aifina-rs/Cargo.lock"
  --deny-toml "$REPO_DIR/crates/aifina-rs/deny.toml"
  --emit-cyclonedx "$EVIDENCE_DIR/cyclonedx.sbom.jcs.json"
  --emit-spdx "$EVIDENCE_DIR/spdx.sbom.jcs.json"
)
if [[ -f "$REPO_DIR/apps/aifina-web/package-lock.json" ]]; then
  SBOM_ARGS+=(--package-lock "$REPO_DIR/apps/aifina-web/package-lock.json")
fi
if [[ -f "$REPO_DIR/apps/aifina-client/pubspec.lock" ]]; then
  SBOM_ARGS+=(--pubspec-lock "$REPO_DIR/apps/aifina-client/pubspec.lock")
fi
cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- "${SBOM_ARGS[@]}"

if [[ "$VERIFY_REPRO_OCI" -eq 1 && -d "$EVIDENCE_DIR/build-a" && -d "$EVIDENCE_DIR/build-b" ]]; then
  cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- \
    verify-repro \
    --build-a "$EVIDENCE_DIR/build-a" \
    --build-b "$EVIDENCE_DIR/build-b" \
    --source-date-epoch "$SOURCE_DATE_EPOCH" \
    --cargo-toml "$MANIFEST" \
    --emit "$EVIDENCE_DIR/repro-digests.jcs.json"
fi

if [[ "$EMIT_SBOM_SLSA" -eq 1 && -n "${AIFINA_SLSA_KEY_SEED_HEX:-}" && -f "$EVIDENCE_DIR/repro-digests.jcs.json" ]]; then
  EVIDENCE_DIGEST=$(sha256sum "$EVIDENCE_DIR/e2e-matrix.jcs.json" | awk '{print $1}')
  cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- \
    attest-slsa \
    --candidate-sha "$CANDIDATE_SHA" \
    --evidence-digest "$EVIDENCE_DIGEST" \
    --subjects "$EVIDENCE_DIR/repro-digests.jcs.json" \
    --key-seed-hex "$AIFINA_SLSA_KEY_SEED_HEX" \
    --source-date-epoch "$SOURCE_DATE_EPOCH" \
    --emit "$EVIDENCE_DIR/slsa.provenance.v1.jcs.json"
fi

echo "[B6/6] 13-Phase Git Ancestor Lineage (EXIT 62) & Mandatory Double Review (EXIT 64 D6-4)..."
if [[ "$STAGE" == "premerge" || "$STAGE" == "postmerge" ]]; then
  if [[ -z "$LINEAGE_FILE" || -z "$RECEIPTS_RO" ]]; then
    echo "premerge/postmerge require --lineage=<path> and --supervisor-receipts-ro=<path>" >&2
    exit 2
  fi
  EVIDENCE_DIGEST="${AIFINA_EVIDENCE_DIGEST:-$(sha256sum "$EVIDENCE_DIR/e2e-matrix.jcs.json" | awk '{print $1}')}"
  cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- \
    verify-ancestor --repo "$REPO_DIR" --lineage "$LINEAGE_FILE" --stage "$STAGE"
  cargo run --manifest-path "$MANIFEST" -p aifina-release-gate -- \
    verify-double-review \
    --supervisor-receipts-ro="$RECEIPTS_RO" \
    --candidate-sha "$CANDIDATE_SHA" \
    --evidence-digest "$EVIDENCE_DIGEST"
else
  cargo test --manifest-path "$MANIFEST" -p aifina-release-gate --test sbom_slsa_and_ancestor_chain_verifier
fi

echo "AIFINA GA ACCEPTANCE [${STAGE}/${PROFILE}]: ALL 6 BLOCKS PASSED (EXIT 0)"
exit 0

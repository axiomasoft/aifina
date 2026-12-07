#!/usr/bin/env bash
# =============================================================================
# AiFina 2.0 — Unified Monorepo Acceptance Gate (`tools/bin/aifina-gate.sh`)
# Normative Sources: `plan/specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md` (§5.2)
#                    `plan/phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.7-*.md` (R1(c))
# Exit Codes:
#   0  = All required checks passed (0 `|| true` suppressions)
#   2  = Invalid MODE/args, invalid AIFINA_GATE_CARD, missing card file, or broken DAG
#   11 = Canary Gate failure (`CANARY_SILENT_FAILURE`)
#   12 = Zero-Skip violation (`ZERO_SKIP_VIOLATION`)
#   !=0 = Any other gate failure
# =============================================================================
set -euo pipefail

MODE="${1:-fast}"
CARD_MANIFEST="${2:-}"
case "$MODE" in
  fast|full|--print-plan) ;;
  *)
    echo "Usage: $0 <fast|full|--print-plan> [card_manifest]" >&2
    exit 2
    ;;
esac

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="${AIFINA_REPO_DIR:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
cd "$REPO_DIR"

MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
PLAN_DIR="${AIFINA_PLAN_DIR:-$REPO_DIR/plan}"

task="${AIFINA_GATE_CARD:-}"
if [[ -z "$task" ]]; then
  echo "AIFINA_GATE_CARD is required" >&2
  exit 2
fi

if [[ -z "${AIFINA_ACCEPTED_CARDS+x}" ]]; then
  echo "AIFINA_ACCEPTED_CARDS is required" >&2
  exit 2
fi

shopt -s nullglob
read -r -a accepted <<< "${AIFINA_ACCEPTED_CARDS}"
declare -A available=()
for id in "${accepted[@]}" "$task"; do
  if [[ ! "$id" =~ ^P([0-9]|1[012])\.([1-8])$ ]]; then
    echo "Invalid card ID: $id" >&2
    exit 2
  fi
  cards=("${PLAN_DIR}"/phases/phase-*/"$id"-*.md)
  if [[ ${#cards[@]} -ne 1 ]]; then
    echo "Expected exactly 1 card file for $id under ${PLAN_DIR}/phases/phase-*, found ${#cards[@]}" >&2
    exit 2
  fi
  available["$id"]="${cards[0]}"
done

ready() {
  [[ -n "${available[$1]:-}" ]]
}

for id in "${!available[@]}"; do
  row=$(grep -m1 '^| \*\*Concrete Dependencies\*\* |' "${available[$id]}" || true)
  while [[ "$row" =~ (P[0-9]+\.[0-9]+) ]]; do
    dep="${BASH_REMATCH[1]}"
    if ! ready "$dep"; then
      echo "$id missing accepted parent $dep" >&2
      exit 2
    fi
    row="${row#*"$dep"}"
  done
done

if ! ready P1.7; then
  echo "P1.7 must be in accepted cards or current AIFINA_GATE_CARD" >&2
  exit 2
fi

if [[ "$MODE" == "--print-plan" ]]; then
  echo "AIFINA_GATE_PLAN card=$task mode=$MODE"
  echo "  [1/6] canary-gate (EXIT 11), lint-workspace (L01..L17 + Country-Token Ban + Reuse First + Thin UI)"
  echo "  [2/6] verify-corpus-lock, verify-write-set (if card provided), ddl-parity, pooler-tx-lint (T13), json-schema-gate, jcs-gate (440), aifina-ctx verify-freshness"
  echo "  [3/6] cargo fmt --check, cargo clippy -D warnings, cargo-deny / aifina-ci deny-check, Thin UI (Flutter Native & React 19 TS)"
  echo "  [4/6] test-zero-skip --suite=dual-db (EXIT 12)$(ready P2.2 && echo ', rls-mutations M01..M14' || true)"
  echo "  [5/6] test-zero-skip --suite=property (EXIT 12)$(ready P4.5 && echo ', statutory-gate' || true)"
  if ready P12.5; then
    echo "  [6/6] full qualification: vopr 10k, chaos F01..F15, mutation-gate >= 0.90, h10-coverage-gate >= 0.90"
  fi
  exit 0
fi

echo "[1/6] Canary Gate (EXIT 11), Country-Token Ban, Reuse First (>250 LOC) & Thin UI Guards..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary-gate --expect=17
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- lint-workspace

echo "[2/6] Write Set Lock, DDL Parity, pooler_tx_lint, jsonschema >=0.28, JCS 440 & aifina-ctx..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest=tools/statutory_harness/vectors.lock.json
if [[ -n "$CARD_MANIFEST" ]]; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-write-set --card="$CARD_MANIFEST"
fi
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- ddl-parity --check-idempotent
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- json-schema-gate
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- jcs-gate --vectors=440
if ready P2.5; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
fi
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

echo "[3/6] Static Analysis (Rust Edition 2024 + deny policy + Thin Flutter Native + Thin React 19 Web)..."
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
if cargo deny --version >/dev/null 2>&1; then
  cargo deny --manifest-path "$MANIFEST" check
else
  if [[ "$MODE" == "full" ]]; then
    echo "cargo-deny binary is required in full mode" >&2
    exit 1
  fi
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- deny-check
fi

if [[ -d apps/aifina-client ]]; then
  (cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test --no-pub)
fi

if [[ -d apps/aifina-web ]]; then
  if [[ -x apps/aifina-web/node_modules/.bin/tsc ]]; then
    (cd apps/aifina-web && ./node_modules/.bin/tsc --noEmit && ./node_modules/.bin/vitest run)
  elif command -v tsc >/dev/null 2>&1; then
    (cd apps/aifina-web && tsc --noEmit)
  else
    if [[ "$MODE" == "full" ]]; then
      echo "apps/aifina-web node_modules / tsc is required in full mode" >&2
      exit 1
    fi
    echo "Note: apps/aifina-web/node_modules not present in fast mode; TS/UI invariants enforced via aifina-ci lint-workspace."
  fi
fi

echo "[4/6] Dual-DB Parity Zero-Skip (EXIT 12)..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode="${MODE}" --suite=dual-db
if ready P2.2; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutations --mutations=M01..M14 --expect-killed=14
fi

echo "[5/6] Stateful Property Suite Zero-Skip (EXIT 12)..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode="${MODE}" --suite=property
if ready P4.5; then
  targets=P04
  if ready P5.4; then targets+=,P05; fi
  if ready P6.8; then targets+=,P06; fi
  if ready P9.1; then targets+=,P09; fi
  if ready P10.6; then targets+=,P10; fi
  if ready P11.6; then targets+=,P11; fi
  if ready P12.2; then targets+=,P12; fi
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- statutory-gate \
    --target-phases="$targets" --mode="${MODE}" --offline-xsd --shadow-uppsala --parity-pack=ae
fi

if [[ "$MODE" == "full" ]] && ready P12.5; then
  echo "[6/6] Full Qualification: VOPR 10 000 traces + Chaos F01..F15 + cargo-mutants >= 90% + H10 Coverage..."
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- vopr --traces=10000 --steps=500
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- chaos --scenarios=F01..F15
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- mutation-gate --min-score=0.90
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- h10-coverage-gate --min-coverage=0.90
fi

echo "AIFINA GATE $task [${MODE^^}]: REQUIRED CHECKS PASSED (EXIT 0)"
exit 0

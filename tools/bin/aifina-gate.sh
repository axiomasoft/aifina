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
CARD_MANIFEST=""
PROFILE=""
usage="Usage: $0 <fast|full|--print-plan> [card_manifest] [--profile=m1-core|wave1]"
case "$MODE" in
  fast|full|--print-plan) ;;
  -h|--help)
    echo "$usage"
    exit 0
    ;;
  *)
    echo "$usage" >&2
    exit 2
    ;;
esac

if (( $# )); then shift; fi
for arg in "$@"; do
  case "$arg" in
    --profile=m1-core)
      if [[ -n "$PROFILE" || "$MODE" != fast ]]; then
        echo "m1-core requires a single profile and fast mode" >&2
        exit 2
      fi
      PROFILE=m1-core ;;
    --profile=wave1)
      if [[ -n "$PROFILE" || "$MODE" != full ]]; then
        echo "wave1 requires a single profile and full mode" >&2
        exit 2
      fi
      PROFILE=wave1 ;;
    --*) echo "$usage" >&2; exit 2 ;;
    *)
      if [[ -n "$CARD_MANIFEST" ]]; then echo "$usage" >&2; exit 2; fi
      CARD_MANIFEST="$arg" ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="${AIFINA_REPO_DIR:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
cd "$REPO_DIR"
"$SCRIPT_DIR/check-clean-core.sh"

MANIFEST="$REPO_DIR/Cargo.toml"
PLAN_DIR="${AIFINA_PLAN_DIR:-$REPO_DIR/plan}"

# W1-M8c is a release gate rather than a phase-card gate. It deliberately has
# no P0..P12 card DAG input. Keep this branch before the legacy card variables
# so a release operator can run the documented command without synthesising
# obsolete AIFINA_GATE_CARD/AIFINA_ACCEPTED_CARDS values.
if [[ "$PROFILE" == wave1 ]]; then
  if [[ -n "$CARD_MANIFEST" ]]; then
    echo "wave1 does not accept a phase card manifest" >&2
    exit 2
  fi
  source "$SCRIPT_DIR/../build-cache-lock.sh"
  echo "[wave1/1] Canary, workspace lint and corpus invariants..."
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- canary-gate --expect=17
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- lint-workspace
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest=tools/statutory_harness/vectors.lock.json
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- ddl-parity --check-idempotent
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- workspace-boundaries
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- json-schema-gate
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- jcs-gate --vectors=440
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

  echo "[wave1/2] Rust and client static analysis..."
  cargo fmt --manifest-path "$MANIFEST" --all -- --check
  cargo clippy --manifest-path "$MANIFEST" --workspace --all-targets -- -D warnings
  if cargo deny --version >/dev/null 2>&1; then
    cargo deny --manifest-path "$MANIFEST" check
  else
    echo "cargo-deny binary is required for the wave1 release gate" >&2
    exit 1
  fi

  if [[ -d apps/aifina-client ]]; then
    cargo build --manifest-path "$MANIFEST" --locked -p aifina-client-bridge
    bridge_lib=""
    for candidate in \
      "${CARGO_TARGET_DIR:-$REPO_DIR/target}/debug/libaifina_client_bridge.so" \
      "${CARGO_TARGET_DIR:-$REPO_DIR/target}/debug/libaifina_client_bridge.dylib" \
      "${CARGO_TARGET_DIR:-$REPO_DIR/target}/debug/aifina_client_bridge.dll"; do
      if [[ -f "$candidate" ]]; then bridge_lib="$candidate"; break; fi
    done
    if [[ -n "$bridge_lib" ]]; then export AIFINA_NATIVE_BRIDGE_LIB="$bridge_lib"; fi
    (cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
  fi

  if [[ -d apps/aifina-web ]]; then
    command -v pnpm >/dev/null 2>&1 || {
      echo "pnpm is required for the wave1 web gate" >&2
      exit 1
    }
    pnpm --dir apps/aifina-web run typecheck
    pnpm --dir apps/aifina-web test
  fi

  echo "[wave1/3] Full zero-skip workspace test suite..."
  cargo run --locked --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode=full --suite=all
  echo "AIFINA GATE wave1 [FULL]: REQUIRED CHECKS PASSED (EXIT 0)"
  exit 0
fi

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
  echo "  [2/6] verify-corpus-lock, verify-write-set (if card provided), ddl-parity, pooler-tx-lint (T13), workspace-boundaries (R1..R8), json-schema-gate, jcs-gate (440), aifina-ctx verify-freshness"
  echo "  [3/6] cargo fmt --check, cargo clippy -D warnings, cargo-deny / aifina-ci deny-check, Thin UI (Flutter Native + Vue 3.5 TS)"
  echo "  [4/6] test-zero-skip --suite=dual-db (EXIT 12)"
  echo "  [5/6] test-zero-skip --suite=property (EXIT 12)$(ready P4.5 && echo ', statutory-gate' || true)"
  if ready P12.5; then
    echo "  [6/6] full qualification: vopr 10k, chaos F01..F15, h10-coverage-gate >= 0.90"
  fi
  exit 0
fi

source "$SCRIPT_DIR/../build-cache-lock.sh"

if [[ "$PROFILE" == m1-core ]]; then
  if [[ "$task" != P8.7 ]] || ! ready P8.6; then
    echo "m1-core requires P8.7 and accepted dependency P8.6" >&2
    exit 2
  fi
  : "${CANDIDATE_SHA:?m1-core requires the sealed candidate SHA}"
  : "${SLICE_BASE:?m1-core requires the slice base}"
  if [[ -n "$CARD_MANIFEST" ]]; then
    cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-write-set --card="$CARD_MANIFEST"
  fi
  "$SCRIPT_DIR/card-gate.sh" -p aifina-qualification --base "$SLICE_BASE" --max-added-loc 1200 --max-file-loc 480
  cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness
  cargo run --manifest-path "$MANIFEST" -p aifina-qualification -- m1-qualify \
    --candidate-sha "$CANDIDATE_SHA" --emit-evidence build/m1-qualification/evidence-report.jcs.json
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
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- workspace-boundaries
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- json-schema-gate
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- jcs-gate --vectors=440
if ready P2.5; then
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pii-ledger-leak-gate
fi
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

echo "[3/6] Static Analysis (Rust Edition 2024 + deny policy + Thin Flutter Native + Thin Vue 3.5 Web)..."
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
  if [[ -x apps/aifina-web/node_modules/.bin/vue-tsc ]]; then
    (cd apps/aifina-web && ./node_modules/.bin/vue-tsc --noEmit && ./node_modules/.bin/vitest run)
  elif command -v vue-tsc >/dev/null 2>&1; then
    (cd apps/aifina-web && vue-tsc --noEmit)
  else
    if [[ "$MODE" == "full" ]]; then
      echo "apps/aifina-web node_modules / vue-tsc is required in full mode" >&2
      exit 1
    fi
    echo "Note: apps/aifina-web/node_modules not present in fast mode; TS/UI invariants enforced via aifina-ci lint-workspace."
  fi
fi

echo "[4/6] Dual-DB Parity Zero-Skip (EXIT 12)..."
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- test-zero-skip --mode="${MODE}" --suite=dual-db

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
  echo "[6/6] Full Qualification: VOPR 10 000 traces + Chaos F01..F15 + H10 Coverage..."
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- vopr --traces=10000 --steps=500
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- chaos --scenarios=F01..F15
  cargo run --manifest-path "$MANIFEST" -p aifina-ci -- h10-coverage-gate --min-coverage=0.90
fi

echo "AIFINA GATE $task [${MODE^^}]: REQUIRED CHECKS PASSED (EXIT 0)"
exit 0

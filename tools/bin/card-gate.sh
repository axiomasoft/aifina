#!/usr/bin/env bash
# =============================================================================
# AiFina 2.0 — Fast Scoped Anti-Bloat Card Gate (`tools/bin/card-gate.sh`)
# Usage:
#   tools/bin/card-gate.sh -p <crate_1> [-p <crate_2> ...] \
#     [--base <git_ref>] [--max-added-loc 1800] [--max-file-loc 480] [--skip-tests]
# Zero mutation testing; never runs full `--workspace`.
# =============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="${AIFINA_REPO_DIR:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
cd "$REPO_DIR"

MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
PKGS=()
BASE_REF="HEAD"
MAX_ADDED_LOC=1800
MAX_FILE_LOC=480
SKIP_TESTS=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    -p) PKGS+=("-p" "$2"); shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    --max-added-loc) MAX_ADDED_LOC="$2"; shift 2 ;;
    --max-file-loc) MAX_FILE_LOC="$2"; shift 2 ;;
    --skip-tests) SKIP_TESTS=1; shift ;;
    -h|--help)
      sed -n '2,8p' "$0"
      exit 0
      ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ ${#PKGS[@]} -eq 0 ]]; then
  echo "At least one -p <crate> is required (scoped card gate never runs --workspace)." >&2
  exit 2
fi

echo "[1/6] File & diff Rust LOC budget check (file<=${MAX_FILE_LOC}, added<=${MAX_ADDED_LOC}, base=${BASE_REF})..."
CHANGED_RS=$(git diff --name-only --diff-filter=AM "$BASE_REF" -- '*.rs' 2>/dev/null || true)
UNTRACKED_RS=$(git ls-files --others --exclude-standard -- '*.rs' 2>/dev/null || true)
ALL_RS=$(printf '%s\n%s\n' "$CHANGED_RS" "$UNTRACKED_RS" | awk 'NF && !seen[$0]++')

while IFS= read -r f; do
  [[ -z "$f" || ! -f "$f" ]] && continue
  [[ "$f" == *"frb_generated.rs" || "$f" == *"/generated/"* ]] && continue
  lines=$(wc -l < "$f")
  if (( lines > MAX_FILE_LOC )); then
    # Allow small surgical edits in pre-existing oversized legacy files (specs/v2/09 §1).
    if git cat-file -e "${BASE_REF}:${f}" 2>/dev/null; then
      base_lines=$(git show "${BASE_REF}:${f}" | wc -l)
      if (( base_lines > MAX_FILE_LOC )); then
        delta=$(( lines - base_lines ))
        if (( delta > 80 )); then
          echo "FAIL: legacy oversized file $f grew by +$delta lines ($base_lines -> $lines; max +80)" >&2
          exit 1
        fi
        continue
      fi
    fi
    echo "FAIL: $f has $lines lines (limit: $MAX_FILE_LOC)" >&2
    exit 1
  fi
done <<< "$ALL_RS"

TRACKED_ADDED=$(git diff --numstat "$BASE_REF" -- '*.rs' 2>/dev/null | awk '$1 ~ /^[0-9]+$/ {s+=$1} END {print s+0}')
UNTRACKED_ADDED=0
while IFS= read -r f; do
  [[ -z "$f" || ! -f "$f" ]] && continue
  [[ "$f" == *"frb_generated.rs" || "$f" == *"/generated/"* ]] && continue
  UNTRACKED_ADDED=$(( UNTRACKED_ADDED + $(wc -l < "$f") ))
done <<< "$UNTRACKED_RS"
TOTAL_ADDED=$(( TRACKED_ADDED + UNTRACKED_ADDED ))
if (( TOTAL_ADDED > MAX_ADDED_LOC )); then
  echo "FAIL: Added Rust LOC = $TOTAL_ADDED exceeds budget ($MAX_ADDED_LOC). Reuse workspace primitives or split card." >&2
  exit 1
fi
echo "  OK: added Rust LOC = $TOTAL_ADDED / $MAX_ADDED_LOC"

echo "[2/6] Optional clone & unused-dependency checks..."
if command -v jscpd >/dev/null 2>&1; then
  jscpd --changed --fail-on-new-clones 0 -r ai .
else
  echo "  SKIP: jscpd not installed"
fi
if command -v cargo-dupes >/dev/null 2>&1; then
  cargo dupes check --manifest-path "$MANIFEST" --min-nodes 25 --max-exact-percent 3.0
else
  echo "  SKIP: cargo-dupes not installed"
fi
if command -v cargo-shear >/dev/null 2>&1; then
  cargo shear --manifest-path "$MANIFEST" --deny-warnings
else
  echo "  SKIP: cargo-shear not installed"
fi

echo "[3/6] Rust formatting check..."
cargo fmt --manifest-path "$MANIFEST" --all -- --check

echo "[4/6] Scoped Clippy (-D warnings)..."
cargo clippy --manifest-path "$MANIFEST" "${PKGS[@]}" --all-targets -- -D warnings

echo "[5/6] Diff-scoped aifina-ci lint (if prebuilt binary available)..."
CI_BIN="${CARGO_TARGET_DIR:-$REPO_DIR/crates/aifina-rs/target}/debug/aifina-ci"
if [[ -x "$CI_BIN" && -n "$ALL_RS" ]]; then
  while IFS= read -r f; do
    [[ -z "$f" || ! -f "$f" ]] && continue
    "$CI_BIN" lint --path "$REPO_DIR/$f"
  done <<< "$ALL_RS"
else
  echo "  SKIP: prebuilt aifina-ci not found or no changed .rs files"
fi

if (( SKIP_TESTS == 0 )); then
  echo "[6/6] Scoped tests..."
  if command -v cargo-nextest >/dev/null 2>&1; then
    cargo nextest run --manifest-path "$MANIFEST" "${PKGS[@]}"
  else
    cargo test --manifest-path "$MANIFEST" "${PKGS[@]}"
  fi
else
  echo "[6/6] Scoped tests skipped (--skip-tests)"
fi

echo "CARD GATE PASSED (${PKGS[*]})"

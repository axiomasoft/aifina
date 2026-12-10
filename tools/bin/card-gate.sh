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
"$SCRIPT_DIR/check-clean-core.sh"

MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"
PKGS=()
BASE_REF="HEAD"
MAX_ADDED_LOC=1800
MAX_FILE_LOC=480
SKIP_TESTS=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    -p|--base|--max-added-loc|--max-file-loc)
      if [[ $# -lt 2 ]]; then
        echo "Missing value for $1" >&2
        exit 2
      fi
      ;;&
    -p) PKGS+=("-p" "$2"); shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    --max-added-loc) MAX_ADDED_LOC="$2"; shift 2 ;;
    --max-file-loc) MAX_FILE_LOC="$2"; shift 2 ;;
    --skip-tests) SKIP_TESTS=1; shift ;;
    -h|--help)
      sed -n '2,8p' "$SCRIPT_DIR/card-gate.sh"
      exit 0
      ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ ${#PKGS[@]} -eq 0 ]]; then
  echo "At least one -p <crate> is required (scoped card gate never runs --workspace)." >&2
  exit 2
fi

source "$SCRIPT_DIR/../build-cache-lock.sh"

echo "[1/6] File & diff Rust LOC budget check (file<=${MAX_FILE_LOC}, added<=${MAX_ADDED_LOC}, base=${BASE_REF})..."
CHANGED_RS=$(git -c core.quotepath=false diff --name-only --diff-filter=AMR "$BASE_REF" -- '*.rs' 2>/dev/null || true)
UNTRACKED_RS=$(git -c core.quotepath=false ls-files --others --exclude-standard -- '*.rs' 2>/dev/null || true)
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

# Generated bindings are exempt here exactly as they are for untracked files below.
TRACKED_ADDED=$(git diff --numstat "$BASE_REF" -- '*.rs' ':(exclude)*frb_generated.rs' ':(exclude)*/generated/*' 2>/dev/null | awk '$1 ~ /^[0-9]+$/ {s+=$1} END {print s+0}')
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
CHANGED_ALL=$(git -c core.quotepath=false diff --name-only --diff-filter=AMR "$BASE_REF" 2>/dev/null || true)
UNTRACKED_ALL=$(git -c core.quotepath=false ls-files --others --exclude-standard 2>/dev/null || true)
ALL_CHANGED=$(printf '%s\n%s\n' "$CHANGED_ALL" "$UNTRACKED_ALL" | awk 'NF && !seen[$0]++')
if [[ -x "$CI_BIN" && -n "$ALL_CHANGED" ]]; then
  BASE_SHA=$(git rev-parse --verify "${BASE_REF}^{commit}" 2>/dev/null || printf '%s' "$BASE_REF")
  LINT_TMP="$(mktemp -d)"
  trap 'rm -rf "${LINT_TMP:-}"' EXIT
  CUR_JSON="$LINT_TMP/cur.json"
  CUR_ERR="$LINT_TMP/cur.err"
  cur_rc=0
  "$CI_BIN" lint --path "$REPO_DIR" --json >"$CUR_JSON" 2>"$CUR_ERR" || cur_rc=$?
  if (( cur_rc != 0 )) && [[ ! -s "$CUR_JSON" ]]; then
    cat "$CUR_ERR" >&2
    exit "$cur_rc"
  fi
  if (( cur_rc == 0 )); then
    echo "  OK: 0 lint violations"
  else
    RENAMES_FILE="$LINT_TMP/renames.tsv"
    git -c core.quotepath=false diff --name-status --diff-filter=R "$BASE_REF" >"$RENAMES_FILE" 2>/dev/null || true
    CHANGED_FILE="$LINT_TMP/changed.txt"
    printf '%s\n' "$ALL_CHANGED" >"$CHANGED_FILE"
    BASE_TREE="$LINT_TMP/base_tree"
    mkdir -p "$BASE_TREE"
    python3 - "$REPO_DIR" "$BASE_SHA" "$CI_BIN" "$CUR_JSON" "$CHANGED_FILE" "$RENAMES_FILE" "$BASE_TREE" <<'PY'
import collections
import json
import os
import subprocess
import sys

repo_dir, base_sha, ci_bin, cur_json_path, changed_path, renames_path, base_tree = sys.argv[1:8]

with open(cur_json_path, "r", encoding="utf-8") as fh:
    cur_hits = json.load(fh)

with open(changed_path, "r", encoding="utf-8") as fh:
    changed_files = {line.strip() for line in fh if line.strip()}

rename_src = {}
with open(renames_path, "r", encoding="utf-8") as fh:
    for raw in fh:
        parts = raw.rstrip("\r\n").split("\t")
        if len(parts) >= 3 and parts[0].startswith("R"):
            rename_src[parts[2]] = parts[1]

scoped_cur = [h for h in cur_hits if h.get("relative_file") in changed_files]
if not scoped_cur:
    print(f"  OK: 0 lint violations in changed/renamed files (vs {base_sha[:12]})")
    sys.exit(0)

hit_files = sorted({h["relative_file"] for h in scoped_cur})
has_base_files = False
for dest_rel in hit_files:
    src_rel = rename_src.get(dest_rel, dest_rel)
    show = subprocess.run(
        ["git", "-C", repo_dir, "show", f"{base_sha}:{src_rel}"],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    if show.returncode == 0:
        out_path = os.path.join(base_tree, src_rel)
        os.makedirs(os.path.dirname(out_path), exist_ok=True)
        with open(out_path, "wb") as out_fh:
            out_fh.write(show.stdout)
        has_base_files = True

base_hits = []
if has_base_files:
    proc = subprocess.run(
        [ci_bin, "lint", "--path", base_tree, "--json"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0 and not proc.stdout.strip():
        sys.stderr.write(proc.stderr)
        sys.exit(proc.returncode)
    if proc.stdout.strip():
        base_hits = json.loads(proc.stdout)

base_counts_by_src = collections.defaultdict(collections.Counter)
for h in base_hits:
    key = (h.get("rule_code", ""), h.get("message", ""))
    base_counts_by_src[h.get("relative_file", "")][key] += 1

new_hits = []
cur_by_file = collections.defaultdict(list)
for h in scoped_cur:
    cur_by_file[h["relative_file"]].append(h)

for dest_rel in sorted(cur_by_file):
    src_rel = rename_src.get(dest_rel, dest_rel)
    remaining_base = collections.Counter(base_counts_by_src.get(src_rel, ()))
    for h in cur_by_file[dest_rel]:
        key = (h.get("rule_code", ""), h.get("message", ""))
        if remaining_base[key] > 0:
            remaining_base[key] -= 1
        else:
            new_hits.append(h)

if new_hits:
    for h in new_hits:
        sys.stderr.write(
            f"[{h.get('rule_code', '?')}] {h.get('relative_file', '?')}:{h.get('line', 0)} — {h.get('message', '')}\n"
        )
    sys.stderr.write(f"FAIL: {len(new_hits)} new aifina-ci lint violation(s) vs {base_sha[:12]}\n")
    sys.exit(1)

print(f"  OK: 0 new lint violations in changed/renamed files (vs {base_sha[:12]})")
PY
  fi
  rm -rf "$LINT_TMP"
  trap - EXIT
else
  echo "  SKIP: prebuilt aifina-ci not found or no changed files"
fi

if (( SKIP_TESTS == 0 )); then
  echo "[6/6] Scoped tests..."
  cargo test --manifest-path "$MANIFEST" "${PKGS[@]}"
else
  echo "[6/6] Scoped tests skipped (--skip-tests)"
fi

echo "CARD GATE PASSED (${PKGS[*]})"

#!/usr/bin/env bash
# AiFina Standardized Stage 0 Context Scout (`run-scout.sh`)
# Runs strictly read-only `agy/gemini-4-hydrogen-low` to verify live HEAD paths,
# Reuse Manifest symbols, and gate commands before Stage 1 (<= 1,500 tokens brief).
#
# Usage:
#   run-scout.sh --slice W1-M1a-aifina --spec plan/product-launch/wave1/W1-M1.md \
#     [--slice-label "Slice a"] [--repo /home/vostrikov/projects/aifina] \
#     [--stack rust|php|vue|flutter|polyglot|infra] [--mode wave1|pass2] \
#     [--render-only] [--dry-run]
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}"
AIFINA_MAIN_DIR="${AIFINA_REPO_DIR:-$PROJECTS_ROOT/aifina}"
FLEX_DIR="${AIFINA_FLEXCRM_DIR:-$PROJECTS_ROOT/flexcrm}"
REPO_DIR="$AIFINA_MAIN_DIR"
SPEC_ROOT="${AIFINA_SPEC_ROOT:-$AIFINA_MAIN_DIR}"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"

SLICE=""
SPEC=""
SLICE_LABEL=""
STACK="rust"
MODE="wave1"
RENDER_ONLY=0
DRY_RUN=0

usage() {
  sed -n '2,10p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --slice-label) SLICE_LABEL="$2"; shift 2 ;;
    --repo) REPO_DIR="$2"; shift 2 ;;
    --stack) STACK="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --render-only) RENDER_ONLY=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage ;;
    *) echo "Unknown arg: $1" >&2; usage ;;
  esac
done

[[ -n "$SLICE" && -n "$SPEC" ]] || usage
case "$STACK" in
  rust|php|vue|flutter|polyglot|infra) ;;
  *) echo "Invalid --stack '$STACK'" >&2; exit 2 ;;
esac
case "$MODE" in
  wave1|pass2) ;;
  *) echo "Invalid --mode '$MODE'" >&2; exit 2 ;;
esac

if [[ "$SPEC" != /* ]]; then
  if [[ -r "$REPO_DIR/$SPEC" ]]; then
    SPEC="$REPO_DIR/$SPEC"
  elif [[ -r "$SPEC_ROOT/$SPEC" ]]; then
    SPEC="$SPEC_ROOT/$SPEC"
  else
    SPEC="$STATE_DIR/$SPEC"
  fi
fi
[[ -r "$SPEC" ]] || { echo "Spec file not readable: $SPEC" >&2; exit 1; }

REPO_REAL=$(realpath -m "$REPO_DIR")
FLEX_REAL=$(realpath -m "$FLEX_DIR")
if [[ "$REPO_REAL" == "$FLEX_REAL"* || "$(basename -- "$REPO_REAL")" == "flexcrm" ]]; then
  echo "HARD_STOP_D6_2: $REPO_REAL (flexcrm) is strictly READ-ONLY during Wave 1" >&2
  exit 4
fi

BASE_SHA="NO_GIT"
if [[ -e "$REPO_REAL/.git" ]]; then
  BASE_SHA=$(git -C "$REPO_REAL" rev-parse HEAD 2>/dev/null || echo "EMPTY_REPO")
fi
SCOUT_FILE="$STATE_DIR/logs/${SLICE}-scout.md"
STDOUT_FILE="$STATE_DIR/logs/${SLICE}-scout-stdout.txt"
PROMPT_FILE="$STATE_DIR/logs/${SLICE}-scout-prompt.txt"

if (( DRY_RUN == 1 )); then
  cat <<SUMMARY
[DRY-RUN] run-scout.sh
  SLICE   : $SLICE (${SLICE_LABEL:-$SLICE}) · MODE=$MODE · STACK=$STACK
  REPO    : $REPO_REAL (base=${BASE_SHA:0:12})
  SPEC    : $SPEC
  MODEL   : gemini-4-hydrogen-low (:ro, timeout=480s)
  OUTPUT  : $SCOUT_FILE
SUMMARY
  exit 0
fi

PROMPT_TMP=$(mktemp)
trap 'rm -f "$PROMPT_TMP"' EXIT

python3 - "$PROMPT_TMP" "$SLICE" "${SLICE_LABEL:-$SLICE}" "$MODE" "$STACK" "$REPO_REAL" "$BASE_SHA" "$SPEC" "$SCOUT_FILE" <<'PY'
import sys
args = sys.argv[1:]
assert len(args) == 9, f"expected 9 args, got {len(args)}"
prompt_file, slice_id, slice_label, mode, stack, repo, base_sha, spec, out_file = args
prompt = f"""You are the Stage 0 Read-Only Context Scout (gemini-4-hydrogen-low) for {slice_id} ({slice_label}; mode={mode}; stack={stack}).
STRICT READ-ONLY: NEVER modify any file in `{repo}` or any other repository. NEVER touch `flexcrm`.

Target repository: `{repo}` (HEAD: `{base_sha}`)
Spec card: `{spec}`

TASK (BUDGET <= 1,500 output tokens, timeout 480s):
1. Read ONLY the `{slice_label}` sections (`Slice Manifest`, `Reuse Manifest`, `§1`, `§2<x>`, `§5<x>`, `§6<x>`) in `{spec}`.
2. Verify against live `{repo}` (and `architecture/generated/ast-facts.json` if present) that:
   - every file path in `§2<x>` for this repo exists (Modify) or has the right parent path (Create),
   - every symbol in `Reuse Manifest` matches live signatures (`path:line`),
   - the exact `§5<x>` gate command is valid for `{stack}` inside `{repo}`.
3. Strip all deferred items (`DEFERRED_TO_SLICE(...)`, `OUT_OF_SCOPE_W2`, `§6-PASS2`).
4. Write a concise actionable delta brief (<= 1,500 tokens) to `{out_file}` containing:
   - `BASE_SHA` & repo path
   - Verified Modify/Create file list (noting any live path deltas vs spec)
   - Verified Reuse symbols (`path:line`)
   - Exact `§5<x>` gate command for this job
   - Blockers / Unknowns (mark `NONE` if clear).
5. Return ONLY <= 6 lines to stdout: `STATUS`, `BASE_SHA`, `DRIFT_COUNT`, `BLOCKER`, `SCOUT_PATH`, `NEXT`.
"""
with open(prompt_file, "w", encoding="utf-8") as fh:
    fh.write(prompt)
PY

if (( RENDER_ONLY == 1 )); then
  cat "$PROMPT_TMP"
  exit 0
fi

# Verify FlexCRM baseline BEFORE execution in wave1 mode
FLEX_TOOL="${STATE_DIR}/flexcrm-fingerprint.sh"
[[ -x "$FLEX_TOOL" ]] || FLEX_TOOL="$SCRIPT_DIR/flexcrm-fingerprint.sh"
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

mkdir -p "$STATE_DIR/logs"
cp -f "$PROMPT_TMP" "$PROMPT_FILE"

echo "▶ [$SLICE] SCOUT · model=hydrogen-low · repo=$(basename "$REPO_REAL") · base=${BASE_SHA:0:12}"
PROMPT_TEXT=$(cat "$PROMPT_FILE")
set +e
(
  cd -- "$REPO_REAL"
  nice -n 10 agy --model gemini-4-hydrogen-low --mode plan --print-timeout 480s \
    --dangerously-skip-permissions -p "$PROMPT_TEXT" > "$STDOUT_FILE" 2>&1
)
RC=$?
set -e
if [[ ! -s "$SCOUT_FILE" && -s "$STDOUT_FILE" ]]; then
  cp "$STDOUT_FILE" "$SCOUT_FILE"
fi

# Verify FlexCRM baseline AFTER execution in wave1 mode
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

echo "■ [$SLICE] SCOUT_EXIT=$RC · brief=$SCOUT_FILE"
exit "$RC"

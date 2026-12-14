#!/usr/bin/env bash
# AiFina Standardized Stage 3 Merge, Receipt Verification, Hygiene & FlexCRM Guard (`merge-slice.sh`)
# Hardened against A08 (FlexCRM content-hash), A10 (strict review-receipt.json binding to
# candidate_sha + spec_sha256 + cross-family + atomic multi-commit rollback + per-repo lock +
# shared-bins under slot lock + ban --allow-dev-hardened in wave1).
#
# Usage:
#   merge-slice.sh --slice W1-M1a-aifina --slot c [--repo /home/vostrikov/projects/aifina] \
#     [--mode wave1|pass2] [--stack rust|php|vue|flutter|polyglot|infra] \
#     [--lines "L263,L264"] [--dev-lines "L270"] \
#     --exec "astra-high" --rev "neon-medium" \
#     [--notes "0B/0M/2N"] [--duration "18m"] [--desc "Wave-0 Hygiene"] \
#     [--status HARDENED|DEV-HARDENED|DONE] [--verification-only] \
#     [--allow-dev-hardened] [--commit-debt] [--dry-run]
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}"
AIFINA_MAIN_DIR="${AIFINA_REPO_DIR:-$PROJECTS_ROOT/aifina}"
FLEX_DIR="${AIFINA_FLEXCRM_DIR:-$PROJECTS_ROOT/flexcrm}"
REPO_DIR="$AIFINA_MAIN_DIR"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"

SLICE=""
SLOT=""
MODE="pass2"
STACK="rust"
DEBT_LINES=""
DEV_LINES=""
EXEC_MODEL="astra-high"
REV_MODEL="neon-medium"
NOTES="0B/0M/0N"
DURATION=""
DESC=""
STATUS=""
STATUS_EXPLICIT=0
VERIFICATION_ONLY=0
ALLOW_DEV_HARDENED=0
COMMIT_DEBT=0
DRY_RUN=0

usage() {
  sed -n '2,15p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --slot) SLOT="$2"; shift 2 ;;
    --repo) REPO_DIR="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --stack) STACK="$2"; shift 2 ;;
    --lines) DEBT_LINES="$2"; shift 2 ;;
    --dev-lines) DEV_LINES="$2"; shift 2 ;;
    --exec) EXEC_MODEL="$2"; shift 2 ;;
    --rev) REV_MODEL="$2"; shift 2 ;;
    --notes) NOTES="$2"; shift 2 ;;
    --duration) DURATION="$2"; shift 2 ;;
    --desc) DESC="$2"; shift 2 ;;
    --status) STATUS="$2"; STATUS_EXPLICIT=1; shift 2 ;;
    --verification-only) VERIFICATION_ONLY=1; shift ;;
    --allow-dev-hardened) ALLOW_DEV_HARDENED=1; shift ;;
    --commit-debt) COMMIT_DEBT=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage ;;
    *) echo "Unknown arg: $1" >&2; usage ;;
  esac
done

[[ -n "$SLICE" && -n "$SLOT" ]] || usage
case "$SLOT" in
  a|b|c) ;;
  *) echo "Invalid --slot '$SLOT' (expected a|b|c)" >&2; exit 2 ;;
esac
case "$MODE" in
  pass2|wave1) ;;
  *) echo "Invalid --mode '$MODE' (expected pass2|wave1)" >&2; exit 2 ;;
esac
case "$STACK" in
  rust|php|vue|flutter|polyglot|infra) ;;
  *) echo "Invalid --stack '$STACK'" >&2; exit 2 ;;
esac

if [[ "$MODE" == "wave1" && "$ALLOW_DEV_HARDENED" == "1" ]]; then
  echo "MERGE_POLICY_FORBIDDEN: --allow-dev-hardened is forbidden in --mode wave1 (every Wave 1 job requires strict APPROVED receipt)" >&2
  exit 2
fi

if [[ -z "$STATUS" ]]; then
  [[ "$MODE" == "wave1" ]] && STATUS="DONE" || STATUS="HARDENED"
fi
case "$STATUS" in
  HARDENED|DEV-HARDENED|DONE) ;;
  *) echo "Invalid --status '$STATUS'" >&2; exit 2 ;;
esac

REPO_REAL=$(realpath -m "$REPO_DIR")
FLEX_REAL=$(realpath -m "$FLEX_DIR")
AIFINA_MAIN_REAL=$(realpath -m "$AIFINA_MAIN_DIR")
if [[ "$REPO_REAL" == "$FLEX_REAL"* || "$(basename -- "$REPO_REAL")" == "flexcrm" ]]; then
  echo "HARD_STOP_D6_2: Refusing to merge into $REPO_REAL (flexcrm is strictly READ-ONLY during Wave 1)!" >&2
  exit 4
fi

BRANCH="${MODE}/${SLICE}"
WT="$STATE_DIR/worktrees/$SLICE"
RECEIPT_FILE="$STATE_DIR/logs/${SLICE}-review-receipt.json"
USES_RUST=0
[[ "$STACK" == "rust" || "$STACK" == "polyglot" ]] && USES_RUST=1
IS_AIFINA_REPO=0
if [[ "$REPO_REAL" == "$AIFINA_MAIN_REAL" || "$(basename -- "$REPO_REAL")" == "aifina" ]]; then
  IS_AIFINA_REPO=1
fi

if (( DRY_RUN == 1 )); then
  CAND="verification-only"
  if (( VERIFICATION_ONLY == 0 )); then
    CAND=$(git -C "$REPO_REAL" rev-parse --short "$BRANCH" 2>/dev/null || echo "MISSING_BRANCH")
  fi
  cat <<SUMMARY
[DRY-RUN] merge-slice.sh
  JOB/SLICE : $SLICE (mode=$MODE, stack=$STACK, status=$STATUS)
  REPO      : $REPO_REAL
  CANDIDATE : $BRANCH -> $CAND
  RECEIPT   : $RECEIPT_FILE (exists=$( [[ -r "$RECEIPT_FILE" ]] && echo yes || echo no ))
  SLOT      : $SLOT (uses_rust=$USES_RUST, is_aifina=$IS_AIFINA_REPO)
  EXEC/REV  : $EXEC_MODEL / $REV_MODEL ($NOTES)
  CLEANUP   : $WT, $BRANCH, $STATE_DIR/review-inputs/${SLICE}*
SUMMARY
  exit 0
fi

# FlexCRM untouched content-hash check (A08 — mandatory in wave1!)
FLEX_TOOL="${STATE_DIR}/flexcrm-fingerprint.sh"
[[ -x "$FLEX_TOOL" ]] || FLEX_TOOL="$SCRIPT_DIR/flexcrm-fingerprint.sh"
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

# 1. Strict Stage 2 approval verification
ROUND_TAG="R1"
S2_APPROVED=0
if [[ "$MODE" == "wave1" ]]; then
  # Strict machine-readable review-receipt.json bound to exact branch HEAD, repo, spec & cross-family (A10!)
  [[ -r "$RECEIPT_FILE" ]] || { echo "MERGE_ABORT: missing strict receipt $RECEIPT_FILE" >&2; exit 1; }
  BRANCH_HEAD="verification-only"
  if (( VERIFICATION_ONLY == 0 )); then
    BRANCH_HEAD=$(git -C "$REPO_REAL" rev-parse "$BRANCH" 2>/dev/null || true)
    [[ -n "$BRANCH_HEAD" ]] || { echo "MERGE_ABORT: branch $BRANCH missing in $REPO_REAL" >&2; exit 1; }
    if [[ -d "$WT" ]]; then
      WT_DIRTY=$(git -C "$WT" status --porcelain | wc -l | tr -d ' ')
      (( WT_DIRTY == 0 )) || { echo "MERGE_ABORT: worktree $WT has $WT_DIRTY uncommitted files" >&2; exit 1; }
    fi
  fi
  ROUND_TAG=$(python3 - "$RECEIPT_FILE" "$SLICE" "$REPO_REAL" "$BRANCH_HEAD" "$VERIFICATION_ONLY" <<'PYV'
import json, sys
receipt_p, sl, repo, branch_head, vo = sys.argv[1:6]
r = json.load(open(receipt_p, encoding="utf-8"))
errors = []
if r.get("job_id") != sl:
    errors.append(f"job_id mismatch ({r.get('job_id')} != {sl})")
if r.get("repo") != repo:
    errors.append(f"repo mismatch ({r.get('repo')} != {repo})")
if vo == "0" and r.get("candidate_sha") != branch_head:
    errors.append(f"candidate_sha mismatch ({r.get('candidate_sha')} != {branch_head})")
if r.get("verdict") != "APPROVED":
    errors.append(f"verdict is {r.get('verdict')!r}, expected 'APPROVED'")
if r.get("blockers") != 0 or r.get("majors") != 0:
    errors.append(f"non-zero defects: {r.get('blockers')}B / {r.get('majors')}M")
if r.get("executor_family") and r.get("reviewer_family") and r["executor_family"] == r["reviewer_family"]:
    errors.append(f"cross-family violation: {r['executor_family']} == {r['reviewer_family']}")
if errors:
    print("MERGE_ABORT_RECEIPT: " + "; ".join(errors), file=sys.stderr)
    sys.exit(1)
print(f"R{r.get('round', 1)}")
PYV
)
  S2_APPROVED=1
else
  # Backward-compatible PASS-2 markdown report verification
  LATEST_S2=$(ls -1t "$STATE_DIR/logs/${SLICE}-stage2-r"*.md 2>/dev/null | head -n 1 || true)
  [[ -n "$LATEST_S2" ]] || { echo "MERGE_ABORT: no Stage 2 report found for $SLICE" >&2; exit 1; }
  [[ "$LATEST_S2" =~ -r([0-9]+)\.md$ ]] && ROUND_TAG="R${BASH_REMATCH[1]}"
  if grep -Eq '^(\*\*)?(VERDICT|STATUS)(\*\*)?:[[:space:]]*\*?\*?APPROVED' "$LATEST_S2"; then
    S2_APPROVED=1
  fi
  if (( S2_APPROVED == 0 )); then
    (( ALLOW_DEV_HARDENED == 1 )) || { echo "MERGE_ABORT: $LATEST_S2 not APPROVED" >&2; exit 1; }
    STATUS="DEV-HARDENED"
  elif (( ALLOW_DEV_HARDENED == 1 && STATUS_EXPLICIT == 0 )); then
    STATUS="DEV-HARDENED"
  fi
fi

DEBT_STATUS="CLOSED"
[[ "$STATUS" == "DEV-HARDENED" ]] && DEBT_STATUS="DEV-HARDENED"

# 2. Per-repo serialized atomic integration onto main/master (A10!)
REPO_HASH=$(printf '%s' "$REPO_REAL" | sha256sum | cut -c1-12)
REPO_LOCK="$STATE_DIR/.repo-merge-${REPO_HASH}.lock"
MERGED_SHA="HEAD"

(
  exec 6>"$REPO_LOCK"
  flock -x 6

  if (( VERIFICATION_ONLY == 0 )); then
    CURRENT_BRANCH=$(git -C "$REPO_REAL" rev-parse --abbrev-ref HEAD)
    case "$CURRENT_BRANCH" in
      main|master) ;;
      *) echo "MERGE_ABORT: repo $REPO_REAL is on '$CURRENT_BRANCH', expected 'main' or 'master'" >&2; exit 1 ;;
    esac
    if ! git -C "$REPO_REAL" diff --quiet || ! git -C "$REPO_REAL" diff --cached --quiet; then
      echo "MERGE_ABORT: tracked uncommitted changes in $REPO_REAL; commit cleanly before merge-slice.sh" >&2
      exit 1
    fi
    PRE_MERGE_HEAD=$(git -C "$REPO_REAL" rev-parse HEAD)
    if [[ "$MODE" == "wave1" ]]; then
      # In Wave 1, require fast-forward onto the exact reviewed base (no unreviewed post-review conflict rewrites!)
      REVIEWED_BASE=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["base_sha"])' "$RECEIPT_FILE")
      if [[ "$PRE_MERGE_HEAD" != "$REVIEWED_BASE" ]]; then
        echo "MERGE_ABORT_STALE_BASE: $REPO_REAL moved from reviewed base ${REVIEWED_BASE:0:12} to ${PRE_MERGE_HEAD:0:12}; rebase & re-verify candidate before merge" >&2
        exit 1
      fi
      git -C "$REPO_REAL" merge --ff-only "$BRANCH"
    else
      COMMITS=$(git -C "$REPO_REAL" rev-list --reverse "${CURRENT_BRANCH}..${BRANCH}")
      [[ -n "$COMMITS" ]] || { echo "MERGE_ABORT: no commits on $BRANCH ahead of $CURRENT_BRANCH" >&2; exit 1; }
      for c in $COMMITS; do
        if ! git -C "$REPO_REAL" cherry-pick "$c"; then
          git -C "$REPO_REAL" cherry-pick --abort 2>/dev/null || true
          git -C "$REPO_REAL" reset --hard "$PRE_MERGE_HEAD"
          echo "MERGE_ABORT: cherry-pick conflict on $c; atomically rolled back to ${PRE_MERGE_HEAD:0:12}" >&2
          exit 1
        fi
      done
    fi
  fi
)

MERGED_SHA=$(git -C "$REPO_REAL" rev-parse --short HEAD)

# 3. Optional TECH_DEBT closure (PASS-2 only when --lines given)
DEBT_CLOSED=0
if [[ -n "$DEBT_LINES" ]]; then
  SYNC_OUT=$(python3 "$STATE_DIR/sync-tech-debt.py" --slice "$SLICE" --sha "$MERGED_SHA" --lines "$DEBT_LINES" --status "$DEBT_STATUS" --apply)
  echo "$SYNC_OUT"
  DEBT_CLOSED=$((DEBT_CLOSED + $(printf '%s\n' "$SYNC_OUT" | grep -c '^  TECH_DEBT.md:' || true)))
fi
if [[ -n "$DEV_LINES" ]]; then
  SYNC_DEV=$(python3 "$STATE_DIR/sync-tech-debt.py" --slice "$SLICE" --sha "$MERGED_SHA" --lines "$DEV_LINES" --status DEV-HARDENED --apply)
  echo "$SYNC_DEV"
  DEBT_CLOSED=$((DEBT_CLOSED + $(printf '%s\n' "$SYNC_DEV" | grep -c '^  TECH_DEBT.md:' || true)))
fi
if (( COMMIT_DEBT == 1 && DEBT_CLOSED > 0 && IS_AIFINA_REPO == 1 )); then
  git -C "$REPO_REAL" add TECH_DEBT.md plan/PASS2-EXECUTION-QUEUE.md
  git -C "$REPO_REAL" commit -m "chore(debt): ${SLICE} in TECH_DEBT and PASS2 queue"
fi

# 4. Append deduplicated entry to PROGRESS.md
mkdir -p "$STATE_DIR"
touch "$STATE_DIR/PROGRESS.md"
BADGE_PREFIX="PASS-2"
[[ "$MODE" == "wave1" ]] && BADGE_PREFIX="WAVE-1"
REPO_TAG=$(basename "$REPO_REAL")
LABEL_DETAIL=""
[[ -n "$DESC" ]] && LABEL_DETAIL=" (${DESC})"
DUR_SUFFIX=""
[[ -n "$DURATION" ]] && DUR_SUFFIX=" · ${DURATION}"
PROG_LINE="- [${BADGE_PREFIX}: ${STATUS}] ${SLICE}${LABEL_DETAIL} · repo=${REPO_TAG} · sha=${MERGED_SHA} · ${ROUND_TAG} APPROVED (${REV_MODEL}, ${NOTES}) · exec=${EXEC_MODEL}${DUR_SUFFIX}"
if ! grep -Fq " ${SLICE} " "$STATE_DIR/PROGRESS.md" && ! grep -Fq " ${SLICE}(" "$STATE_DIR/PROGRESS.md"; then
  printf '%s\n' "$PROG_LINE" >> "$STATE_DIR/PROGRESS.md"
elif ! grep -Fq "sha=${MERGED_SHA}" "$STATE_DIR/PROGRESS.md"; then
  printf '%s\n' "$PROG_LINE" >> "$STATE_DIR/PROGRESS.md"
fi

# 5. Cache shared WASM/parser-worker binaries strictly UNDER slot lock (fixes A10 race!)
if (( USES_RUST == 1 && IS_AIFINA_REPO == 1 )); then
  SLOT_LOCK="$STATE_DIR/.slot-${SLOT}.lock"
  (
    exec 8>"$SLOT_LOCK"
    if flock -n 8; then
      SHARED_BINS="$STATE_DIR/shared-bins"
      SLOT_DIR="$STATE_DIR/cargo-target-$SLOT"
      mkdir -p "$SHARED_BINS"
      WASM_KEY=$(git -C "$REPO_REAL" rev-parse HEAD:packs/ru/wasm HEAD:Cargo.lock 2>/dev/null | sha256sum | cut -c1-12 || echo "")
      PW_KEY=$(git -C "$REPO_REAL" rev-parse HEAD:crates/aifina-parser-worker HEAD:crates/aifina-xml-xsd HEAD:Cargo.lock 2>/dev/null | sha256sum | cut -c1-12 || echo "")
      if [[ -n "$WASM_KEY" && -s "$SLOT_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm" && ! -f "$SHARED_BINS/wasm-${WASM_KEY}.wasm" ]]; then
        cp -f "$SLOT_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm" "$SHARED_BINS/wasm-${WASM_KEY}.wasm.tmp" \
          && mv -f "$SHARED_BINS/wasm-${WASM_KEY}.wasm.tmp" "$SHARED_BINS/wasm-${WASM_KEY}.wasm" || true
        ls -1t "$SHARED_BINS"/wasm-*.wasm 2>/dev/null | tail -n +3 | xargs -r rm -f || true
      fi
      if [[ -n "$PW_KEY" && -x "$SLOT_DIR/debug/aifina-parser-worker" && ! -f "$SHARED_BINS/parser-${PW_KEY}" ]]; then
        cp -f "$SLOT_DIR/debug/aifina-parser-worker" "$SHARED_BINS/parser-${PW_KEY}.tmp" \
          && mv -f "$SHARED_BINS/parser-${PW_KEY}.tmp" "$SHARED_BINS/parser-${PW_KEY}" || true
        ls -1t "$SHARED_BINS"/parser-* 2>/dev/null | tail -n +3 | xargs -r rm -f || true
      fi
    fi
  )
fi

# 6. Cleanup worktree, branch, and review-inputs (only AFTER confirmed merge!)
git -C "$REPO_REAL" worktree remove --force "$WT" 2>/dev/null || rm -rf "$WT" 2>/dev/null || true
git -C "$REPO_REAL" branch -D "$BRANCH" 2>/dev/null || true
rm -rf "$STATE_DIR/review-inputs/${SLICE}" "$STATE_DIR/review-inputs/${SLICE}-r"* 2>/dev/null || true

# 7. Prune the now-idle slot safely & reap dead PG19 containers
if (( USES_RUST == 1 )); then
  "$STATE_DIR/disk-guard.sh" --prune-slot "$SLOT"
else
  "$STATE_DIR/disk-guard.sh" --reap-only
fi

echo "✓ [${SLICE}] DONE · ${ROUND_TAG} ${STATUS} · repo=${REPO_TAG} · sha=${MERGED_SHA} · debt_closed=${DEBT_CLOSED} · slot=${SLOT}_clean"

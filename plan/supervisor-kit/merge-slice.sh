#!/usr/bin/env bash
# AiFina 2.0 PASS-2 Standardized Stage 3 Merge, TECH_DEBT Closure & Hygiene (`merge-slice.sh`)
# Atomically verifies Stage 2 approval, cherry-picks candidate onto main, closes TECH_DEBT.md
# & PASS2-EXECUTION-QUEUE.md via sync-tech-debt.py (supporting --lines for CLOSED and
# --dev-lines / --allow-dev-hardened for DEV-HARDENED), appends deduplicated PROGRESS.md entry,
# caches freshly built WASM/parser-worker binaries into shared-bins/, removes worktree/branch/
# review-inputs, and prunes the freed cargo-target slot.
#
# Usage:
#   merge-slice.sh --slice W6.7a --slot a --lines "L263,L264" \
#     [--dev-lines "L270"] --exec "gpt-6.3-astra high" --rev "neon-high" \
#     [--notes "0B/0M/3N"] [--duration "25m"] [--desc "PG19"] \
#     [--status HARDENED|DEV-HARDENED] [--verification-only] \
#     [--allow-dev-hardened] [--commit-debt] [--dry-run]
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:-/home/vostrikov/projects/aifina}"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/home/vostrikov/.local/state/aifina-supervisor}"

SLICE=""
SLOT=""
DEBT_LINES=""
DEV_LINES=""
EXEC_MODEL="gpt-6.3-astra high"
REV_MODEL="neon-high"
NOTES="0B/0M/0N"
DURATION=""
DESC=""
STATUS="HARDENED"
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
case "$STATUS" in
  HARDENED|DEV-HARDENED) ;;
  *) echo "Invalid --status '$STATUS' (expected HARDENED|DEV-HARDENED)" >&2; exit 2 ;;
esac

# 1. Verify Stage 2 report shows APPROVED (unless explicitly dev-hardened override)
LATEST_S2=$(ls -1t "$STATE_DIR/logs/${SLICE}-stage2-r"*.md 2>/dev/null | head -n 1 || true)
if [[ -z "$LATEST_S2" ]]; then
  echo "MERGE_ABORT: no Stage 2 report found for $SLICE in $STATE_DIR/logs/" >&2
  exit 1
fi
ROUND_TAG="R1"
if [[ "$LATEST_S2" =~ -r([0-9]+)\.md$ ]]; then
  ROUND_TAG="R${BASH_REMATCH[1]}"
fi

S2_APPROVED=0
if grep -Eq '^(\*\*)?(VERDICT|STATUS)(\*\*)?:[[:space:]]*\*?\*?APPROVED' "$LATEST_S2"; then
  S2_APPROVED=1
fi

if (( S2_APPROVED == 0 )); then
  if (( ALLOW_DEV_HARDENED == 0 )); then
    echo "MERGE_ABORT: $LATEST_S2 does not show VERDICT/STATUS: APPROVED (pass --allow-dev-hardened to override)" >&2
    exit 1
  fi
  # Never write CLOSED when Stage 2 did not approve!
  STATUS="DEV-HARDENED"
elif (( ALLOW_DEV_HARDENED == 1 && STATUS_EXPLICIT == 0 )); then
  # Passing --allow-dev-hardened without explicit --status implies DEV-HARDENED (fixes W3.3c bug!)
  STATUS="DEV-HARDENED"
fi

BRANCH="pass2/$SLICE"
WT="$STATE_DIR/worktrees/$SLICE"
DEBT_STATUS="CLOSED"
[[ "$STATUS" == "DEV-HARDENED" ]] && DEBT_STATUS="DEV-HARDENED"

if (( DRY_RUN == 1 )); then
  CAND="verification-only"
  if (( VERIFICATION_ONLY == 0 )); then
    CAND=$(git -C "$REPO_DIR" rev-parse --short "$BRANCH" 2>/dev/null || echo "MISSING_BRANCH")
  fi
  cat <<SUMMARY
[DRY-RUN] merge-slice.sh
  SLICE     : $SLICE ($STATUS, $ROUND_TAG, s2_approved=$S2_APPROVED, $LATEST_S2)
  CANDIDATE : $BRANCH -> $CAND
  SLOT      : $SLOT (will cache shared bins & prune cargo-target-$SLOT after cleanup)
  LINES     : ${DEBT_LINES:-none} (sync-tech-debt.py --status $DEBT_STATUS)
  DEV_LINES : ${DEV_LINES:-none} (sync-tech-debt.py --status DEV-HARDENED)
  EXEC/REV  : $EXEC_MODEL / $REV_MODEL ($NOTES)
  CLEANUP   : $WT, $BRANCH, $STATE_DIR/review-inputs/${SLICE}*
SUMMARY
  if [[ -n "$DEBT_LINES" ]]; then
    python3 "$STATE_DIR/sync-tech-debt.py" --slice "$SLICE" --sha "${CAND}" --lines "$DEBT_LINES" --status "$DEBT_STATUS" --dry-run
  fi
  if [[ -n "$DEV_LINES" ]]; then
    python3 "$STATE_DIR/sync-tech-debt.py" --slice "$SLICE" --sha "${CAND}" --lines "$DEV_LINES" --status DEV-HARDENED --dry-run
  fi
  exit 0
fi

# 2. Cherry-pick candidate onto main (unless verification-only)
MERGED_SHA="HEAD"
if (( VERIFICATION_ONLY == 0 )); then
  CURRENT_BRANCH=$(git -C "$REPO_DIR" rev-parse --abbrev-ref HEAD)
  [[ "$CURRENT_BRANCH" == "main" ]] || { echo "MERGE_ABORT: repo is on '$CURRENT_BRANCH', expected 'main'" >&2; exit 1; }
  if ! git -C "$REPO_DIR" diff --quiet || ! git -C "$REPO_DIR" diff --cached --quiet; then
    echo "MERGE_ABORT: tracked uncommitted changes in $REPO_DIR; commit or stash before merge-slice.sh" >&2
    exit 1
  fi
  COMMITS=$(git -C "$REPO_DIR" rev-list --reverse "main..${BRANCH}")
  [[ -n "$COMMITS" ]] || { echo "MERGE_ABORT: no commits on $BRANCH ahead of main" >&2; exit 1; }
  for c in $COMMITS; do
    if ! git -C "$REPO_DIR" cherry-pick "$c"; then
      CONFLICTS=$(git -C "$REPO_DIR" diff --name-only --diff-filter=U)
      if [[ -n "$CONFLICTS" ]] && python3 - "$REPO_DIR" "$CONFLICTS" <<'PYRES'
import pathlib, re, subprocess, sys, tomllib
repo = pathlib.Path(sys.argv[1])
files = [f for f in sys.argv[2].splitlines() if f.strip()]
for rel in files:
    if rel == "architecture/generated/ast-facts.json":
        subprocess.run(["git", "-C", str(repo), "checkout", "--ours", rel], check=True)
        subprocess.run(["git", "-C", str(repo), "add", rel], check=True)
        continue
    if rel.endswith("/Cargo.toml"):
        p = repo / rel
        txt = p.read_text()
        matches = list(re.finditer(r'<<<<<<< [^\n]+\n(.*?)=======\n(.*?)>>>>>>> [^\n]+\n', txt, re.S))
        if not matches:
            sys.exit(1)
        out = txt
        for m in reversed(matches):
            ours, theirs = m.group(1), m.group(2)
            # Only auto-resolve pure [[test]] stanza additions
            if not all(k in (ours + theirs) for k in ['name = "']):
                sys.exit(1)
            before, after = out[:m.start()], out[m.end():]
            if after.startswith('required-features = ['):
                # Keep trailing required-features on BOTH sides
                req_line = after.splitlines()[0]
                merged = ours.rstrip() + "\n" + ("" if "required-features" in ours else req_line + "\n") + "\n[[test]]\n" + theirs.lstrip()
                out = before + merged + after
            else:
                out = before + ours.rstrip() + "\n\n" + theirs.lstrip() + after
        parsed = tomllib.loads(out)
        # Ensure we never drop required-features from any [[test]] stanza present in HEAD
        head_toml = tomllib.loads(subprocess.check_output(["git", "-C", str(repo), "show", f"HEAD:{rel}"]).decode())
        head_req = {t["name"]: t.get("required-features") for t in head_toml.get("test", []) if "name" in t}
        for t in parsed.get("test", []):
            name = t.get("name")
            if name in head_req and head_req[name] and not t.get("required-features"):
                out = out.replace(f'name = "{name}"\n', f'name = "{name}"\nrequired-features = {head_req[name]!r}\n'.replace("'", '"'), 1)
        tomllib.loads(out)
        p.write_text(out)
        subprocess.run(["git", "-C", str(repo), "add", rel], check=True)
        continue
    sys.exit(1)
print("AUTO_RESOLVED_CONFLICTS:", ", ".join(files))
PYRES
      then
        GIT_EDITOR=true git -C "$REPO_DIR" cherry-pick --continue
      else
        git -C "$REPO_DIR" cherry-pick --abort 2>/dev/null || true
        echo "MERGE_ABORT: cherry-pick conflict for $BRANCH ($CONFLICTS); aborted cleanly" >&2
        exit 1
      fi
    fi
  done
  MERGED_SHA=$(git -C "$REPO_DIR" rev-parse --short HEAD)
else
  MERGED_SHA=$(git -C "$REPO_DIR" rev-parse --short HEAD)
fi

# 3. Close / mark TECH_DEBT.md & PASS2-EXECUTION-QUEUE.md lines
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
if (( COMMIT_DEBT == 1 && DEBT_CLOSED > 0 )); then
  git -C "$REPO_DIR" add TECH_DEBT.md plan/PASS2-EXECUTION-QUEUE.md
  MSG_PARTS=""
  [[ -n "$DEBT_LINES" ]] && MSG_PARTS="${DEBT_STATUS,,} ${DEBT_LINES}"
  if [[ -n "$DEV_LINES" ]]; then
    [[ -n "$MSG_PARTS" ]] && MSG_PARTS+="; "
    MSG_PARTS+="dev-hardened ${DEV_LINES}"
  fi
  git -C "$REPO_DIR" commit -m "chore(debt): ${SLICE} (${MSG_PARTS}) in TECH_DEBT and PASS2 queue"
fi

# 4. Append deduplicated entry to PROGRESS.md
ALL_LINES="${DEBT_LINES}"
if [[ -n "$DEV_LINES" ]]; then
  [[ -n "$ALL_LINES" ]] && ALL_LINES+=","
  ALL_LINES+="${DEV_LINES}(dev-hardened)"
fi
LABEL_DETAIL=""
if [[ -n "$ALL_LINES" && -n "$DESC" ]]; then
  LABEL_DETAIL=" (${ALL_LINES} ${DESC})"
elif [[ -n "$ALL_LINES" ]]; then
  LABEL_DETAIL=" (${ALL_LINES})"
elif [[ -n "$DESC" ]]; then
  LABEL_DETAIL=" (${DESC})"
fi
DUR_SUFFIX=""
[[ -n "$DURATION" ]] && DUR_SUFFIX=" · ${DURATION}"
VERDICT_LABEL="APPROVED"
(( S2_APPROVED == 0 )) && VERDICT_LABEL="DEV-HARDENED"
if (( VERIFICATION_ONLY == 1 )); then
  PROG_LINE="- [PASS-2: ${STATUS}] ${SLICE}${LABEL_DETAIL} · ${ROUND_TAG} ${VERDICT_LABEL} (${REV_MODEL}, ${NOTES}) · exec=${EXEC_MODEL}${DUR_SUFFIX}"
else
  PROG_LINE="- [PASS-2: ${STATUS}] ${SLICE}${LABEL_DETAIL} · sha=${MERGED_SHA} · ${ROUND_TAG} ${VERDICT_LABEL} (${REV_MODEL}, ${NOTES}) · exec=${EXEC_MODEL}${DUR_SUFFIX}"
fi

if ! grep -Fq " ${SLICE} " "$STATE_DIR/PROGRESS.md" && ! grep -Fq " ${SLICE}(" "$STATE_DIR/PROGRESS.md"; then
  printf '%s\n' "$PROG_LINE" >> "$STATE_DIR/PROGRESS.md"
elif ! grep -Fq "sha=${MERGED_SHA}" "$STATE_DIR/PROGRESS.md"; then
  printf '%s\n' "$PROG_LINE" >> "$STATE_DIR/PROGRESS.md"
fi

# 5. Cache freshly built WASM / parser-worker into shared-bins/ keyed by current main tree hash
SHARED_BINS="$STATE_DIR/shared-bins"
SLOT_DIR="$STATE_DIR/cargo-target-$SLOT"
mkdir -p "$SHARED_BINS"
WASM_KEY=$(git -C "$REPO_DIR" rev-parse HEAD:packs/ru/wasm HEAD:Cargo.lock 2>/dev/null | sha256sum | cut -c1-12 || echo "")
PW_KEY=$(git -C "$REPO_DIR" rev-parse HEAD:crates/aifina-parser-worker HEAD:crates/aifina-xml-xsd HEAD:Cargo.lock 2>/dev/null | sha256sum | cut -c1-12 || echo "")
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

# 6. Cleanup worktree, branch, and review-inputs
git -C "$REPO_DIR" worktree remove --force "$WT" 2>/dev/null || rm -rf "$WT" 2>/dev/null || true
git -C "$REPO_DIR" branch -D "$BRANCH" 2>/dev/null || true
rm -rf "$STATE_DIR/review-inputs/${SLICE}" "$STATE_DIR/review-inputs/${SLICE}-r"* 2>/dev/null || true

# 7. Prune the now-idle cargo-target slot & reap dead PG19 containers
"$STATE_DIR/disk-guard.sh" --prune-slot "$SLOT"

echo "✓ [${SLICE}] DONE · ${ROUND_TAG} ${STATUS} · sha=${MERGED_SHA} · debt_closed=${DEBT_CLOSED} · slot=${SLOT}_pruned"

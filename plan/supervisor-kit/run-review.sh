#!/usr/bin/env bash
# AiFina Standardized Stage 2 Independent Read-Only Review Launcher (`run-review.sh`)
# Hardened against A01 (arg slicing + f-string bug), A08 (FlexCRM content-hash),
# A09 (R2 low-effort enforcement + r1-to-r2 delta diff), A10 (strict review-receipt.json
# + cross-family verification), A12 (self-contained review-inputs for external repos), B07 (timeouts).
#
# Usage:
#   run-review.sh --slice W1-M1a-aifina --spec plan/product-launch/wave1/W1-M1.md \
#     [--repo /home/vostrikov/projects/aifina] [--mode wave1|pass2] \
#     [--stack rust|php|vue|flutter|polyglot|infra] [--round 1|2] \
#     [--reviewer neon-low|neon-medium|neon-high|codex-low|codex-medium|codex-high] \
#     [--slice-label "Slice a"] [--job-scope "W1-M1a-aifina"] [--lines "L263,L264"] \
#     [--base <sha>] [--render-only] [--dry-run]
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
ROUND="1"
REVIEWER="neon-medium"
MODE="pass2"
STACK="rust"
SLICE_LABEL=""
JOB_SCOPE=""
DEBT_LINES=""
BASE_REF=""
RENDER_ONLY=0
DRY_RUN=0

usage() {
  sed -n '2,15p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --repo) REPO_DIR="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --stack) STACK="$2"; shift 2 ;;
    --round) ROUND="$2"; shift 2 ;;
    --reviewer) REVIEWER="$2"; shift 2 ;;
    --slice-label) SLICE_LABEL="$2"; shift 2 ;;
    --job-scope) JOB_SCOPE="$2"; shift 2 ;;
    --lines) DEBT_LINES="$2"; shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    --render-only) RENDER_ONLY=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage ;;
    *) echo "Unknown arg: $1" >&2; usage ;;
  esac
done

[[ -n "$SLICE" && -n "$SPEC" ]] || usage
case "$REVIEWER" in
  neon-low|neon-medium|neon-high|codex-low|codex-medium|codex-high) ;;
  *) echo "Invalid --reviewer '$REVIEWER'" >&2; exit 2 ;;
esac
case "$MODE" in
  pass2|wave1) ;;
  *) echo "Invalid --mode '$MODE'" >&2; exit 2 ;;
esac
case "$STACK" in
  rust|php|vue|flutter|polyglot|infra) ;;
  *) echo "Invalid --stack '$STACK'" >&2; exit 2 ;;
esac
if ! [[ "$ROUND" =~ ^[0-9]+$ ]] || (( ROUND < 1 || ROUND > 3 )); then
  echo "Invalid --round '$ROUND'" >&2; exit 2
fi
# Mechanically enforce R2 low-effort rule in Wave 1 (B07)
if [[ "$MODE" == "wave1" ]] && (( ROUND >= 2 )); then
  case "$REVIEWER" in
    neon-low|codex-low) ;;
    *) echo "ROUND2_REVIEWER_POLICY: Round $ROUND in Wave 1 MUST use effort=low (neon-low or codex-low), got '$REVIEWER'" >&2; exit 2 ;;
  esac
fi

REPO_REAL=$(realpath -m "$REPO_DIR")
FLEX_REAL=$(realpath -m "$FLEX_DIR")
if [[ "$REPO_REAL" == "$FLEX_REAL"* || "$(basename -- "$REPO_REAL")" == "flexcrm" ]]; then
  echo "HARD_STOP_D6_2: $REPO_REAL (flexcrm) is strictly READ-ONLY during Wave 1" >&2
  exit 4
fi

if [[ "$SPEC" != /* ]]; then
  if [[ -r "$REPO_REAL/$SPEC" ]]; then
    SPEC="$REPO_REAL/$SPEC"
  elif [[ -r "$SPEC_ROOT/$SPEC" ]]; then
    SPEC="$SPEC_ROOT/$SPEC"
  else
    SPEC="$STATE_DIR/$SPEC"
  fi
fi
[[ -r "$SPEC" ]] || { echo "Spec file not readable: $SPEC" >&2; exit 1; }
SPEC_SHA256=$(sha256sum "$SPEC" | cut -d' ' -f1)

WT="$STATE_DIR/worktrees/$SLICE"
META_FILE="$STATE_DIR/logs/${SLICE}-r${ROUND}-meta.json"
REV_FAMILY="codex"
[[ "$REVIEWER" == neon-* ]] && REV_FAMILY="gemini"
EXEC_MODEL="unknown"
EXEC_FAMILY="unknown"
if [[ -r "$META_FILE" ]]; then
  EXEC_MODEL=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("executor","unknown"))' "$META_FILE")
  EXEC_FAMILY=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("executor_family","unknown"))' "$META_FILE")
  if [[ "$MODE" == "wave1" && "$EXEC_FAMILY" != "unknown" && "$EXEC_FAMILY" == "$REV_FAMILY" ]]; then
    echo "CROSS_FAMILY_VIOLATION: Stage 1 executor ($EXEC_MODEL / $EXEC_FAMILY) and Stage 2 reviewer ($REVIEWER / $REV_FAMILY) share the same model family!" >&2
    exit 2
  fi
fi

if (( DRY_RUN == 0 && RENDER_ONLY == 0 )); then
  [[ -d "$WT" ]] || { echo "Worktree not found: $WT" >&2; exit 1; }
  WT_DIRTY=$(git -C "$WT" status --porcelain | wc -l | tr -d ' ')
  if (( WT_DIRTY > 0 )); then
    echo "REVIEW_ABORT: worktree $WT has $WT_DIRTY uncommitted files — Stage 1 must commit cleanly before Stage 2" >&2
    exit 1
  fi
fi

if [[ -d "$WT" ]]; then
  if [[ -n "$BASE_REF" ]]; then
    BASE_SHA_FULL=$(git -C "$WT" rev-parse "$BASE_REF")
  elif [[ -r "$META_FILE" ]]; then
    BASE_SHA_FULL=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["base_sha"])' "$META_FILE")
  else
    MAIN_BRANCH=$(git -C "$REPO_REAL" symbolic-ref --short HEAD 2>/dev/null || echo "main")
    BASE_SHA_FULL=$(git -C "$WT" merge-base "$MAIN_BRANCH" HEAD 2>/dev/null || git -C "$WT" rev-parse HEAD~1 2>/dev/null || git -C "$WT" rev-parse HEAD)
  fi
  CANDIDATE_SHA_FULL=$(git -C "$WT" rev-parse HEAD)
else
  BASE_SHA_FULL="dryrun0000000000000000000000000000000000"
  CANDIDATE_SHA_FULL="dryrun0100000000000000000000000000000000"
fi
CANDIDATE_SHA_SHORT="${CANDIDATE_SHA_FULL:0:12}"

INPUT_SUB="$SLICE"
STAGE1_REPORT="$STATE_DIR/logs/${SLICE}-stage1.md"
PREV_S2_REPORT=""
PREV_R_CAND=""
if [[ "$ROUND" != "1" ]]; then
  INPUT_SUB="${SLICE}-r${ROUND}"
  if [[ -r "$STATE_DIR/logs/${SLICE}-stage1-r${ROUND}.md" ]]; then
    STAGE1_REPORT="$STATE_DIR/logs/${SLICE}-stage1-r${ROUND}.md"
  fi
  PREV_ROUND=$((ROUND - 1))
  if [[ -r "$STATE_DIR/logs/${SLICE}-stage2-r${PREV_ROUND}.md" ]]; then
    PREV_S2_REPORT="$STATE_DIR/logs/${SLICE}-stage2-r${PREV_ROUND}.md"
  fi
  if [[ -r "$STATE_DIR/logs/${SLICE}-r${PREV_ROUND}-meta.json" ]]; then
    PREV_R_CAND=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("candidate_sha",""))' "$STATE_DIR/logs/${SLICE}-r${PREV_ROUND}-meta.json")
  fi
fi
INPUTS_DIR="$STATE_DIR/review-inputs/$INPUT_SUB"
REPORT_FILE="$STATE_DIR/logs/${SLICE}-stage2-r${ROUND}.md"
STDOUT_FILE="$STATE_DIR/logs/${SLICE}-stage2-r${ROUND}-stdout.txt"
RECEIPT_FILE="$STATE_DIR/logs/${SLICE}-review-receipt.json"

PROMPT_TMP=$(mktemp)
trap 'rm -f "$PROMPT_TMP"' EXIT

python3 - "$PROMPT_TMP" \
  "$SLICE" "${SLICE_LABEL:-$SLICE}" "${JOB_SCOPE:-$SLICE}" "$MODE" "$STACK" "$ROUND" "$REVIEWER" "$DEBT_LINES" \
  "$WT" "$SPEC" "$INPUTS_DIR" "$STAGE1_REPORT" "${PREV_S2_REPORT:-}" "${PREV_R_CAND:-}" \
  "$REPORT_FILE" "$CANDIDATE_SHA_FULL" "$BASE_SHA_FULL" <<'PY'
import sys

args = sys.argv[1:]
assert len(args) == 18, f"run-review prompt generator expected 18 args, got {len(args)}"
(
    out_path, slice_id, slice_label, job_scope, mode, stack, round_num, reviewer, lines,
    wt, spec, inputs_dir, stage1_report, prev_s2_report, prev_r_cand,
    report_file, cand_sha, base_sha
) = args

is_codex = reviewer.startswith("codex-")
prefix = "/tmp/review-inputs" if is_codex else inputs_dir
wt_hint = "/tmp/worktree" if is_codex else wt
diff_hint = f"{prefix}/diff.patch"
delta_hint = f"{prefix}/r1-to-r2.patch"
stat_hint = f"{prefix}/stat.txt"
spec_hint = f"{prefix}/spec.md"
stage1_hint = f"{prefix}/stage1-report.md"
agents_hint = f"{prefix}/AGENTS.md"
skill_hint = f"{prefix}/reviewer-skill.md"
job_hint = f"{prefix}/active-job.json"

extra_r2 = ""
if int(round_num) >= 2:
    extra_r2 = (
        f"\n- Previous Round Stage 2 report: `{prefix}/prev-stage2.md`"
        + (f"\n- Round delta diff (`{prev_r_cand[:12]}..{cand_sha[:12]}`): `{delta_hint}`" if prev_r_cand else "")
    )

checklist_name = "§6-PASS2" if mode == "pass2" else f"§6 ({slice_label}, job={job_scope})"
review_mode_tag = "PASS-2" if mode == "pass2" else "WAVE1"

anti_blocker_shield = (
    f"5. **ANTI-FALSE-BLOCKER SHIELD (MANDATORY):**\n"
    f"   - NEVER block on anything tagged `DEFERRED_TO_SLICE(...)`, `WAITING_FOR_PROVIDER`, or `OUT_OF_SCOPE_W2` in `{spec_hint}`.\n"
    f"   - NEVER block for justified `WRITE_SET_EXPANSION` inside the same repository (outside `Forbidden D6-2`).\n"
    f"   - Theoretical crash windows not listed in `{checklist_name}` are non-blocking `NOTE` only.\n"
    + (
        "   - **ROUND 2+ DELTA LAW:** Verify ONLY open defects from previous round + regressions introduced by the fix; FORBIDDEN to invent new out-of-scope blockers!\n"
        if int(round_num) >= 2
        else ""
    )
)

write_instr = (
    "Output the COMPLETE structured markdown review report directly to stdout (do NOT write to files), "
    "ending with an explicit summary block containing exact lines:\n"
    "VERDICT: APPROVED | CHANGES REQUESTED | REJECTED\n"
    f"CANDIDATE_SHA: {cand_sha}\n"
    "BLOCKERS: <integer>\n"
    "MAJORS: <integer>\n"
    "NOTES: <integer>\n"
    "NEXT: <MERGE | FIX_R2 | HARD_STOP>"
)

prompt = f"""You are the Stage 2 Independent Read-Only Pragmatic Reviewer ({reviewer}) for job `{job_scope}` (logical slice `{slice_id}` / `{slice_label}`; ACTIVE_SLICE={slice_label}; REVIEW_MODE={review_mode_tag}; stack={stack}; Round {round_num}; lines: {lines or 'see spec'}).

STRICT READ-ONLY BOUNDARY:
- NEVER edit or modify any file inside `{wt_hint}` or any host repository.
- Base commit: `{base_sha}` -> Candidate commit: `{cand_sha}`.

SELF-CONTAINED EVIDENCE BUNDLE (works identically for aifina AND external package repos):
- Worktree (read-only): `{wt_hint}`
- Active job metadata: `{job_hint}`
- Spec card: `{spec_hint}` (verify ONLY `{slice_label}` / `{job_scope}` `{checklist_name}` items!)
- L0 Laws (`AGENTS.md`): `{agents_hint}`
- Pragmatic Reviewer Skill: `{skill_hint}`
- Full diff (`base..head`): `{diff_hint}`
- Diff stat: `{stat_hint}`
- Stage 1 report: `{stage1_hint}`{extra_r2}

SHARED REVIEW CHECKLIST (IDENTICAL TO STAGE 1):
1. Verify EVERY numbered `{checklist_name}` item for `{job_scope}` in `{spec_hint}` against actual source/test files in `{wt_hint}` (never trust Stage 1 claims blindly).
2. Verify `AGENTS.md` L0 laws (`{agents_hint}`): 0 float/`number`/`double` for money, Prefixed ULID per `identifier-registry.v1`, RFC 8785 JCS, 0 country/product tokens in core crates, 0 mutation tests, clean domain naming (no `p27_`/`r2_`/`w1_`/`wave1_`), non-legacy file LOC <= 480, `#[expect(..., reason = "...")]` over new `#[allow(...)]`, 0 edits to `flexcrm`.
3. Verify zero circular `.clone()` round-trip assertions, zero production stubs (`todo!()`/`InMemory`), and real negative-path error-code / SQLSTATE checks through production entrypoints.
4. Separate genuine ship-blocking defects (BLOCKER/MAJOR with reproducible `file:line` + failure scenario + smallest surgical fix) from non-blocking NOTE items.
{anti_blocker_shield}
OUTPUT:
{write_instr}
"""

with open(out_path, "w", encoding="utf-8") as fh:
    fh.write(prompt)
PY

if (( RENDER_ONLY == 1 )); then
  cat "$PROMPT_TMP"
  exit 0
fi

if (( DRY_RUN == 1 )); then
  cat <<SUMMARY
[DRY-RUN] run-review.sh
  JOB/SLICE     : $SLICE (round=$ROUND, ${SLICE_LABEL:-$SLICE}, scope=${JOB_SCOPE:-$SLICE}, mode=$MODE, stack=$STACK)
  REVIEWER      : $REVIEWER ($REV_FAMILY) vs EXEC=$EXEC_MODEL ($EXEC_FAMILY)
  REPO          : $REPO_REAL
  WORKTREE      : $WT
  BASE -> HEAD  : ${BASE_SHA_FULL:0:12} -> $CANDIDATE_SHA_SHORT
  INPUTS_DIR    : $INPUTS_DIR (self-contained: spec, AGENTS.md, reviewer-skill.md, active-job.json, diff, stat, stage1)
  REPORT_FILE   : $REPORT_FILE
  RECEIPT_FILE  : $RECEIPT_FILE
SUMMARY
  exit 0
fi

# Verify FlexCRM baseline BEFORE review in wave1 mode (A08)
FLEX_TOOL="${STATE_DIR}/flexcrm-fingerprint.sh"
[[ -x "$FLEX_TOOL" ]] || FLEX_TOOL="$SCRIPT_DIR/flexcrm-fingerprint.sh"
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

# Stage complete self-contained review-inputs/ for ANY repo (fixes A12!)
mkdir -p "$INPUTS_DIR" "$STATE_DIR/logs"
git -C "$WT" diff "${BASE_SHA_FULL}..${CANDIDATE_SHA_FULL}" > "$INPUTS_DIR/diff.patch"
git -C "$WT" diff --stat "${BASE_SHA_FULL}..${CANDIDATE_SHA_FULL}" > "$INPUTS_DIR/stat.txt"
if (( ROUND >= 2 )) && [[ -n "$PREV_R_CAND" ]]; then
  git -C "$WT" diff "${PREV_R_CAND}..${CANDIDATE_SHA_FULL}" > "$INPUTS_DIR/r1-to-r2.patch" 2>/dev/null || true
fi
cp -f "$SPEC" "$INPUTS_DIR/spec.md"
[[ -r "$SPEC_ROOT/AGENTS.md" ]] && cp -f "$SPEC_ROOT/AGENTS.md" "$INPUTS_DIR/AGENTS.md"
[[ -r "$SPEC_ROOT/plan/00-ARCHITECTURE-OVERRIDE.md" ]] && cp -f "$SPEC_ROOT/plan/00-ARCHITECTURE-OVERRIDE.md" "$INPUTS_DIR/architecture-override.md"
[[ -r "$SPEC_ROOT/.agents/skills/aifina-pragmatic-reviewer/SKILL.md" ]] && cp -f "$SPEC_ROOT/.agents/skills/aifina-pragmatic-reviewer/SKILL.md" "$INPUTS_DIR/reviewer-skill.md"
if [[ -r "$STAGE1_REPORT" ]]; then
  cp -f "$STAGE1_REPORT" "$INPUTS_DIR/stage1-report.md"
else
  printf '(Stage 1 report missing at %s)\n' "$STAGE1_REPORT" > "$INPUTS_DIR/stage1-report.md"
fi
if [[ -n "$PREV_S2_REPORT" && -r "$PREV_S2_REPORT" ]]; then
  cp -f "$PREV_S2_REPORT" "$INPUTS_DIR/prev-stage2.md"
fi
cp -f "$PROMPT_TMP" "$INPUTS_DIR/prompt.md"

python3 - "$INPUTS_DIR/active-job.json" "$SLICE" "${SLICE_LABEL:-$SLICE}" "${JOB_SCOPE:-$SLICE}" \
  "$MODE" "$STACK" "$ROUND" "$REPO_REAL" "$BASE_SHA_FULL" "$CANDIDATE_SHA_FULL" \
  "$SPEC_SHA256" "$EXEC_MODEL" "$REVIEWER" <<'PYJ'
import json, sys
out = sys.argv[1]
keys = ["job_id","slice_label","job_scope","mode","stack","round","repo","base_sha","candidate_sha","spec_sha256","executor","reviewer"]
obj = dict(zip(keys, sys.argv[2:14]))
obj["round"] = int(obj["round"])
with open(out, "w", encoding="utf-8") as fh:
    json.dump(obj, fh, indent=2)
    fh.write("\n")
PYJ

REVIEW_TIMEOUT="1800s"
(( ROUND >= 2 )) && REVIEW_TIMEOUT="900s"

if [[ "$REVIEWER" == codex-* ]]; then
  EFFORT="${REVIEWER#codex-}"
  set +e
  nice -n 10 timeout "$REVIEW_TIMEOUT" "$STATE_DIR/codex-stage2.sh" --effort "$EFFORT" "$WT" "$INPUTS_DIR" > "$REPORT_FILE" 2>"$STDOUT_FILE"
  RC=$?
  set -e
else
  MODEL="gemini-4-${REVIEWER}"
  PROMPT_TEXT=$(cat "$INPUTS_DIR/prompt.md")
  set +e
  (
    cd -- "$WT"
    nice -n 10 agy --model "$MODEL" --mode plan --print-timeout "$REVIEW_TIMEOUT" \
      --dangerously-skip-permissions -p "$PROMPT_TEXT" > "$REPORT_FILE" 2>"$STDOUT_FILE"
  )
  RC=$?
  set -e
fi

# Verify FlexCRM baseline AFTER review in wave1 mode (A08)
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

# Parse STRICT structured verdict & emit machine-readable review-receipt.json (fixes A10!)
python3 - "$SLICE" "$MODE" "$ROUND" "$REPO_REAL" "$BASE_SHA_FULL" "$CANDIDATE_SHA_FULL" \
  "$SPEC_SHA256" "$EXEC_MODEL" "$EXEC_FAMILY" "$REVIEWER" "$REV_FAMILY" \
  "$REPORT_FILE" "$STDOUT_FILE" "$RECEIPT_FILE" "$RC" <<'PY'
import json, re, sys, time
from pathlib import Path

(
    sl, mode, rnd_s, repo, base_sha, cand_sha, spec_sha,
    exec_m, exec_fam, rev_m, rev_fam, rep_p, out_p, receipt_p, rc_s
) = sys.argv[1:16]
rc = int(rc_s)
txt = Path(rep_p).read_text(encoding="utf-8", errors="replace") if Path(rep_p).exists() else ""
out_txt = Path(out_p).read_text(encoding="utf-8", errors="replace") if Path(out_p).exists() else ""
cyber = "flagged for possible cybersecurity risk" in (txt + "\n" + out_txt)

m_v = re.findall(r"(?im)^(?:\*\*)?(?:VERDICT|STATUS)(?:\*\*)?[:\s*]+(APPROVED|CHANGES REQUESTED|REJECTED)\b", txt)
m_b = re.findall(r"(?im)^(?:\*\*)?BLOCKERS?(?:\*\*)?[:\s*]+(\d+)\b", txt)
m_m = re.findall(r"(?im)^(?:\*\*)?MAJORS?(?:\*\*)?[:\s*]+(\d+)\b", txt)
m_n = re.findall(r"(?im)^(?:\*\*)?NOTES?(?:\*\*)?[:\s*]+(\d+)\b", txt)

verdict = m_v[-1].upper() if m_v else ("CODEX_CYBER_FILTER" if cyber else "INVALID_UNSTRUCTURED")
blockers = int(m_b[-1]) if m_b else -1
majors = int(m_m[-1]) if m_m else -1
notes = int(m_n[-1]) if m_n else 0

# Never trust APPROVED if process failed, or counts missing/non-zero!
if verdict == "APPROVED" and (rc != 0 or blockers != 0 or majors != 0):
    verdict = "INVALID_INCONSISTENT_APPROVAL"

receipt = {
    "job_id": sl,
    "mode": mode,
    "round": int(rnd_s),
    "repo": repo,
    "base_sha": base_sha,
    "candidate_sha": cand_sha,
    "spec_sha256": spec_sha,
    "executor": exec_m,
    "executor_family": exec_fam,
    "reviewer": rev_m,
    "reviewer_family": rev_fam,
    "review_exit": rc,
    "verdict": verdict,
    "blockers": blockers,
    "majors": majors,
    "notes": notes,
    "report_path": rep_p,
    "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
}
Path(receipt_p).write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")

print(f"SLICE: {sl} (R{rnd_s}) · REVIEWER: {rev_m} · EXIT: {rc}")
print(f"CANDIDATE_SHA: {cand_sha[:12]}")
print(f"VERDICT: {verdict}")
print(f"DEFECTS: {blockers}B / {majors}M / {notes}N")
if cyber:
    print("REASON: CODEX_CYBER_FILTER (stop & inspect)")
print(f"RECEIPT_PATH: {receipt_p}")
print(f"REPORT_PATH: {rep_p}")
PY
exit "$RC"

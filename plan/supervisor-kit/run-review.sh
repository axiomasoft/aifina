#!/usr/bin/env bash
# AiFina 2.0 PASS-2 Standardized Stage 2 Independent Review Launcher (`run-review.sh`)
# Builds review-inputs/<SLICE>/{diff.patch,stat.txt,spec.md,stage1-report.md,prompt.md} cleanly
# (so both Gemini Neon and Codex :ro bwrap sandboxes have 100% of spec & Stage 1 evidence)
# and runs cross-family read-only review via Gemini 4 Neon or Codex (:ro bwrap).
#
# Usage:
#   run-review.sh --slice W6.7a --spec specs/W6.7-spec.md \
#     [--round 1] [--reviewer neon-high|neon-medium|codex-low|codex-medium|codex-high] \
#     [--slice-label "Slice a"] [--lines "L263,L264"] [--base <sha>] [--dry-run]
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:-/home/vostrikov/projects/aifina}"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/home/vostrikov/.local/state/aifina-supervisor}"

SLICE=""
SPEC=""
ROUND="1"
REVIEWER="neon-high"
SLICE_LABEL=""
DEBT_LINES=""
BASE_REF=""
DRY_RUN=0

usage() {
  sed -n '2,11p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --round) ROUND="$2"; shift 2 ;;
    --reviewer) REVIEWER="$2"; shift 2 ;;
    --slice-label) SLICE_LABEL="$2"; shift 2 ;;
    --lines) DEBT_LINES="$2"; shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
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

if [[ "$SPEC" != /* ]]; then
  SPEC="$STATE_DIR/$SPEC"
fi
[[ -r "$SPEC" ]] || { echo "Spec file not readable: $SPEC" >&2; exit 1; }

WT="$STATE_DIR/worktrees/$SLICE"
[[ -d "$WT" ]] || { echo "Worktree not found: $WT" >&2; exit 1; }

if [[ -z "$BASE_REF" ]]; then
  BASE_SHA=$(git -C "$WT" merge-base main HEAD 2>/dev/null || git -C "$WT" rev-parse HEAD~1)
else
  BASE_SHA=$(git -C "$WT" rev-parse "$BASE_REF")
fi
CANDIDATE_SHA=$(git -C "$WT" rev-parse --short HEAD)

INPUT_SUB="$SLICE"
STAGE1_REPORT="$STATE_DIR/logs/${SLICE}-stage1.md"
PREV_S2_REPORT=""
if [[ "$ROUND" != "1" ]]; then
  INPUT_SUB="${SLICE}-r${ROUND}"
  if [[ -r "$STATE_DIR/logs/${SLICE}-stage1-r${ROUND}.md" ]]; then
    STAGE1_REPORT="$STATE_DIR/logs/${SLICE}-stage1-r${ROUND}.md"
  fi
  PREV_ROUND=$((ROUND - 1))
  if [[ -r "$STATE_DIR/logs/${SLICE}-stage2-r${PREV_ROUND}.md" ]]; then
    PREV_S2_REPORT="$STATE_DIR/logs/${SLICE}-stage2-r${PREV_ROUND}.md"
  fi
fi
INPUTS_DIR="$STATE_DIR/review-inputs/$INPUT_SUB"
REPORT_FILE="$STATE_DIR/logs/${SLICE}-stage2-r${ROUND}.md"
STDOUT_FILE="$STATE_DIR/logs/${SLICE}-stage2-r${ROUND}-stdout.txt"

if (( DRY_RUN == 1 )); then
  cat <<SUMMARY
[DRY-RUN] run-review.sh
  SLICE         : $SLICE (round=$ROUND, ${SLICE_LABEL:-$SLICE})
  REVIEWER      : $REVIEWER
  WORKTREE      : $WT
  BASE -> HEAD  : ${BASE_SHA:0:8} -> $CANDIDATE_SHA
  INPUTS_DIR    : $INPUTS_DIR (will stage diff.patch, stat.txt, spec.md, stage1-report.md)
  STAGE1_REPORT : $STAGE1_REPORT
  REPORT_FILE   : $REPORT_FILE
  STDOUT_FILE   : $STDOUT_FILE
SUMMARY
  exit 0
fi

mkdir -p "$INPUTS_DIR"
git -C "$WT" diff "${BASE_SHA}..HEAD" > "$INPUTS_DIR/diff.patch"
git -C "$WT" diff --stat "${BASE_SHA}..HEAD" > "$INPUTS_DIR/stat.txt"
# Always stage spec.md and stage1-report.md inside INPUTS_DIR so bwrap :ro sandboxes can read them!
cp -f "$SPEC" "$INPUTS_DIR/spec.md"
STAGE1_STAGED=""
if [[ -r "$STAGE1_REPORT" ]]; then
  cp -f "$STAGE1_REPORT" "$INPUTS_DIR/stage1-report.md"
  STAGE1_STAGED="$INPUTS_DIR/stage1-report.md"
fi
PREV_S2_STAGED=""
if [[ -n "$PREV_S2_REPORT" && -r "$PREV_S2_REPORT" ]]; then
  cp -f "$PREV_S2_REPORT" "$INPUTS_DIR/prev-stage2.md"
  PREV_S2_STAGED="$INPUTS_DIR/prev-stage2.md"
fi

python3 - "$INPUTS_DIR/prompt.md" \
  "$SLICE" "${SLICE_LABEL:-$SLICE}" "$ROUND" "$REVIEWER" "$DEBT_LINES" \
  "$WT" "$SPEC" "$INPUTS_DIR" "$STAGE1_REPORT" "$STAGE1_STAGED" "$PREV_S2_STAGED" \
  "$REPORT_FILE" "$CANDIDATE_SHA" "${BASE_SHA:0:8}" <<'PY'
import sys
(
    out_path, slice_id, slice_label, round_num, reviewer, lines,
    wt, spec, inputs_dir, stage1_report, stage1_staged, prev_s2_staged,
    report_file, cand_sha, base_sha
) = sys.argv[1:16]

is_codex = reviewer.startswith("codex-")
wt_hint = "/tmp/worktree" if is_codex else wt
diff_hint = "/tmp/review-inputs/diff.patch" if is_codex else f"{inputs_dir}/diff.patch"
stat_hint = "/tmp/review-inputs/stat.txt" if is_codex else f"{inputs_dir}/stat.txt"
spec_hint = "/tmp/review-inputs/spec.md" if is_codex else f"{inputs_dir}/spec.md"
stage1_hint = (
    ("/tmp/review-inputs/stage1-report.md" if is_codex else stage1_staged)
    if stage1_staged
    else f"(not yet present: {stage1_report})"
)
prev_s2_line = ""
if prev_s2_staged:
    p_hint = "/tmp/review-inputs/prev-stage2.md" if is_codex else prev_s2_staged
    prev_s2_line = f"\n- Previous Round Stage 2 report: `{p_hint}`"

if is_codex:
    write_instr = (
        "Output the full markdown review report directly to stdout, ending with the "
        "VERDICT / CANDIDATE_SHA / BLOCKERS / MAJORS / NOTES / NEXT summary block."
    )
else:
    write_instr = (
        f"Write the full structured markdown review report to `{report_file}`, "
        "and return ONLY <= 8 lines to stdout: STATUS/VERDICT, CANDIDATE_SHA, BLOCKERS, MAJORS, NOTES, REPORT_PATH, NEXT."
    )

prompt = f"""You are the Stage 2 Independent Read-Only Pragmatic Reviewer ({reviewer}, follow `.agents/skills/aifina-pragmatic-reviewer/SKILL.md`) for Card {slice_id} ({slice_label}; Round {round_num}; TECH_DEBT lines: {lines or 'see spec'}) in AiFina 2.0 PASS-2 (DEEP_HARDEN).

STRICT READ-ONLY BOUNDARY:
- NEVER edit or modify any file inside the worktree (`{wt_hint}`).
- Base commit: `{base_sha}` -> Candidate commit: `{cand_sha}`.

EVIDENCE INPUTS:
- Worktree (read-only inspection): `{wt_hint}`
- Spec brief: `{spec_hint}` (verify ONLY {slice_label} §6-PASS2 items)
- Diff patch: `{diff_hint}`
- Diff stat: `{stat_hint}`
- Stage 1 report: `{stage1_hint}`{prev_s2_line}

REVIEW CHECKLIST:
1. Verify EVERY {slice_label} §6-PASS2 requirement in `{spec_hint}` against actual source/test files on disk (not just Stage 1 claims).
2. Verify AGENTS.md L0 laws: 0 float/f64 for money, Prefixed ULID, RFC 8785 JCS, 0 country/product tokens in core crates, 0 mutation tests, clean domain naming, file LOC <= 480, `#[expect(..., reason = "...")]` over new `#[allow(...)]`, TECH_DEBT.md untouched by Stage 1.
3. Verify zero circular `.clone()` round-trip assertions and real negative-path error-code / SQLSTATE checks through production entrypoints.
4. Separate genuine ship-blocking defects (BLOCKER/MAJOR with reproducible file:line + failure scenario + smallest surgical fix) from non-blocking NOTE items.

OUTPUT:
{write_instr}
"""

with open(out_path, "w", encoding="utf-8") as fh:
    fh.write(prompt)
PY

if [[ "$REVIEWER" == codex-* ]]; then
  EFFORT="${REVIEWER#codex-}"
  set +e
  nice -n 10 "$STATE_DIR/codex-stage2.sh" --effort "$EFFORT" "$WT" "$INPUTS_DIR" > "$REPORT_FILE" 2>"$STDOUT_FILE"
  RC=$?
  set -e
else
  MODEL="gemini-4-${REVIEWER}"
  PROMPT_TEXT=$(cat "$INPUTS_DIR/prompt.md")
  set +e
  nice -n 10 agy --model "$MODEL" --mode plan --dangerously-skip-permissions -p "$PROMPT_TEXT" > "$STDOUT_FILE" 2>&1
  RC=$?
  set -e
  if [[ ! -s "$REPORT_FILE" && -s "$STDOUT_FILE" ]]; then
    cp "$STDOUT_FILE" "$REPORT_FILE"
  fi
fi

# Print crisp <=8-line summary
python3 - "$SLICE" "$ROUND" "$REVIEWER" "$CANDIDATE_SHA" "$REPORT_FILE" "$STDOUT_FILE" "$RC" <<'PY'
import re, sys
from pathlib import Path
sl, rnd, rev, sha, rep, out, rc = sys.argv[1:8]
txt = Path(rep).read_text(errors="replace") if Path(rep).exists() else ""
out_txt = Path(out).read_text(errors="replace") if Path(out).exists() else ""
cyber = "flagged for possible cybersecurity risk" in (txt + "\n" + out_txt)
m_v = re.findall(r"(?im)^(?:\*\*)?(?:VERDICT|STATUS)(?:\*\*)?[:\s*]+(APPROVED|CHANGES REQUESTED|REJECTED)", txt)
verdict = m_v[-1].upper() if m_v else ("CODEX_CYBER_FILTER" if cyber else ("APPROVED" if "APPROVED" in txt[-1500:] else "UNKNOWN"))
m_b = re.findall(r"(?im)^(?:\*\*)?BLOCKERS?(?:\*\*)?[:\s*]+(\d+)", txt)
m_m = re.findall(r"(?im)^(?:\*\*)?MAJORS?(?:\*\*)?[:\s*]+(\d+)", txt)
m_n = re.findall(r"(?im)^(?:\*\*)?NOTES?(?:\*\*)?[:\s*]+(\d+)", txt)
print(f"SLICE: {sl} (R{rnd}) · REVIEWER: {rev} · EXIT: {rc}")
print(f"CANDIDATE_SHA: {sha}")
print(f"VERDICT: {verdict}")
print(f"DEFECTS: {m_b[-1] if m_b else '?'}B / {m_m[-1] if m_m else '?'}M / {m_n[-1] if m_n else '?'}N")
if cyber:
    print("REASON: CODEX_CYBER_FILTER (fallback to neon-high)")
print(f"REPORT_PATH: {rep}")
PY
exit "$RC"

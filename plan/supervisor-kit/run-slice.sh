#!/usr/bin/env bash
# AiFina 2.0 PASS-2 Standardized Stage 1 Launcher (`run-slice.sh`)
# Eliminates manual bash boilerplate, unquoted-heredoc backtick injection bugs,
# slot collisions (per-slot flock -n), stale cargo-env, spec-freshness drift,
# repeated WASM/parser-worker rebuilds, and repeated --all-targets clippy thrashing.
#
# Usage:
#   run-slice.sh --slice W6.7a --slot a --spec specs/W6.7-spec.md \
#     --crates "aifina-store-pg" --lines "L263,L264" \
#     [--slice-label "Slice a"] [--effort high|medium] [--pg19] \
#     [--max-loc 1500] [--base HEAD] [--extra-note "..."] [--dry-run]
set -euo pipefail

REPO_DIR="${AIFINA_REPO_DIR:-/home/vostrikov/projects/aifina}"
SDK_DIR="${AIFINA_SDK_DIR:-/home/vostrikov/projects/packages/erp-sdk}"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/home/vostrikov/.local/state/aifina-supervisor}"

SLICE=""
SLOT=""
SPEC=""
CRATES=""
DEBT_LINES=""
SLICE_LABEL=""
EFFORT="high"
PG19=0
MAX_LOC="1500"
BASE_REF="HEAD"
EXTRA_NOTE=""
DRY_RUN=0

usage() {
  sed -n '2,12p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --slot) SLOT="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --crates) CRATES="$2"; shift 2 ;;
    --lines) DEBT_LINES="$2"; shift 2 ;;
    --slice-label) SLICE_LABEL="$2"; shift 2 ;;
    --effort) EFFORT="$2"; shift 2 ;;
    --pg19) PG19=1; shift ;;
    --max-loc) MAX_LOC="$2"; shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    --extra-note) EXTRA_NOTE="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage ;;
    *) echo "Unknown arg: $1" >&2; usage ;;
  esac
done

[[ -n "$SLICE" && -n "$SLOT" && -n "$SPEC" && -n "$CRATES" ]] || usage
case "$SLOT" in
  a|b|c) ;;
  *) echo "Invalid --slot '$SLOT' (expected a|b|c)" >&2; exit 2 ;;
esac
case "$EFFORT" in
  low|medium|high|xhigh) ;;
  *) echo "Invalid --effort '$EFFORT' (expected low|medium|high|xhigh)" >&2; exit 2 ;;
esac

if [[ "$SPEC" != /* ]]; then
  SPEC="$STATE_DIR/$SPEC"
fi
[[ -r "$SPEC" ]] || { echo "Spec file not readable: $SPEC" >&2; exit 1; }

# Auto-detect PG19 Docker requirement from spec so supervisor can never accidentally omit --pg19!
if (( PG19 == 0 )); then
  AUTO_PG=$(python3 - "$SPEC" "${SLICE_LABEL:-}" "$SLICE" <<'PYPG'
import re, sys, pathlib
spec = pathlib.Path(sys.argv[1]).read_text()
label = (sys.argv[2] or sys.argv[3]).strip()
m_letter = re.search(r'(?:Slice\s+|W\d+\.\d+)([a-z])\b', label, re.I)
letter = m_letter.group(1).lower() if m_letter else ""
# Check explicit slice-level PG19 Docker flag first (§5a / §2a / Slice a line)
if letter:
    for pat in [
        rf'###\s*§[25]{letter}\b[^\n]*PG19\s+Docker[^\n]*\b(true|false)\b',
        rf'\|\s*{letter}\s*\|[^\n]*PG19\s+Docker[^\n]*\b(true|false)\b',
    ]:
        m = re.search(pat, spec, re.I)
        if m:
            print("1" if m.group(1).lower() == "true" else "0")
            sys.exit(0)
# Fallback to top-level spec header
m_top = re.search(r'PG19\s+Docker[^\n]*\b(true|false)\b', spec[:1500], re.I)
print("1" if (m_top and m_top.group(1).lower() == "true") else "0")
PYPG
)
  if [[ "$AUTO_PG" == "1" ]]; then
    PG19=1
    echo "AUTO_PG19=1 (detected PG19 Docker: true in $SPEC for ${SLICE_LABEL:-$SLICE})"
  fi
fi

BASE_SHA=$(git -C "$REPO_DIR" rev-parse --short "$BASE_REF")
SDK_SHA=$(git -C "$SDK_DIR" rev-parse --short HEAD 2>/dev/null || echo "37b4b30")
WT="$STATE_DIR/worktrees/$SLICE"
BRANCH="pass2/$SLICE"
TARGET_DIR="$STATE_DIR/cargo-target-$SLOT"
PROMPT_FILE="$STATE_DIR/logs/${SLICE}-stage1-prompt.txt"
REPORT_FILE="$STATE_DIR/logs/${SLICE}-stage1.md"
STDOUT_FILE="$STATE_DIR/logs/${SLICE}-stage1-stdout.txt"
LOCK_FILE="$STATE_DIR/.slot-${SLOT}.lock"
PG19_MARK="$STATE_DIR/.slot-${SLOT}.pg19"
SHARED_BINS="$STATE_DIR/shared-bins"

# Format clippy -p flags from comma/space-separated crates list
CLIPPY_PKGS=""
EDITS_WASM=0
EDITS_PARSER=0
IFS=', ' read -r -a CRATE_ARR <<< "$CRATES"
for c in "${CRATE_ARR[@]}"; do
  [[ -n "$c" ]] || continue
  CLIPPY_PKGS+=" -p ${c}"
  [[ "$c" == "aifina-pack-ru-wasm" ]] && EDITS_WASM=1
  [[ "$c" == "aifina-parser-worker" ]] && EDITS_PARSER=1
done

# Compute content keys for shared prebuilt WASM & parser-worker artifacts
WASM_KEY=$(git -C "$REPO_DIR" rev-parse "${BASE_REF}:packs/ru/wasm" "${BASE_REF}:Cargo.lock" 2>/dev/null | sha256sum | cut -c1-12 || echo "")
PW_KEY=$(git -C "$REPO_DIR" rev-parse "${BASE_REF}:crates/aifina-parser-worker" "${BASE_REF}:crates/aifina-xml-xsd" "${BASE_REF}:Cargo.lock" 2>/dev/null | sha256sum | cut -c1-12 || echo "")
PREBUILT_WASM=""
PREBUILT_PARSER=""
if (( EDITS_WASM == 0 )) && [[ -n "$WASM_KEY" && -f "$SHARED_BINS/wasm-${WASM_KEY}.wasm" ]]; then
  PREBUILT_WASM="$SHARED_BINS/wasm-${WASM_KEY}.wasm"
fi
if (( EDITS_PARSER == 0 )) && [[ -n "$PW_KEY" && -x "$SHARED_BINS/parser-${PW_KEY}" ]]; then
  PREBUILT_PARSER="$SHARED_BINS/parser-${PW_KEY}"
fi

if (( DRY_RUN == 1 )); then
  cat <<SUMMARY
[DRY-RUN] run-slice.sh
  SLICE      : $SLICE (${SLICE_LABEL:-single})
  SLOT       : $SLOT ($TARGET_DIR, lock=$LOCK_FILE)
  WORKTREE   : $WT (branch=$BRANCH, base=$BASE_SHA, erp-sdk=$SDK_SHA)
  SPEC       : $SPEC
  CRATES     : $CRATES (clippy:$CLIPPY_PKGS)
  LINES      : ${DEBT_LINES:-none}
  PG19       : $PG19 | EFFORT: $EFFORT | MAX_LOC: $MAX_LOC
  PREBUILT   : wasm=${PREBUILT_WASM:-miss(key=${WASM_KEY:-?})} | parser=${PREBUILT_PARSER:-miss(key=${PW_KEY:-?})}
  PROMPT     : $PROMPT_FILE
  REPORT     : $REPORT_FILE
  STDOUT     : $STDOUT_FILE
SUMMARY
  exit 0
fi

# Acquire exclusive per-slot lock so two workers never collide on cargo-target-<slot>
exec 9>"$LOCK_FILE"
if ! flock -n 9; then
  echo "SLOT_BUSY: slot '$SLOT' ($LOCK_FILE) is held by another running worker" >&2
  exit 3
fi

# Track active PG19 slots & warn if >=2 sibling PG19 slots are already active (RAM/swap safety)
if (( PG19 == 1 )); then
  ACTIVE_PG=0
  for s in a b c; do
    [[ "$s" == "$SLOT" ]] && continue
    if [[ -f "$STATE_DIR/.slot-${s}.pg19" ]] && ! flock -n "$STATE_DIR/.slot-${s}.lock" true 2>/dev/null; then
      ACTIVE_PG=$((ACTIVE_PG + 1))
    fi
  done
  if (( ACTIVE_PG >= 2 )) && [[ "${ALLOW_3_PG19:-0}" != "1" ]]; then
    echo "WARN: ${ACTIVE_PG} sibling PG19 slots already active — 3 concurrent PG19 slots risk RAM/swap thrashing (prefer Slot C pure-domain)" >&2
  fi
  printf '%s\n' "$SLICE" > "$PG19_MARK"
else
  rm -f "$PG19_MARK"
fi
trap 'rm -f "$PG19_MARK"' EXIT

# Clean idle slot (removes dead .a staticlib, leaked incremental/, old test bins, stale dupes) & check disk
DISK_GUARD_SKIP_LOCK_CHECK=1 "$STATE_DIR/disk-guard.sh" --prune-slot "$SLOT"

# Load target-scoped lld/DEBUG=0/6-job cargo environment
# shellcheck source=/dev/null
source "$STATE_DIR/cargo-env.sh"
export CARGO_TARGET_DIR="$TARGET_DIR"
export AIFINA_SUPERVISOR_STATE_DIR="$STATE_DIR"

# Export shared prebuilt WASM/parser-worker when unchanged so workers skip multi-minute rebuilds
if [[ -n "$PREBUILT_WASM" ]]; then
  export AIFINA_RU_VAT_COMPONENT="$PREBUILT_WASM"
  mkdir -p "$TARGET_DIR/wasm32-wasip2/release"
  if [[ ! -f "$TARGET_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm" ]]; then
    cp -f "$PREBUILT_WASM" "$TARGET_DIR/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm" 2>/dev/null || true
  fi
else
  unset AIFINA_RU_VAT_COMPONENT 2>/dev/null || true
fi
if [[ -n "$PREBUILT_PARSER" ]]; then
  export AIFINA_PARSER_WORKER_BIN="$PREBUILT_PARSER"
else
  unset AIFINA_PARSER_WORKER_BIN 2>/dev/null || true
fi

# Create fresh worktree from BASE_SHA
git -C "$REPO_DIR" worktree remove --force "$WT" 2>/dev/null || true
git -C "$REPO_DIR" branch -D "$BRANCH" 2>/dev/null || true
git -C "$REPO_DIR" worktree add -b "$BRANCH" "$WT" "$BASE_SHA"

# Generate prompt via Python (zero shell interpolation / zero accidental backtick execution!)
python3 - "$PROMPT_FILE" \
  "$SLICE" "${SLICE_LABEL:-$SLICE}" "$DEBT_LINES" "$CRATES" "$CLIPPY_PKGS" \
  "$WT" "$TARGET_DIR" "$SPEC" "$EFFORT" "$PG19" "$MAX_LOC" "$BASE_SHA" "$SDK_SHA" \
  "$BRANCH" "$REPORT_FILE" "$EXTRA_NOTE" "$PREBUILT_WASM" "$PREBUILT_PARSER" <<'PY'
import sys
(
    prompt_file, slice_id, slice_label, lines, crates, clippy_pkgs,
    wt, target_dir, spec, effort, pg19_s, max_loc, base_sha, sdk_sha,
    branch, report_file, extra_note, prebuilt_wasm, prebuilt_parser
) = sys.argv[1:20]
pg19 = pg19_s == "1"
pg19_rule = (
    "2. Use ONE `OnceLock<Result<TestPg19, String>>` container per test binary (never spawn per-test containers).\n"
    if pg19
    else "2. Pure-domain / no-Docker slice: do NOT start Docker or TestPg19 containers.\n"
)
prebuilt_notes = []
if prebuilt_wasm:
    prebuilt_notes.append(f"`AIFINA_RU_VAT_COMPONENT={prebuilt_wasm}` is ALREADY prebuilt for HEAD `{base_sha}` — do NOT run `cargo build -p aifina-pack-ru-wasm --target wasm32-wasip2` unless you edit `packs/ru/wasm`.")
if prebuilt_parser:
    prebuilt_notes.append(f"`AIFINA_PARSER_WORKER_BIN={prebuilt_parser}` is ALREADY prebuilt for HEAD `{base_sha}` — do NOT rebuild `aifina-parser-worker` unless you edit it.")
prebuilt_block = ("\nPREBUILT SHARED ARTIFACTS:\n- " + "\n- ".join(prebuilt_notes) + "\n") if prebuilt_notes else ""
extra_block = f"\nADDITIONAL CONTEXT:\n{extra_note}\n" if extra_note.strip() else ""

prompt = f"""You are the Stage 1 Executor (codex/gpt-6.3-astra {effort}, follow .agents/skills/aifina-rust-executor/SKILL.md) for Card {slice_id} ({slice_label}; TECH_DEBT lines: {lines or 'see spec'}; crates: {crates}; PG19 Docker: {'true' if pg19 else 'false'}) in AiFina 2.0 PASS-2 (DEEP_HARDEN).
Worktree (YOUR ONLY WORKING DIRECTORY): {wt}
Dedicated CARGO_TARGET_DIR: {target_dir} (warm slot with DEBUG=0, CARGO_INCREMENTAL=0, CARGO_BUILD_JOBS=6, and target-scoped x86_64 lld inherited — NEVER override RUSTFLAGS or CARGO_TARGET_DIR; wasm32-wasip2 builds natively without linker hacks).
Spec Brief: {spec} (implement ONLY {slice_label}).
FRESHNESS DELTA: Main HEAD is {base_sha}; ../packages/erp-sdk is aligned to main ({sdk_sha}) — ignore any stale 04439734 pin or legacy crates/aifina-rs/ paths in the spec; verify live paths and symbols against HEAD and architecture/generated/ast-facts.json first.
{prebuilt_block}{extra_block}
FAST-LOOP & R1-APPROVED PROTOCOL (MANDATORY):
1. Read {spec} thoroughly and implement ONLY {slice_label} ({lines or 'scoped items'}) in crates: {crates}. Do NOT dump full `plan/00-ARCHITECTURE-OVERRIDE.md` or `09-clean*` docs (they are summarized in AGENTS.md); inspect only the exact symbols/files needed for {slice_label}.
{pg19_rule}3. NO circular .clone() / round-trip assertions — use independent literal EXPECT tables and exact HTTP / RFC-9457 / SQLSTATE error-code assertions on production entrypoints.
4. Put new PASS-2 test suites in dedicated `tests/<clean_domain_name>.rs` files (each file <= 480 LOC).
5. **FAST EDIT-TEST DISCIPLINE (CRITICAL FOR SPEED):**
   - Run cargo commands directly in the foreground (NEVER background `cargo ... &` with `sleep`/`tail` polling loops).
   - During edit/debug iteration, use ONLY `cargo check -p <crate> --lib --test <your_test>` and run fast unit/SQLite checks BEFORE launching slow PG19 Docker tests.
   - NEVER run `cargo clippy --all-targets` repeatedly during iteration (workspace crates have 90+ integration test binaries!); save `cargo clippy{clippy_pkgs} --all-targets -- -D warnings` for ONE final pre-commit gate pass after your tests pass.
   - NEVER mount in-RAM `tmpfs` or `/dev/shm` for multi-million-row PG19 fixtures (keep data disk-backed within your 7–9 GiB cgroup).
   - Run ONLY your targeted test binaries (e.g. `cargo test -p <crate> --test <name>`) — never compile or run unrelated integration tests.
6. Follow all AGENTS.md L0 laws (0 float/f64 for money, Prefixed ULID, RFC 8785 JCS, 0 country/product tokens in core crates, 0 mutation tests, clean domain naming without phase/round prefixes, every touched non-legacy file <= 480 LOC, total added Rust LOC <= {max_loc} vs {base_sha}, `#[expect(..., reason = "...")]` instead of new `#[allow(...)]`).
7. Perform a strict pre-commit self-review of `git diff` against EVERY {slice_label} §6-PASS2 acceptance item in {spec}.
8. Run the scoped final gate ONCE on the final tree:
   - `tools/bin/check-clean-core.sh`
   - `cargo fmt --all -- --check`
   - `cargo clippy{clippy_pkgs} --all-targets -- -D warnings`
   - If you edited `crates/aifina-client-bridge/Cargo.toml`, verify every `[[test]]` stanza calling `test-hooks` declares `required-features = ["test-hooks"]` so default-feature `--all-targets` passes.
   - If you modified `aifina-schema-gen`, `aifina-store-pg`, or `aifina-store-sqlite` (tables, migrations, triggers, CDC), run `cargo test -p <touched_schema_or_store_crates> --lib` (takes 2–4s; catches `MIGRATION_TABLE_DAG` & SQLite incremental CDC upgrade gaps before Stage 2!)
   - Targeted `cargo test` for all new/touched tests (must pass with exit 0!)
9. Commit clean changes on branch `{branch}` (do NOT edit TECH_DEBT.md — supervisor closes it on merge via merge-slice.sh).
10. Write a detailed execution report to {report_file}.
11. Return ONLY <= 8 lines to stdout:
    STATUS, CANDIDATE_SHA, GATE_EXIT, BLOCKERS, MAJORS, REPORT_PATH, NEXT.
"""

with open(prompt_file, "w", encoding="utf-8") as fh:
    fh.write(prompt)
PY

echo "▶ [$SLICE] START · slot=$SLOT · exec=gpt-6.3-astra($EFFORT) · pg19=$PG19 · base=$BASE_SHA"
set +e
systemd-run --user --scope -p MemoryHigh=7G -p MemoryMax=9G \
  nice -n 15 ionice -c 3 codex exec --skip-git-repo-check --ephemeral \
  -C "$WT" --dangerously-bypass-approvals-and-sandbox \
  -m gpt-6.3-astra -c "model_reasoning_effort=\"${EFFORT}\"" \
  - < "$PROMPT_FILE" > "$STDOUT_FILE" 2>&1
RC=$?
set -e
if grep -Fq "flagged for possible cybersecurity risk" "$STDOUT_FILE" 2>/dev/null; then
  echo "■ [$SLICE] STAGE1_EXIT=$RC · REASON=CODEX_CYBER_FILTER · ACTION=FALLBACK_TO_NEON_HIGH · report=$REPORT_FILE · stdout=$STDOUT_FILE"
else
  echo "■ [$SLICE] STAGE1_EXIT=$RC · report=$REPORT_FILE · stdout=$STDOUT_FILE"
fi
exit "$RC"

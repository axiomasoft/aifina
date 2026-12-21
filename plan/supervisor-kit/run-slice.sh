#!/usr/bin/env bash
# AiFina Standardized Stage 1 Launcher (`run-slice.sh`) — PASS-2 & Wave 1 Multi-Repo/Multi-Stack
# Hardened against A01 (arg slicing), A07 (Neon CWD & SLICE_BASE), A08 (FlexCRM content-hash),
# A09 (R2 worktree preservation), A10 (meta receipt for commit/cross-family binding),
# A11 (atomic PG19 pool lock + --own-slot disk guard), B02 (--docker-build vs --pg19), B07 (timeouts).
#
# Usage:
#   run-slice.sh --slice W1-M1a-aifina --slot c --spec plan/product-launch/wave1/W1-M1.md \
#     [--repo /home/vostrikov/projects/aifina] [--mode wave1|pass2] [--round 1|2] \
#     [--stack rust|php|vue|flutter|polyglot|infra] \
#     [--executor helium-high|helium-medium|helium-xhigh|astra-high|astra-medium|neon-high|neon-medium] \
#     [--crates "aifina-core,aifina-server"] [--lines "L263,L264"] \
#     [--slice-label "Slice a"] [--job-scope "W1-M1a-aifina"] [--effort high|medium] \
#     [--pg19] [--docker-build] [--max-loc 1800] [--base HEAD] [--timeout 5400] \
#     [--scout <file>] [--extra-note "..."] [--force-fresh] [--allow-helium-xhigh] [--allow-r3-recovery] \
#     [--render-only] [--dry-run]
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}"
AIFINA_MAIN_DIR="${AIFINA_REPO_DIR:-$PROJECTS_ROOT/aifina}"
FLEX_DIR="${AIFINA_FLEXCRM_DIR:-$PROJECTS_ROOT/flexcrm}"
REPO_DIR="$AIFINA_MAIN_DIR"
SPEC_ROOT="${AIFINA_SPEC_ROOT:-$AIFINA_MAIN_DIR}"
SDK_DIR="${AIFINA_SDK_DIR:-$PROJECTS_ROOT/packages/erp-sdk}"
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"

SLICE=""
SLOT=""
SPEC=""
CRATES=""
DEBT_LINES=""
SLICE_LABEL=""
JOB_SCOPE=""
EFFORT="high"
EXECUTOR=""
MODE="pass2"
STACK="rust"
ROUND="1"
PG19=0
DOCKER_BUILD=0
MAX_LOC="1800"
BASE_REF="HEAD"
TIMEOUT_SEC="5400"
SCOUT_FILE=""
EXTRA_NOTE=""
FORCE_FRESH=0
ALLOW_HELIUM_XHIGH=0
ALLOW_R3=0
RENDER_ONLY=0
DRY_RUN=0

usage() {
  sed -n '2,18p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --slice) SLICE="$2"; shift 2 ;;
    --slot) SLOT="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --repo) REPO_DIR="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --round) ROUND="$2"; shift 2 ;;
    --stack) STACK="$2"; shift 2 ;;
    --executor) EXECUTOR="$2"; shift 2 ;;
    --crates) CRATES="$2"; shift 2 ;;
    --lines) DEBT_LINES="$2"; shift 2 ;;
    --slice-label) SLICE_LABEL="$2"; shift 2 ;;
    --job-scope) JOB_SCOPE="$2"; shift 2 ;;
    --effort) EFFORT="$2"; shift 2 ;;
    --pg19) PG19=1; shift ;;
    --docker-build) DOCKER_BUILD=1; shift ;;
    --max-loc) MAX_LOC="$2"; shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    --timeout) TIMEOUT_SEC="$2"; shift 2 ;;
    --scout) SCOUT_FILE="$2"; shift 2 ;;
    --extra-note) EXTRA_NOTE="$2"; shift 2 ;;
    --force-fresh) FORCE_FRESH=1; shift ;;
    --allow-helium-xhigh) ALLOW_HELIUM_XHIGH=1; shift ;;
    --allow-r3-recovery) ALLOW_R3=1; shift ;;
    --render-only) RENDER_ONLY=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage ;;
    *) echo "Unknown arg: $1" >&2; usage ;;
  esac
done

[[ -n "$SLICE" && -n "$SLOT" && -n "$SPEC" ]] || usage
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
  *) echo "Invalid --stack '$STACK' (expected rust|php|vue|flutter|polyglot|infra)" >&2; exit 2 ;;
esac
case "$EFFORT" in
  low|medium|high|xhigh) ;;
  *) echo "Invalid --effort '$EFFORT' (expected low|medium|high|xhigh)" >&2; exit 2 ;;
esac
if ! [[ "$ROUND" =~ ^[0-9]+$ ]] || (( ROUND < 1 )); then
  echo "Invalid --round '$ROUND'" >&2; exit 2
fi
if (( ROUND > 2 )) && (( ALLOW_R3 == 0 )); then
  echo "MAX_ROUNDS_EXCEEDED: round=$ROUND > 2 (requires explicit --allow-r3-recovery after RCA)" >&2
  exit 2
fi

if [[ -z "$EXECUTOR" ]]; then
  if [[ "$MODE" == "wave1" ]]; then
    EXECUTOR="astra-${EFFORT}"
  else
    EXECUTOR="helium-${EFFORT}"
  fi
fi
case "$EXECUTOR" in
  helium-medium|helium-high|astra-medium|astra-high|neon-medium|neon-high) ;;
  helium-xhigh)
    if (( ALLOW_HELIUM_XHIGH == 0 )); then
      echo "EXECUTOR_FORBIDDEN: helium-xhigh requires an explicit --allow-helium-xhigh after the three-slice canary gate." >&2
      exit 2
    fi
    ;;
  neon-xhigh)
    if (( ALLOW_R3 == 0 || ROUND < 3 )); then
      echo "EXECUTOR_FORBIDDEN: neon-xhigh is reserved strictly for R3 RCA Recovery (--round 3 --allow-r3-recovery)." >&2
      exit 2
    fi
    ;;
  hydrogen-*|*hydrogen*)
    echo "EXECUTOR_FORBIDDEN: Hydrogen is reserved for Stage 0 scouts. Use helium-{medium,high} for ordinary Stage 1 work or neon-{medium,high} for critical work." >&2
    exit 2
    ;;
  *) echo "Invalid --executor '$EXECUTOR'" >&2; exit 2 ;;
esac

if [[ -z "$CRATES" ]]; then
  if [[ "$STACK" == "rust" && "$MODE" == "pass2" ]]; then
    echo "Missing --crates for PASS-2 Rust slice" >&2
    usage
  fi
  CRATES="none"
fi

# Hard D6-2 guard: NEVER allow Stage 1 to target flexcrm
REPO_REAL=$(realpath -m "$REPO_DIR")
FLEX_REAL=$(realpath -m "$FLEX_DIR")
AIFINA_MAIN_REAL=$(realpath -m "$AIFINA_MAIN_DIR")
if [[ "$REPO_REAL" == "$FLEX_REAL"* || "$(basename -- "$REPO_REAL")" == "flexcrm" ]]; then
  echo "HARD_STOP_D6_2: $REPO_REAL (flexcrm) is strictly READ-ONLY during Wave 1!" >&2
  exit 4
fi
if [[ ! -e "$REPO_REAL/.git" ]]; then
  echo "REPO_NOT_GIT: '$REPO_REAL' is not an initialized git repo (run preflight repo bootstrap first)" >&2
  exit 1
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

# Auto-detect PG19 Docker & Docker-Build requirements from spec table/headings (supports W6.7a, W1-M2c, W1-M2c-aifina)
AUTO_FLAGS=$(python3 - "$SPEC" "${SLICE_LABEL:-}" "$SLICE" <<'PYPG'
import re, sys, pathlib
spec = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace")
label = (sys.argv[2] or sys.argv[3]).strip()
slice_id = sys.argv[3].strip()
m_letter = re.search(r'(?:Slice\s+|W\d+[.\-]M?\d+)([a-z])(?:\b|-)', label, re.I)
letter = m_letter.group(1).lower() if m_letter else ""
m_logical = re.search(r'(W\d+[.\-]M?\d+[a-z])', label, re.I)
logical = m_logical.group(1).lower() if m_logical else ""
job_suffix = ""
if "-" in slice_id and logical and slice_id.lower().startswith(logical + "-"):
    job_suffix = slice_id.lower()[len(logical) + 1:]

pg19_val = None
dbuild_val = None

# 1. Exact column parsing from Slice Manifest markdown table (prevents greedy capture of DBuild column!)
lines = spec.splitlines()
for idx, line in enumerate(lines):
    if "|" in line and re.search(r'\|\s*PG19\s*\|', line, re.I):
        headers = [c.strip().lower() for c in line.strip().strip("|").split("|")]
        try:
            pg_col = headers.index("pg19")
        except ValueError:
            continue
        db_col = headers.index("dbuild") if "dbuild" in headers else None
        for rline in lines[idx + 2:]:
            if "|" not in rline or not rline.strip().startswith("|"):
                break
            cols = [c.strip() for c in rline.strip().strip("|").split("|")]
            if len(cols) <= pg_col:
                continue
            row_key = cols[0].strip("` ").lower()
            if (logical and row_key == logical) or (letter and row_key == letter):
                m_pg = re.search(r'\b(true|false)\b', cols[pg_col], re.I)
                if m_pg:
                    pg19_val = "1" if m_pg.group(1).lower() == "true" else "0"
                if db_col is not None and len(cols) > db_col:
                    cell = cols[db_col].lower()
                    if "true" in cell:
                        m_scope = re.search(r'\(([^)]+)\)', cell)
                        if m_scope and job_suffix:
                            dbuild_val = "1" if job_suffix in m_scope.group(1) else "0"
                        else:
                            dbuild_val = "1"
                    elif "false" in cell:
                        dbuild_val = "0"
                break
        if pg19_val is not None:
            break

# 2. Fallback: non-greedy heading match immediately after PG19[:=]
if pg19_val is None and letter:
    m_hdr = re.search(rf'###\s*§[256]{letter}\b[^\n]*PG19(?:\s+Docker)?\s*[:=]\s*(true|false)\b', spec, re.I)
    if m_hdr:
        pg19_val = "1" if m_hdr.group(1).lower() == "true" else "0"

# 3. Legacy PASS-2 top header fallback
if pg19_val is None:
    m_top = re.search(r'PG19\s+Docker\s*[:=]\s*(true|false)\b', spec[:1500], re.I)
    pg19_val = "1" if (m_top and m_top.group(1).lower() == "true") else "0"

print(f"{pg19_val} {dbuild_val or '0'}")
PYPG
)
read -r AUTO_PG AUTO_DBLD <<< "$AUTO_FLAGS"
if (( PG19 == 0 )) && [[ "$AUTO_PG" == "1" ]]; then
  PG19=1
fi
if (( DOCKER_BUILD == 0 )) && [[ "$AUTO_DBLD" == "1" ]]; then
  DOCKER_BUILD=1
fi

# In Wave 1, Slot c is strictly reserved for PG19=false slices (A11 — enforced even in --dry-run!)
if [[ "$MODE" == "wave1" && "$PG19" == "1" && "$SLOT" == "c" && "$RENDER_ONLY" == "0" ]]; then
  echo "PG19_SLOT_FORBIDDEN: slot 'c' is reserved for PG19=false slices in Wave 1 (use slot a or b for PG19=true)" >&2
  exit 2
fi

if [[ -z "$SCOUT_FILE" && -r "$STATE_DIR/logs/${SLICE}-scout.md" ]]; then
  SCOUT_FILE="$STATE_DIR/logs/${SLICE}-scout.md"
fi

BASE_SHA_FULL=$(git -C "$REPO_REAL" rev-parse "$BASE_REF")
BASE_SHA_SHORT="${BASE_SHA_FULL:0:12}"
SDK_SHA=$(git -C "$SDK_DIR" rev-parse --short HEAD 2>/dev/null || echo "unknown")
SPEC_SHA256=$(sha256sum "$SPEC" | cut -d' ' -f1)
WT="$STATE_DIR/worktrees/$SLICE"
BRANCH="${MODE}/${SLICE}"
TARGET_DIR="$STATE_DIR/cargo-target-$SLOT"
REPORT_SUFFIX=""
(( ROUND > 1 )) && REPORT_SUFFIX="-r${ROUND}"
PROMPT_FILE="$STATE_DIR/logs/${SLICE}-stage1${REPORT_SUFFIX}-prompt.txt"
REPORT_FILE="$STATE_DIR/logs/${SLICE}-stage1${REPORT_SUFFIX}.md"
STDOUT_FILE="$STATE_DIR/logs/${SLICE}-stage1${REPORT_SUFFIX}-stdout.txt"
META_FILE="$STATE_DIR/logs/${SLICE}-r${ROUND}-meta.json"
PREV_S2_FILE=""
if (( ROUND > 1 )); then
  PREV_ROUND=$((ROUND - 1))
  PREV_S2_FILE="$STATE_DIR/logs/${SLICE}-stage2-r${PREV_ROUND}.md"
fi
LOCK_FILE="$STATE_DIR/.slot-${SLOT}.lock"
PG19_POOL_LOCK="$STATE_DIR/.pg19-pool.lock"
PG19_MARK="$STATE_DIR/.slot-${SLOT}.pg19"
SHARED_BINS="$STATE_DIR/shared-bins"

# Enable Rust build env if stack is rust/polyglot OR explicit --crates provided (A07: mixed M4b!)
USES_RUST=0
if [[ "$STACK" == "rust" || "$STACK" == "polyglot" || "$CRATES" != "none" ]]; then
  USES_RUST=1
fi
IS_AIFINA_REPO=0
if [[ "$REPO_REAL" == "$AIFINA_MAIN_REAL" || "$(basename -- "$REPO_REAL")" == "aifina" ]]; then
  IS_AIFINA_REPO=1
fi

CLIPPY_PKGS=""
EDITS_WASM=0
EDITS_PARSER=0
if [[ "$CRATES" != "none" ]]; then
  IFS=', ' read -r -a CRATE_ARR <<< "$CRATES"
  for c in "${CRATE_ARR[@]}"; do
    [[ -n "$c" ]] || continue
    CLIPPY_PKGS+=" -p ${c}"
    [[ "$c" == "aifina-pack-ru-wasm" ]] && EDITS_WASM=1
    [[ "$c" == "aifina-parser-worker" ]] && EDITS_PARSER=1
  done
fi

PREBUILT_WASM=""
PREBUILT_PARSER=""
if (( USES_RUST == 1 && IS_AIFINA_REPO == 1 )); then
  WASM_KEY=$(git -C "$REPO_REAL" rev-parse "${BASE_REF}:packs/ru/wasm" "${BASE_REF}:Cargo.lock" 2>/dev/null | sha256sum | cut -c1-12 || echo "")
  PW_KEY=$(git -C "$REPO_REAL" rev-parse "${BASE_REF}:crates/aifina-parser-worker" "${BASE_REF}:crates/aifina-xml-xsd" "${BASE_REF}:Cargo.lock" 2>/dev/null | sha256sum | cut -c1-12 || echo "")
  if (( EDITS_WASM == 0 )) && [[ -n "$WASM_KEY" && -f "$SHARED_BINS/wasm-${WASM_KEY}.wasm" ]]; then
    PREBUILT_WASM="$SHARED_BINS/wasm-${WASM_KEY}.wasm"
  fi
  if (( EDITS_PARSER == 0 )) && [[ -n "$PW_KEY" && -x "$SHARED_BINS/parser-${PW_KEY}" ]]; then
    PREBUILT_PARSER="$SHARED_BINS/parser-${PW_KEY}"
  fi
fi

# Render prompt first into temp file (so BOTH --render-only and live runs exercise the exact same code path — fixes A01!)
PROMPT_TMP=$(mktemp)
trap 'rm -f "$PROMPT_TMP"' EXIT

python3 - "$PROMPT_TMP" \
  "$SLICE" "${SLICE_LABEL:-$SLICE}" "${JOB_SCOPE:-$SLICE}" "$MODE" "$STACK" "$ROUND" "$EXECUTOR" \
  "$DEBT_LINES" "$CRATES" "$CLIPPY_PKGS" "$REPO_REAL" "$WT" "$TARGET_DIR" "$SPEC" \
  "$PG19" "$DOCKER_BUILD" "$MAX_LOC" "$BASE_SHA_FULL" "$SDK_SHA" \
  "$BRANCH" "$REPORT_FILE" "$SCOUT_FILE" "$PREV_S2_FILE" "$EXTRA_NOTE" \
  "$PREBUILT_WASM" "$PREBUILT_PARSER" <<'PY'
import sys

args = sys.argv[1:]
assert len(args) == 27, f"run-slice prompt generator expected 27 args, got {len(args)}"
(
    prompt_file, slice_id, slice_label, job_scope, mode, stack, round_s, executor,
    lines, crates, clippy_pkgs, repo_real, wt, target_dir, spec,
    pg19_s, docker_build_s, max_loc, base_sha, sdk_sha,
    branch, report_file, scout_file, prev_s2_file, extra_note,
    prebuilt_wasm, prebuilt_parser
) = args

pg19 = pg19_s == "1"
docker_build = docker_build_s == "1"
rnd = int(round_s)

if pg19:
    pg19_rule = (
        "2. PG19 Docker (`requires_pg19=true`): use ONE `OnceLock<Result<TestPg19, String>>` "
        "(or single shared PG19 container, PG 19 — NEVER PG 16!) per test binary; NEVER mount in-RAM `tmpfs`/`/dev/shm` for large fixtures.\n"
    )
elif docker_build:
    pg19_rule = (
        "2. `requires_pg19=false`, `requires_docker_build=true`: do NOT start PG19 database containers, "
        "but OCI `docker build` / container smoke checks specified in §5 ARE permitted.\n"
    )
else:
    pg19_rule = "2. No-Docker slice (`requires_pg19=false`, `requires_docker_build=false`): do NOT start Docker or TestPg19 containers.\n"

clippy_cmd = (
    f"`cargo clippy{clippy_pkgs} --all-targets -- -D warnings`"
    if clippy_pkgs.strip()
    else "the exact scoped `cargo clippy -p <crates> --all-targets -- -D warnings` command from §5 (NEVER run workspace-wide clippy on a single slice)"
)

stack_gates = {
    "rust": (
        f"- During iteration: foreground `cargo check -p <crate> --lib --test <your_test>` + fast unit/SQLite tests FIRST.\n"
        f"- STRICT 1-SHOT GATE RULE: NEVER run `card-gate.sh` or `clippy --all-targets` inside your edit/debug loop (iterate ONLY with `cargo check -p <crate> --tests` and single `-- <test_name>`). Before committing, you MUST achieve a final GATE_EXIT=0 on the EXACT §5 gate command for `{job_scope}` ONCE before commit (including `tools/bin/card-gate.sh` / {clippy_cmd}, `cargo fmt --all -- --check`, and `cargo test -p <schema_or_store> --lib` if schema/store touched).\n"
        f"- `SLICE_BASE` is exported as `{base_sha}` and `AIFINA_REPO_DIR` is exported as `{wt}`."
    ),
    "php": (
        "- PHP 8.4–8.6 `declare(strict_types=1)`, 0 float for money (`string` minor units + bcmath/GMP), 0 Laravel in `*-core`/`*-oidc`/`paritone-php` (`composer why illuminate/*` = 0 under `conflict: { \"laravel/framework\": \"*\" }`).\n"
        "- Execute the EXACT §5 gate command for `{job_scope}` (`composer validate --strict`, `phpstan`, `phpunit`/Pest, PG19 check if applicable)."
    ),
    "vue": (
        "- Vue 3.5 + TypeScript 5.9 (`strict`, `noUncheckedIndexedAccess`, 0 `any`, 0 `number` for money), ESLint ban on Nuxt UI `UTable`, `0 B` `@tanstack/vue-table@8` in bundle, `fetch(..., {keepalive:true})` instead of `sendBeacon` for CSRF-protected mutations.\n"
        "- Execute the EXACT §5 gate command for `{job_scope}` (`typecheck`, `lint`, `test`, `build`, bundle check)."
    ),
    "flutter": (
        "- Flutter >=3.50.3 / Dart ^3.14.0, `0%` `material_ui`/`cupertino_ui` in `dart pub deps --json`, `naked_ui` strictly private inside `aifina_ui/lib/src/primitives/`, 0 `double` for money, build `libaifina_client_bridge` (`AIFINA_NATIVE_BRIDGE_LIB`) when contract tests run.\n"
        "- Execute the EXACT §5 gate command for `{job_scope}` (`flutter analyze --fatal-infos --fatal-warnings && flutter test`, plus Rust gate if crates touched)."
    ),
    "polyglot": (
        "- Cross-language PHP + Rust slice: run the EXACT §5 gate command for `{job_scope}` covering BOTH PHP (`phpstan`/`phpunit`/ZeroLaravelGate) AND Rust (`cargo fmt --check`, 1-shot scoped `clippy`, targeted `cargo test`) + `paritone` conformance."
    ),
    "infra": (
        "- Infra/CI/Packaging slice: verify shell syntax (`bash -n`), Containerfile/YAML lint, exact §5 smoke checks, and 0 relative `../` paths in Git/Docker."
    ),
}

prebuilt_notes = []
if prebuilt_wasm:
    prebuilt_notes.append(f"`AIFINA_RU_VAT_COMPONENT={prebuilt_wasm}` is ALREADY prebuilt — do NOT rebuild `packs/ru/wasm` unless you edit it.")
if prebuilt_parser:
    prebuilt_notes.append(f"`AIFINA_PARSER_WORKER_BIN={prebuilt_parser}` is ALREADY prebuilt — do NOT rebuild `aifina-parser-worker` unless you edit it.")
prebuilt_block = ("\nPREBUILT SHARED ARTIFACTS:\n- " + "\n- ".join(prebuilt_notes) + "\n") if prebuilt_notes else ""
scout_block = f"\nSTAGE 0 SCOUT BRIEF (READ FIRST): `{scout_file}`\n" if scout_file else ""
r2_block = (
    f"\nROUND {rnd} DELTA-FIX MODE (PRESERVED WORKTREE):\n"
    f"- Your R{rnd-1} commit is ALREADY present at HEAD of `{wt}` — do NOT reset or discard working changes.\n"
    f"- Read previous Stage 2 review report `{prev_s2_file}` and fix EVERY BLOCKER/MAJOR at the root invariant level (add regression tests for the full defect class, not a narrow counterexample patch).\n"
    if rnd >= 2
    else ""
)
extra_block = f"\nADDITIONAL CONTEXT:\n{extra_note}\n" if extra_note.strip() else ""

checklist_label = "§6-PASS2" if mode == "pass2" else f"§6 ({slice_label}, job={job_scope})"
debt_rule = (
    "do NOT edit TECH_DEBT.md — supervisor closes it on merge via merge-slice.sh"
    if mode == "pass2"
    else "NEVER touch `flexcrm`; NEVER expand scope into `DEFERRED_TO_SLICE(...)` or `OUT_OF_SCOPE_W2` items"
)

prompt = f"""You are the Stage 1 Executor ({executor}) for job `{job_scope}` (logical slice `{slice_id}` / `{slice_label}`; round={rnd}; mode={mode}; stack={stack}; crates={crates}; PG19={pg19}; docker_build={docker_build}).
Repository: `{repo_real}` (BASE_SHA: `{base_sha}`; erp-sdk: `{sdk_sha}`).
Worktree (YOUR ONLY WORKING DIRECTORY — CWD & `AIFINA_REPO_DIR` are ALREADY set here): `{wt}`
Dedicated `CARGO_TARGET_DIR` (if Rust): `{target_dir}` (warm slot with `DEBUG=0`, `CARGO_INCREMENTAL=0`, target-scoped x86_64 `lld` — NEVER override `RUSTFLAGS` or `CARGO_TARGET_DIR`).
Spec Card: `{spec}` (implement ONLY `{slice_label}` / job `{job_scope}`).{scout_block}{r2_block}{prebuilt_block}{extra_block}
FAST-LOOP & R1-APPROVED PROTOCOL (MANDATORY):
1. Read ONLY the `{slice_label}` sections (`Slice Manifest`, `Reuse Manifest`, `§1`, `§2<x>`, `§3<x>`, `§5<x>`, `{checklist_label}`) in `{spec}` (and `{scout_file}` if provided). Follow `.agents/skills/aifina-rust-executor/SKILL.md` for Rust slices.
{pg19_rule}3. NO circular `.clone()` / round-trip assertions — use independent literal `EXPECT` tables and exact HTTP / RFC-9457 / SQLSTATE error-code assertions through production entrypoints.
4. Put new test suites in dedicated clean-domain test files (NO phase/round/wave prefixes like `p27_`/`r2_`/`w1_`/`wave1_`; every new/touched non-legacy file <= 480 LOC; added LOC within budget <= {max_loc} vs `SLICE_BASE={base_sha}`).
5. STACK-SCOPED FAST LOOP & SINGLE SOURCE OF TRUTH GATE (`§5` for `{job_scope}`):
{stack_gates[stack]}
   - Run commands strictly in foreground (NEVER background `&` + `sleep`/`tail` polling loops).
6. Obey ALL `AGENTS.md` L0 laws: 0 float/`number`/`double` for money (`WireMoney {{"minor":"...","currency":"..."}}`), Prefixed ULID per `identifier-registry.v1` (`ten_` for `.axlic.accountId`, `acc_` for GL accounts), RFC 8785 JCS (`serde_json_canonicalizer`, 0 `serde_jcs`), 0 country/product tokens (`flexcrm`/`airesto`/`agelto`) in core crates, **0 mutation tests**, `#[expect(..., reason = "...")]` over new `#[allow(...)]`.
7. ZERO-STUB SLICE BOUNDARY: never leave `todo!()`/`unimplemented!()`/`InMemory` stubs in production constructors. If you legitimately need an extra file inside `{repo_real}` (outside `Forbidden D6-2`), list it in `WRITE_SET_EXPANSION` in your report.
8. Pre-commit self-review: check `git diff` against EVERY numbered item in `{checklist_label}` of `{spec}`.
9. Commit clean changes on branch `{branch}` ({debt_rule}). Ensure `git status --porcelain` is empty before finishing.
10. Write detailed execution report to `{report_file}` (including exact `§5` command + exit code).
11. Return ONLY <= 8 lines to stdout: STATUS, CANDIDATE_SHA, GATE_EXIT, BLOCKERS, MAJORS, REPORT_PATH, NEXT.
"""

with open(prompt_file, "w", encoding="utf-8") as fh:
    fh.write(prompt)
PY

if (( RENDER_ONLY == 1 )); then
  cat "$PROMPT_TMP"
  exit 0
fi

if (( DRY_RUN == 1 )); then
  cat <<SUMMARY
[DRY-RUN] run-slice.sh
  JOB/SLICE  : $SLICE (${SLICE_LABEL:-single}, scope=${JOB_SCOPE:-$SLICE}) · ROUND=$ROUND · MODE=$MODE · STACK=$STACK
  EXECUTOR   : $EXECUTOR (timeout=${TIMEOUT_SEC}s)
  SLOT       : $SLOT ($TARGET_DIR, uses_rust=$USES_RUST)
  REPO       : $REPO_REAL (base=$BASE_SHA_SHORT, erp-sdk=$SDK_SHA)
  WORKTREE   : $WT (branch=$BRANCH)
  SPEC       : $SPEC (sha256=${SPEC_SHA256:0:12})
  SCOUT      : ${SCOUT_FILE:-none} | PREV_S2: ${PREV_S2_FILE:-none}
  CRATES     : $CRATES (clippy:${CLIPPY_PKGS:- none})
  PG19/DBLD  : pg19=$PG19 | docker_build=$DOCKER_BUILD | MAX_LOC: $MAX_LOC
  PROMPT     : $PROMPT_FILE (validated 27/27 args)
  REPORT     : $REPORT_FILE
SUMMARY
  exit 0
fi

# Verify FlexCRM baseline BEFORE execution in wave1 mode (A08)
FLEX_TOOL="${STATE_DIR}/flexcrm-fingerprint.sh"
[[ -x "$FLEX_TOOL" ]] || FLEX_TOOL="$SCRIPT_DIR/flexcrm-fingerprint.sh"
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

mkdir -p "$STATE_DIR/logs" "$STATE_DIR/worktrees"

# Acquire exclusive per-slot lock so two workers never collide on cargo-target-<slot>
exec 9>"$LOCK_FILE"
if ! flock -n 9; then
  echo "SLOT_BUSY: slot '$SLOT' ($LOCK_FILE) is held by another running worker" >&2
  exit 3
fi

# Atomic PG19 pool reservation (A11: <= 2 concurrent PG19 slots on 31 GiB host!)
if (( PG19 == 1 )); then
  (
    exec 7>"$PG19_POOL_LOCK"
    flock -x 7
    ACTIVE_PG=0
    for s in a b c; do
      [[ "$s" == "$SLOT" ]] && continue
      if [[ -f "$STATE_DIR/.slot-${s}.pg19" ]] && ! flock -n "$STATE_DIR/.slot-${s}.lock" true 2>/dev/null; then
        ACTIVE_PG=$((ACTIVE_PG + 1))
      fi
    done
    if (( ACTIVE_PG >= 2 )); then
      if [[ "$MODE" == "wave1" || "${ALLOW_3_PG19:-0}" != "1" ]]; then
        echo "PG19_CAP_EXCEEDED: ${ACTIVE_PG} sibling PG19 slots already active (max 2 on 31 GiB host)" >&2
        exit 3
      fi
    fi
    printf '%s\n' "$SLICE" > "$PG19_MARK"
  )
else
  rm -f "$PG19_MARK"
fi
trap 'rm -f "$PG19_MARK" "$PROMPT_TMP"' EXIT

# Disk hygiene using --own-slot (NEVER disables sibling lock checks — fixes A11!)
if (( USES_RUST == 1 )); then
  "$STATE_DIR/disk-guard.sh" --prune-slot "$SLOT" --own-slot "$SLOT"
  # shellcheck source=/dev/null
  source "$STATE_DIR/cargo-env.sh"
  export CARGO_TARGET_DIR="$TARGET_DIR"
else
  "$STATE_DIR/disk-guard.sh" --check-only
fi
export AIFINA_SUPERVISOR_STATE_DIR="$STATE_DIR"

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

# Worktree lifecycle: preserve on R2+, guard unmerged R1 commits (fixes A09!)
if (( ROUND == 1 )); then
  if [[ -d "$WT" ]] && (( FORCE_FRESH == 0 )); then
    echo "WORKTREE_EXISTS: $WT already exists for Round 1 (use --round 2 to preserve R1, or --force-fresh to recreate)" >&2
    exit 1
  fi
  git -C "$REPO_REAL" worktree remove --force "$WT" 2>/dev/null || true
  git -C "$REPO_REAL" branch -D "$BRANCH" 2>/dev/null || true
  git -C "$REPO_REAL" worktree add -b "$BRANCH" "$WT" "$BASE_SHA_FULL"
else
  [[ -d "$WT" ]] || { echo "ROUND2_ABORT: R1 worktree not found at $WT (cannot run Round $ROUND without R1 candidate)" >&2; exit 1; }
  [[ -r "$PREV_S2_FILE" ]] || { echo "ROUND2_ABORT: previous Stage 2 report not found at $PREV_S2_FILE" >&2; exit 1; }
  # Recover original BASE_SHA_FULL from R1 meta so SLICE_BASE stays bound to slice start!
  if [[ -r "$STATE_DIR/logs/${SLICE}-r1-meta.json" ]]; then
    BASE_SHA_FULL=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["base_sha"])' "$STATE_DIR/logs/${SLICE}-r1-meta.json")
  fi
fi

cp -f "$PROMPT_TMP" "$PROMPT_FILE"
PRE_RUN_HEAD=$(git -C "$WT" rev-parse HEAD)

echo "▶ [$SLICE] START · r=$ROUND · mode=$MODE · stack=$STACK · slot=$SLOT · exec=$EXECUTOR · pg19=$PG19 · repo=$(basename "$REPO_REAL") · base=${BASE_SHA_FULL:0:12}"
set +e
(
  # Strict CWD + AIFINA_REPO_DIR + SLICE_BASE isolation for all Stage 1 models (fixes A07!)
  cd -- "$WT"
  export AIFINA_REPO_DIR="$WT"
  export AIFINA_SPEC_ROOT="$SPEC_ROOT"
  export SLICE_BASE="$BASE_SHA_FULL"
  if [[ "$EXECUTOR" == astra-* ]]; then
    ASTRA_EFFORT="${EXECUTOR#astra-}"
    systemd-run --user --scope -p MemoryHigh=${SLICE_MEM_HIGH:-7G} -p MemoryMax=${SLICE_MEM_MAX:-9G} \
      nice -n 15 ionice -c 3 timeout "${TIMEOUT_SEC}s" \
      codex exec --skip-git-repo-check --ephemeral \
      -C "$WT" --dangerously-bypass-approvals-and-sandbox \
      -m gpt-6.3-astra -c "model_reasoning_effort=\"${ASTRA_EFFORT}\"" \
      - < "$PROMPT_FILE" > "$STDOUT_FILE" 2>&1
  else
    if [[ "$EXECUTOR" == helium-* ]]; then
      AGY_MODEL="gemini-${EXECUTOR}"
    else
      AGY_MODEL="gemini-4-${EXECUTOR}"
    fi
    PROMPT_TEXT=$(cat "$PROMPT_FILE")
    systemd-run --user --scope -p MemoryHigh=${SLICE_MEM_HIGH:-7G} -p MemoryMax=${SLICE_MEM_MAX:-9G} \
      nice -n 15 ionice -c 3 agy --model "$AGY_MODEL" --mode accept-edits \
      --print-timeout "${TIMEOUT_SEC}s" --dangerously-skip-permissions -p "$PROMPT_TEXT" > "$STDOUT_FILE" 2>&1
  fi
)
RC=$?
set -e

# Verify FlexCRM baseline AFTER execution in wave1 mode (A08)
if [[ "$MODE" == "wave1" ]]; then
  "$FLEX_TOOL" --verify "$STATE_DIR/flexcrm-baseline.sha"
fi

POST_RUN_HEAD=$(git -C "$WT" rev-parse HEAD)
WT_DIRTY=$(git -C "$WT" status --porcelain | wc -l | tr -d ' ')
python3 - "$META_FILE" "$SLICE" "$MODE" "$STACK" "$ROUND" "$EXECUTOR" "$REPO_REAL" \
  "$BASE_SHA_FULL" "$PRE_RUN_HEAD" "$POST_RUN_HEAD" "$SPEC" "$SPEC_SHA256" "$RC" "$WT_DIRTY" <<'PYM'
import json, sys, time
out = sys.argv[1]
(
    sl, mode, stack, rnd, exec_m, repo, base_sha, pre_head, post_head,
    spec, spec_sha, rc, dirty
) = sys.argv[2:15]
family = "codex" if exec_m.startswith("astra-") else "gemini"
meta = {
    "job_id": sl,
    "mode": mode,
    "stack": stack,
    "round": int(rnd),
    "executor": exec_m,
    "executor_family": family,
    "repo": repo,
    "base_sha": base_sha,
    "pre_run_head": pre_head,
    "candidate_sha": post_head,
    "spec": spec,
    "spec_sha256": spec_sha,
    "stage1_exit": int(rc),
    "worktree_dirty_files": int(dirty),
    "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
}
with open(out, "w", encoding="utf-8") as fh:
    json.dump(meta, fh, indent=2)
    fh.write("\n")
PYM

if grep -Fq "flagged for possible cybersecurity risk" "$STDOUT_FILE" 2>/dev/null; then
  echo "■ [$SLICE] R${ROUND} STAGE1_EXIT=$RC · REASON=CODEX_CYBER_FILTER · ACTION=STOP_AND_INSPECT · report=$REPORT_FILE"
else
  echo "■ [$SLICE] R${ROUND} STAGE1_EXIT=$RC · cand=${POST_RUN_HEAD:0:12} · dirty=$WT_DIRTY · meta=$META_FILE · report=$REPORT_FILE"
fi
exit "$RC"

#!/usr/bin/env bash
# Single source of truth for FlexCRM D6-2 read-only integrity verification.
# Computes deterministic SHA-256 over HEAD, git index, and actual contents of all
# tracked modified + untracked non-ignored files (handles existing owner WIP cleanly
# AND catches content mutations inside already-dirty files!).
#
# Usage:
#   flexcrm-fingerprint.sh --init <baseline-file>   # Write baseline once (refuses silent overwrite unless --force)
#   flexcrm-fingerprint.sh --verify <baseline-file> # Fail with exit 4 if baseline missing or content changed
#   flexcrm-fingerprint.sh --print                  # Print current fingerprint to stdout
set -euo pipefail

PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}"
FLEX_DIR="${AIFINA_FLEXCRM_DIR:-$PROJECTS_ROOT/flexcrm}"
ACTION=""
BASE_FILE=""
FORCE=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --init) ACTION="init"; BASE_FILE="$2"; shift 2 ;;
    --verify) ACTION="verify"; BASE_FILE="$2"; shift 2 ;;
    --print) ACTION="print"; shift ;;
    --force) FORCE=1; shift ;;
    *) echo "Usage: $0 (--init <file> [--force] | --verify <file> | --print)" >&2; exit 2 ;;
  esac
done

[[ -n "$ACTION" ]] || { echo "Missing action" >&2; exit 2; }

compute_fp() {
  if [[ ! -d "$FLEX_DIR" ]]; then
    echo "ABSENT"
    return 0
  fi
  if [[ ! -e "$FLEX_DIR/.git" ]]; then
    echo "HARD_STOP_D6_2: $FLEX_DIR exists without .git" >&2
    exit 4
  fi
  python3 - "$FLEX_DIR" <<'PY'
import hashlib, pathlib, subprocess, sys

root = pathlib.Path(sys.argv[1])
h = hashlib.sha256()

def git(*args):
    return subprocess.check_output(["git", "-C", str(root), *args])

h.update(b"HEAD\0")
h.update(git("rev-parse", "HEAD"))
h.update(b"\0INDEX\0")
h.update(git("diff", "--cached", "--binary"))
h.update(b"\0DIFF\0")
h.update(git("diff", "--binary"))
h.update(b"\0UNTRACKED\0")
untracked = git("ls-files", "--others", "--exclude-standard", "-z").split(b"\0")
for raw in sorted(p for p in untracked if p):
    rel = raw.decode("utf-8", errors="surrogateescape")
    fp = root / rel
    h.update(raw + b"\0")
    if fp.is_symlink():
        h.update(b"L\0" + str(fp.readlink()).encode("utf-8", errors="surrogateescape") + b"\0")
    elif fp.is_file():
        h.update(b"F\0" + fp.read_bytes() + b"\0")
    else:
        h.update(b"O\0")
print(h.hexdigest())
PY
}

case "$ACTION" in
  print)
    compute_fp
    ;;
  init)
    mkdir -p "$(dirname "$BASE_FILE")"
    if [[ -f "$BASE_FILE" && "$FORCE" != "1" ]]; then
      echo "FLEXCRM_BASELINE_LOCKED: $BASE_FILE already exists (pass --force only for a new run_id)" >&2
      exit 0
    fi
    FP=$(compute_fp)
    printf '%s\n' "$FP" > "${BASE_FILE}.tmp"
    mv -f "${BASE_FILE}.tmp" "$BASE_FILE"
    echo "FLEXCRM_BASELINE_SET: $FP ($BASE_FILE)"
    ;;
  verify)
    if [[ ! -r "$BASE_FILE" ]]; then
      echo "HARD_STOP_D6_2: Missing FlexCRM baseline file: $BASE_FILE (run preflight first)" >&2
      exit 4
    fi
    EXPECTED=$(tr -d '[:space:]' < "$BASE_FILE")
    ACTUAL=$(compute_fp)
    if [[ "$EXPECTED" != "$ACTUAL" ]]; then
      echo "HARD_STOP_D6_2: $FLEX_DIR content changed since baseline ($EXPECTED -> $ACTUAL)!" >&2
      exit 4
    fi
    ;;
esac

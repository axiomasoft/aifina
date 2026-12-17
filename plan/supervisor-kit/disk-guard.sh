#!/usr/bin/env bash
# AiFina Safe Lock-Aware Disk Guard & Slot Hygiene (`disk-guard.sh`)
# Usage:
#   disk-guard.sh [--prune-slot <a|b|c>] [--own-slot <a|b|c>] [--prune-idle-slots]
#                 [--reap-only|--artifacts-only] [--check-only] [--min-gb <N>] [--soft-gb <N>]
# Safety guarantees (A11):
#   - Holds exclusive flock on any sibling slot for the ENTIRE duration of prune_idle_slot.
#   - --own-slot <id> bypasses lock acquisition ONLY for that single caller-owned slot,
#     NEVER for sibling slots during opportunistic <SOFT_GB pruning!
#   - NEVER age-evicts warm unique .rlib/.rmeta/.so dependencies.
#   - NEVER runs global `docker volume prune -f` (only removes volumes of dead owned containers via `docker rm -v`).
#   - Measures free disk on $STATE_DIR's actual filesystem (not blindly `/`).
set -euo pipefail

STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"
MIN_GB="${DISK_GUARD_MIN_GB:-20}"
SOFT_GB="${DISK_GUARD_SOFT_GB:-30}"
PRUNE_SLOT=""
OWN_SLOT=""
PRUNE_IDLE_SLOTS=0
REAP_ONLY=0
ARTIFACTS_ONLY=0
CHECK_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prune-slot) PRUNE_SLOT="$2"; shift 2 ;;
    --own-slot) OWN_SLOT="$2"; shift 2 ;;
    --prune-idle-slots) PRUNE_IDLE_SLOTS=1; shift ;;
    --artifacts-only) ARTIFACTS_ONLY=1; shift ;;
    --reap-only) REAP_ONLY=1; shift ;;
    --check-only) CHECK_ONLY=1; shift ;;
    --min-gb) MIN_GB="$2"; shift 2 ;;
    --soft-gb) SOFT_GB="$2"; shift 2 ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

for slot_id in "$PRUNE_SLOT" "$OWN_SLOT"; do
  case "$slot_id" in
    a|b|c|"") ;;
    *) echo "Invalid slot: $slot_id" >&2; exit 2 ;;
  esac
done
if [[ -n "$OWN_SLOT" && "$OWN_SLOT" != "$PRUNE_SLOT" ]] || (( ARTIFACTS_ONLY && REAP_ONLY )); then
  echo "Conflicting disk guard options" >&2
  exit 2
fi
mkdir -p "$STATE_DIR"

reap_dead_pg_containers() {
  command -v docker >/dev/null 2>&1 || return 0
  local name status pid
  while IFS=$'\t' read -r name status; do
    [[ -z "$name" ]] && continue
    [[ "$status" == Exited* || "$status" == Dead* ]] || continue
    # 1. Legacy pattern: aifina-*-<pid>-<port> -> reap if PID is dead
    if [[ "$name" =~ -([0-9]+)-[0-9]+$ ]]; then
      pid="${BASH_REMATCH[1]}"
      if ! kill -0 "$pid" 2>/dev/null; then
        docker rm -v "$name" >/dev/null 2>&1 || true
      fi
      continue
    fi
    # 2. Live TestPg19 pattern (pg19.rs:81-86): aifina-*-tst_* -> reap only if Exited/Dead (never kill live running tests!)
    if [[ "$name" == aifina-*-tst_* ]]; then
      docker rm -v "$name" >/dev/null 2>&1 || true
    fi
  done < <(docker ps -a --format '{{.Names}}\t{{.Status}}' 2>/dev/null | grep -E '^aifina-' || true)
}

do_prune_dir() {
  local slot_id="$1"
  local slot_dir="$STATE_DIR/cargo-target-${slot_id}"
  [[ -d "$slot_dir" ]] || return 0

  if [[ -L "$slot_dir" || -L "$slot_dir/debug" || -L "$slot_dir/debug/deps" || -L "$slot_dir/debug/examples" ]]; then
    echo "DISK_GUARD_SKIP_PRUNE: symlink in slot $slot_id" >&2
    return 0
  fi

  # 1. Remove leaked incremental caches and host release/ (preserve wasm32-wasip2/release & debug/build)
  rm -rf "$slot_dir/debug/incremental" "$slot_dir/release" 2>/dev/null || true

  # 2. Remove dead Flutter FFI staticlibs + large examples
  if [[ -d "$slot_dir/debug/deps" ]]; then
    find "$slot_dir/debug/deps" -maxdepth 1 -type f -name 'libaifina_client_bridge*.a' -links 1 -delete 2>/dev/null || true
  fi
  if [[ -d "$slot_dir/debug/examples" ]]; then
    find "$slot_dir/debug/examples" -maxdepth 1 -type f -size +10M -delete 2>/dev/null || true
  fi

  # 3. Hash-group-coherent dedup + stale test executable pruning (>20MB, keeping utility bins)
  if [[ -d "$slot_dir/debug/deps" ]] && command -v python3 >/dev/null 2>&1; then
    local grace=7200
    if (( $(avail_gb_for_state) < SOFT_GB )); then grace=0; fi
    python3 - "$slot_dir/debug/deps" "$grace" <<'PY' || true
import collections, os, stat, sys, time

deps_dir = sys.argv[1]
# Cargo uses different hashes for clippy, tests and builds even at the same revision.
cutoff = time.time() - int(sys.argv[2])
KEEP_BINS = ("aifina_parser_worker", "aifina-parser-worker", "aifina_ctx", "aifina-ctx", "aifina_ci", "aifina-ci")

by_prefix_hash = collections.defaultdict(lambda: collections.defaultdict(list))
removed_bins = 0
freed_bins = 0

for entry in os.scandir(deps_dir):
    if not entry.is_file(follow_symlinks=False):
        continue
    name = entry.name
    try:
        st = entry.stat(follow_symlinks=False)
    except OSError:
        continue
    root, ext = os.path.splitext(name)

    if ext == "" and (st.st_mode & (stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)):
        if st.st_nlink == 1 and st.st_size > 20 * 1024 * 1024 and not name.startswith(KEEP_BINS):
            try:
                os.unlink(entry.path)
                removed_bins += 1
                freed_bins += st.st_size
            except OSError:
                pass
        continue

    if ext not in (".rlib", ".rmeta", ".so", ".d"):
        continue
    if "-" not in root:
        continue
    prefix, suffix = root.rsplit("-", 1)
    if len(suffix) != 16:
        continue
    if ext == ".d" and any(os.path.isfile(os.path.join(deps_dir, "lib" + root + e)) for e in (".rmeta", ".rlib", ".so")):
        prefix = "lib" + prefix
    by_prefix_hash[prefix][suffix].append((st.st_mtime, entry.path, st.st_size, st.st_nlink))

removed_deps = 0
freed_deps = 0
for prefix, hash_map in by_prefix_hash.items():
    is_workspace = prefix.startswith(("aifina", "libaifina", "axioma", "libaxioma", "paritone", "libparitone"))
    keep = 2 if is_workspace else 3
    if len(hash_map) <= keep:
        continue
    ranked = sorted(
        hash_map.items(),
        key=lambda kv: max(item[0] for item in kv[1]),
        reverse=True,
    )
    for _, files in ranked[keep:]:
        if any(mtime > cutoff or links > 1 for mtime, _, _, links in files):
            continue
        for _, path, sz, _ in files:
            try:
                os.unlink(path)
                removed_deps += 1
                freed_deps += sz
            except OSError:
                pass

slot_name = os.path.basename(os.path.dirname(os.path.dirname(deps_dir)))
if removed_bins or removed_deps:
    print(
        f"DISK_GUARD_PRUNE({slot_name}): removed {removed_bins} test bins "
        f"({freed_bins // 1048576} MB) + {removed_deps} stale hashed artifacts "
        f"({freed_deps // 1048576} MB)"
    )
PY
  fi
}

prune_slot_safely() {
  local slot_id="$1"
  local slot_dir="$STATE_DIR/cargo-target-${slot_id}"
  [[ -d "$slot_dir" ]] || return 0

  # Caller-owned slot (lock already held by caller in run-slice.sh)
  if [[ -n "$OWN_SLOT" && "$slot_id" == "$OWN_SLOT" ]]; then
    do_prune_dir "$slot_id"
    return 0
  fi

  # Belt-and-suspenders: skip if any process references this target dir
  local refs
  refs=$(pgrep -af "cargo-target-${slot_id}(/| |\$|\")" || true)
  if [[ "$refs" == *"$slot_dir"* ]]; then
    echo "DISK_GUARD_SKIP_PRUNE: slot ${slot_id} referenced by running process" >&2
    return 0
  fi

  # Hold exclusive flock across the ENTIRE prune duration!
  local lock_file="$STATE_DIR/.slot-${slot_id}.lock"
  (
    exec 8>"$lock_file"
    if ! flock -n 8; then
      echo "DISK_GUARD_SKIP_PRUNE: slot ${slot_id} is locked" >&2
      exit 0
    fi
    do_prune_dir "$slot_id"
  )
}

avail_gb_for_state() {
  local kb
  kb=$(df --output=avail "$STATE_DIR" | tail -n 1 | tr -d ' ')
  echo $((kb / 1024 / 1024))
}

if (( CHECK_ONLY == 0 )); then
  if (( ARTIFACTS_ONLY == 0 )); then
    reap_dead_pg_containers
  fi

  if (( REAP_ONLY == 0 )); then
    if [[ -n "$PRUNE_SLOT" ]]; then
      prune_slot_safely "$PRUNE_SLOT"
    fi
    if (( PRUNE_IDLE_SLOTS == 1 )); then
      for s in a b c; do
        prune_slot_safely "$s"
      done
    fi
  fi
fi

if [[ -f "$STATE_DIR/DISK_STOP" ]]; then
  echo "DISK_GUARD_ABORT: $STATE_DIR/DISK_STOP sentinel is set" >&2
  exit 1
fi

AVAIL_GB=$(avail_gb_for_state)

# Below SOFT_GB: opportunistically prune ONLY unlocked sibling slots (OWN_SLOT never bypasses sibling locks!)
if (( CHECK_ONLY == 0 && REAP_ONLY == 0 && ! PRUNE_IDLE_SLOTS && AVAIL_GB < SOFT_GB )); then
  for s in a b c; do
    [[ "$s" == "$PRUNE_SLOT" ]] && continue
    prune_slot_safely "$s"
  done
  AVAIL_GB=$(avail_gb_for_state)
fi

if (( AVAIL_GB < MIN_GB )); then
  echo "DISK_GUARD_ABORT: only ${AVAIL_GB}GB free on $STATE_DIR (<${MIN_GB}GB threshold)" >&2
  exit 1
fi
if (( AVAIL_GB < SOFT_GB )); then
  echo "DISK_GUARD_OK: ${AVAIL_GB}GB free on $STATE_DIR (below soft ${SOFT_GB}GB target; idle slots pruned)"
else
  echo "DISK_GUARD_OK: ${AVAIL_GB}GB free on $STATE_DIR"
fi

#!/usr/bin/env bash
# AiFina 2.0 PASS-2 Disk Guard & Smart Lock-Aware Slot Hygiene
# Usage:
#   disk-guard.sh [--prune-slot <a|b|c>] [--prune-idle-slots] [--reap-only] [--check-only] [--min-gb <N>] [--soft-gb <N>]
# Safety:
#   - NEVER mutates any slot that is locked via .slot-<id>.lock OR referenced by an active
#     cargo/rustc/ld.lld/codex/agy process (even manual R2 runs without flock).
#   - NEVER age-evicts warm unique .rlib/.rmeta/.so dependencies.
#   - On idle slots, removes leaked debug/incremental/, release/ (preserving wasm32-wasip2/release),
#     dead Flutter staticlibs (.a), stale test executables (>20M, keeping parser/ctx/ci bins),
#     and runs hash-group-coherent dedup (keeping newest 3 third-party / 2 workspace hashes with
#     all sibling .rlib/.rmeta/.so/.d files intact so clippy + test + test-hooks stay warm).
set -euo pipefail

STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/home/vostrikov/.local/state/aifina-supervisor}"
MIN_GB="${DISK_GUARD_MIN_GB:-20}"
SOFT_GB="${DISK_GUARD_SOFT_GB:-30}"
PRUNE_SLOT=""
PRUNE_IDLE_SLOTS=0
REAP_ONLY=0
CHECK_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prune-slot)
      [[ $# -ge 2 ]] || { echo "Missing slot name for --prune-slot" >&2; exit 2; }
      PRUNE_SLOT="$2"
      shift 2
      ;;
    --prune-idle-slots)
      PRUNE_IDLE_SLOTS=1
      shift
      ;;
    --reap-only)
      REAP_ONLY=1
      shift
      ;;
    --check-only)
      CHECK_ONLY=1
      shift
      ;;
    --min-gb)
      [[ $# -ge 2 ]] || { echo "Missing value for --min-gb" >&2; exit 2; }
      MIN_GB="$2"
      shift 2
      ;;
    --soft-gb)
      [[ $# -ge 2 ]] || { echo "Missing value for --soft-gb" >&2; exit 2; }
      SOFT_GB="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown arg: $1" >&2
      exit 2
      ;;
  esac
done

slot_is_active() {
  local slot_id="$1"
  local lock_file="$STATE_DIR/.slot-${slot_id}.lock"
  if command -v flock >/dev/null 2>&1 && [[ -f "$lock_file" ]]; then
    if ! flock -n "$lock_file" true 2>/dev/null; then
      return 0
    fi
  fi
  # Belt-and-suspenders check for manual runs (e.g. R2) that did not acquire .slot-<id>.lock
  if pgrep -f "cargo-target-${slot_id}(/| |\$|\")" >/dev/null 2>&1; then
    return 0
  fi
  return 1
}

reap_dead_pg_containers() {
  command -v docker >/dev/null 2>&1 || return 0
  local name pid
  while IFS= read -r name; do
    [[ -z "$name" ]] && continue
    # TestPg19 names follow aifina-*-<pid>-<port>
    if [[ "$name" =~ -([0-9]+)-[0-9]+$ ]]; then
      pid="${BASH_REMATCH[1]}"
      if ! kill -0 "$pid" 2>/dev/null; then
        docker rm -f -v "$name" >/dev/null 2>&1 || true
      fi
    fi
  done < <(docker ps -a --format '{{.Names}}' 2>/dev/null | grep -E '^aifina-' || true)
  docker volume prune -f >/dev/null 2>&1 || true
}

prune_idle_slot() {
  local slot_id="$1"
  local slot_dir="$STATE_DIR/cargo-target-${slot_id}"
  [[ -d "$slot_dir" ]] || return 0

  if [[ "${DISK_GUARD_SKIP_LOCK_CHECK:-0}" != "1" ]] && slot_is_active "$slot_id"; then
    echo "DISK_GUARD_SKIP_PRUNE: slot ${slot_id} is active" >&2
    return 0
  fi

  # 1. Remove leaked incremental caches and host release/ (never touch wasm32-wasip2/release or debug/build)
  rm -rf "$slot_dir/debug/incremental" "$slot_dir/release" 2>/dev/null || true

  # 2. Remove dead Flutter FFI staticlibs + large examples
  if [[ -d "$slot_dir/debug/deps" ]]; then
    rm -f "$slot_dir/debug/deps"/libaifina_client_bridge*.a 2>/dev/null || true
  fi
  if [[ -d "$slot_dir/debug/examples" ]]; then
    find "$slot_dir/debug/examples" -maxdepth 1 -type f -size +10M -delete 2>/dev/null || true
  fi

  # 3. Hash-group-coherent dedup + stale test executable pruning (>20MB, excluding tool binaries)
  if [[ -d "$slot_dir/debug/deps" ]] && command -v python3 >/dev/null 2>&1; then
    python3 - "$slot_dir/debug/deps" <<'PY' || true
import collections, os, stat, sys

deps_dir = sys.argv[1]
KEEP_BINS = ("aifina_parser_worker", "aifina-parser-worker", "aifina_ctx", "aifina-ctx", "aifina_ci", "aifina-ci")

# Group all sibling files (.rlib, .rmeta, .so, .d) by (prefix, hash16) so pairs stay coherent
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

    # Reclaim large compiled integration test executables (>20MB) while keeping utility binaries
    if ext == "" and (st.st_mode & (stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)):
        if st.st_size > 20 * 1024 * 1024 and not name.startswith(KEEP_BINS):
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
    by_prefix_hash[prefix][suffix].append((st.st_mtime, entry.path, st.st_size))

removed_deps = 0
freed_deps = 0
for prefix, hash_map in by_prefix_hash.items():
    # Keep 2 newest hashes for workspace crates (default + test-hooks) and 3 for third-party deps
    # (clippy + test + feature variants) so warm caches survive across slices without thrashing.
    is_workspace = prefix.startswith(("aifina", "libaifina", "axioma", "libaxioma"))
    keep = 2 if is_workspace else 3
    if len(hash_map) <= keep:
        continue
    ranked = sorted(
        hash_map.items(),
        key=lambda kv: max(item[0] for item in kv[1]),
        reverse=True,
    )
    for _, files in ranked[keep:]:
        for _, path, sz in files:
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

if (( CHECK_ONLY == 0 )); then
  rm -rf "$STATE_DIR/cargo-target" "$STATE_DIR/cargo-target-audit" 2>/dev/null || true
  find /tmp -maxdepth 1 -name 'aifina_*' -mmin +120 -exec rm -rf {} + 2>/dev/null || true
  reap_dead_pg_containers

  if (( REAP_ONLY == 0 )); then
    if [[ -n "$PRUNE_SLOT" ]]; then
      prune_idle_slot "$PRUNE_SLOT"
    fi
    if (( PRUNE_IDLE_SLOTS == 1 )); then
      for s in a b c; do
        prune_idle_slot "$s"
      done
    fi
  fi
fi

if [[ -f "$STATE_DIR/DISK_STOP" ]]; then
  echo "DISK_GUARD_ABORT: $STATE_DIR/DISK_STOP sentinel is set" >&2
  exit 1
fi

AVAIL_KB=$(df --output=avail / | tail -n 1 | tr -d ' ')
AVAIL_GB=$((AVAIL_KB / 1024 / 1024))

# If below SOFT_GB (30GB) and not check-only, opportunistically prune any idle sibling slots
if (( CHECK_ONLY == 0 && REAP_ONLY == 0 && AVAIL_GB < SOFT_GB )); then
  for s in a b c; do
    [[ "$s" == "$PRUNE_SLOT" ]] && continue
    prune_idle_slot "$s"
  done
  AVAIL_KB=$(df --output=avail / | tail -n 1 | tr -d ' ')
  AVAIL_GB=$((AVAIL_KB / 1024 / 1024))
fi

if (( AVAIL_GB < MIN_GB )); then
  echo "DISK_GUARD_ABORT: only ${AVAIL_GB}GB free (<${MIN_GB}GB threshold)" >&2
  exit 1
fi
if (( AVAIL_GB < SOFT_GB )); then
  echo "DISK_GUARD_OK: ${AVAIL_GB}GB free (below soft ${SOFT_GB}GB target; idle slots pruned)"
else
  echo "DISK_GUARD_OK: ${AVAIL_GB}GB free"
fi

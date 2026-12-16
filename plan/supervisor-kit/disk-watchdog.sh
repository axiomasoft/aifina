#!/usr/bin/env bash
set -u
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"
STOP_FILE="$STATE_DIR/DISK_STOP"
LOG_FILE="$STATE_DIR/logs/disk-watchdog.log"
mkdir -p "$STATE_DIR/logs"

prune_stale_test_bins() {
  python3 - "$STATE_DIR" <<'PY'
import os, glob, stat, time, sys
state = sys.argv[1]
now = time.time()
active_inodes = set()
for p in glob.glob("/proc/[0-9]*/exe"):
    try:
        active_inodes.add(os.stat(p).st_ino)
    except Exception:
        pass
freed, cnt = 0, 0
for slot in ("a", "b", "c"):
    deps = os.path.join(state, f"cargo-target-{slot}", "debug", "deps")
    if not os.path.isdir(deps):
        continue
    for p in glob.glob(deps + "/*"):
        base = os.path.basename(p)
        try:
            st = os.stat(p)
            if not stat.S_ISREG(st.st_mode):
                continue
            age = now - st.st_mtime
            is_big_bin = ("." not in base) and (st.st_mode & 0o111) and st.st_size > 15*1024*1024 and age > 45
            is_huge_archive = base.endswith(".a") and st.st_size > 500*1024*1024 and age > 60
            if (is_big_bin or is_huge_archive) and st.st_ino not in active_inodes:
                os.unlink(p)
                freed += st.st_size
                cnt += 1
        except Exception:
            pass
if cnt:
    print(f"PRUNED_STALE_BINS={cnt} FREED_GB={freed/1e9:.2f}")
PY
}

while true; do
  avail_kb=$(df --output=avail "$STATE_DIR" | tail -n 1 | tr -dc '0-9')
  avail_gb=$(( ${avail_kb:-0} / 1024 / 1024 ))
  if (( avail_gb < 25 )); then
    ts=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    out=$(prune_stale_test_bins 2>/dev/null || true)
    docker container prune -f >/dev/null 2>&1 || true
    docker volume prune -f >/dev/null 2>&1 || true
    avail_kb2=$(df --output=avail "$STATE_DIR" | tail -n 1 | tr -dc '0-9')
    avail_gb2=$(( ${avail_kb2:-0} / 1024 / 1024 ))
    echo "$ts LOW_DISK ${avail_gb}GB -> ${avail_gb2}GB $out" >> "$LOG_FILE"
    if (( avail_gb2 < 10 )); then
      touch "$STOP_FILE"
    fi
  elif [[ -f "$STOP_FILE" ]] && (( avail_gb >= 20 )); then
    rm -f "$STOP_FILE"
  fi
  sleep 10
done

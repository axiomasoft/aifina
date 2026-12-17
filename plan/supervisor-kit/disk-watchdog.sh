#!/usr/bin/env bash
set -u
STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-$HOME/.local/state/aifina-supervisor}"
STOP_FILE="$STATE_DIR/DISK_STOP"
LOG_FILE="$STATE_DIR/logs/disk-watchdog.log"
mkdir -p "$STATE_DIR/logs"

GUARD="$(dirname -- "$0")/disk-guard.sh"

while true; do
  avail_kb=$(df --output=avail "$STATE_DIR" | tail -n 1 | tr -dc '0-9')
  avail_gb=$(( ${avail_kb:-0} / 1024 / 1024 ))
  if (( avail_gb < 25 )); then
    ts=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    # Keep the same slot locks as run-slice, including while recovering from DISK_STOP.
    out=$("$GUARD" --prune-idle-slots --artifacts-only 2>&1 || true)
    avail_kb2=$(df --output=avail "$STATE_DIR" | tail -n 1 | tr -dc '0-9')
    avail_gb2=$(( ${avail_kb2:-0} / 1024 / 1024 ))
    echo "$ts LOW_DISK ${avail_gb}GB -> ${avail_gb2}GB $out" >> "$LOG_FILE"
    if (( avail_gb2 < 10 )); then
      touch "$STOP_FILE"
    fi
    avail_gb=$avail_gb2
  fi
  if [[ -f "$STOP_FILE" ]] && (( avail_gb >= 20 )); then
    rm -f "$STOP_FILE"
  fi
  sleep 10
done

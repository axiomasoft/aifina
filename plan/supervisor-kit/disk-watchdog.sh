#!/usr/bin/env bash
# AiFina 2.0 PASS-2 Safe Disk Watchdog
# NEVER deletes warm debug/deps by age (-mmin +60 caused 200.6GB cache destruction & 95+ E0463 crashes!).
# Instead:
#   - Every 5 min: removes legacy target dirs + /tmp/aifina_* older than 120m + reaps dead-PID PG19 containers.
#   - When free disk < 30GB: delegates to disk-guard.sh --prune-idle-slots (NEVER touches active/locked slots).
#   - Hard stop sentinel DISK_STOP at < 18GB (clears at >= 22GB hysteresis).
set -u

STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-/home/vostrikov/.local/state/aifina-supervisor}"
LOG="$STATE_DIR/logs/disk-watchdog.log"
SOFT_GB="${DISK_WATCHDOG_SOFT_GB:-30}"
STOP_GB="${DISK_WATCHDOG_STOP_GB:-18}"
RESUME_GB="${DISK_WATCHDOG_RESUME_GB:-22}"

mkdir -p "$(dirname "$LOG")"

while true; do
  # Reap dead PG19 containers, legacy target dirs, and stale >120m /tmp/aifina_* (never active slots)
  "$STATE_DIR/disk-guard.sh" --reap-only --min-gb 0 >/dev/null 2>&1 || true

  AVAIL_GB=$(( $(df --output=avail / | tail -n 1 | tr -d ' ') / 1024 / 1024 ))

  # Below soft target (<30GB): safely prune ONLY unlocked/idle slots (zero active-slot mutation!)
  if (( AVAIL_GB < SOFT_GB )); then
    PRUNE_MSG=$("$STATE_DIR/disk-guard.sh" --prune-idle-slots --min-gb 0 2>&1 | tr '\n' ';' || true)
    AVAIL_GB=$(( $(df --output=avail / | tail -n 1 | tr -d ' ') / 1024 / 1024 ))
    echo "$(date '+%H:%M:%S') SOFT_PRUNE(<${SOFT_GB}GB) avail=${AVAIL_GB}GB msg=${PRUNE_MSG}" >> "$LOG"
  fi

  LOAD1=$(awk '{print $1}' /proc/loadavg 2>/dev/null || echo "?")
  SWAP_MB=$(free -m 2>/dev/null | awk '/^Swap:/ {print $3}' || echo "?")
  TARGETS=$(du -sh "$STATE_DIR"/cargo-target-* 2>/dev/null | tr '\n' ' ')
  echo "$(date '+%H:%M:%S') avail=${AVAIL_GB}GB load=${LOAD1} swap=${SWAP_MB}MB targets=${TARGETS}" >> "$LOG"

  if (( AVAIL_GB < STOP_GB )); then
    touch "$STATE_DIR/DISK_STOP"
    echo "$(date '+%H:%M:%S') CRITICAL: avail=${AVAIL_GB}GB < ${STOP_GB}GB -> DISK_STOP set" >> "$LOG"
  elif (( AVAIL_GB >= RESUME_GB )) && [[ -f "$STATE_DIR/DISK_STOP" ]]; then
    rm -f "$STATE_DIR/DISK_STOP"
    echo "$(date '+%H:%M:%S') RECOVERED: avail=${AVAIL_GB}GB >= ${RESUME_GB}GB -> DISK_STOP cleared" >> "$LOG"
  fi
  sleep 300
done

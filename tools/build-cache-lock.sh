# shellcheck shell=bash
# Sourced by the gates after argument checks. The gate and its build processes
# keep the shared lock until they finish, including when a gate exits on error.
if [[ -n "${CARGO_TARGET_DIR:-}${AIFINA_SUPERVISOR_STATE_DIR:-}${AIFINA_BUILD_LOCK:-}" ]]; then
  if [[ -n "${AIFINA_SUPERVISOR_STATE_DIR:-}" ]]; then
    AIFINA_SUPERVISOR_STATE_DIR=$(realpath -m -- "$AIFINA_SUPERVISOR_STATE_DIR")
    export AIFINA_SUPERVISOR_STATE_DIR
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$AIFINA_SUPERVISOR_STATE_DIR/cargo-target}
  fi
  if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
    CARGO_TARGET_DIR=$(realpath -m -- "$CARGO_TARGET_DIR")
    export CARGO_TARGET_DIR
  fi
  AIFINA_BUILD_LOCK=$(realpath -m -- "${AIFINA_BUILD_LOCK:-$CARGO_TARGET_DIR/.audit-build.lock}")
  export AIFINA_BUILD_LOCK
  mkdir -p -- "$(dirname -- "$AIFINA_BUILD_LOCK")"
  exec {aifina_gate_lock_fd}>>"$AIFINA_BUILD_LOCK"
  flock -s "$aifina_gate_lock_fd"
fi

#!/usr/bin/env bash
# =============================================================================
# AiFina 2.0 — Operator-Supplied SCRAM-SHA-256 Role Passwords & Replication HBA
# =============================================================================
# Fails closed if any required role password environment variable is unset/empty.
# Executed during PostgreSQL 19 container initdb right after
# `00_cluster_roles_and_extensions.sql`.
# =============================================================================
set -euo pipefail

require_secret() {
  local var_name="$1"
  local val="${!var_name:-}"
  if [ -z "$val" ]; then
    echo "FATAL: required credential environment variable ${var_name} is unset or empty" >&2
    exit 1
  fi
}

require_secret "AIFINA_MIGRATOR_PASSWORD"
require_secret "AIFINA_RUNTIME_PASSWORD"
require_secret "AIFINA_WORKER_PASSWORD"
require_secret "AIFINA_CP_RUNTIME_PASSWORD"
require_secret "AIFINA_REPLICATOR_PASSWORD"

psql -v ON_ERROR_STOP=1 \
  --username "${POSTGRES_USER}" \
  --dbname "${POSTGRES_DB}" \
  -v migrator_pw="${AIFINA_MIGRATOR_PASSWORD}" \
  -v runtime_pw="${AIFINA_RUNTIME_PASSWORD}" \
  -v worker_pw="${AIFINA_WORKER_PASSWORD}" \
  -v cp_runtime_pw="${AIFINA_CP_RUNTIME_PASSWORD}" \
  -v replicator_pw="${AIFINA_REPLICATOR_PASSWORD}" <<'EOSQL'
ALTER ROLE aifina_migrator   WITH PASSWORD :'migrator_pw';
ALTER ROLE aifina_runtime    WITH PASSWORD :'runtime_pw';
ALTER ROLE aifina_worker     WITH PASSWORD :'worker_pw';
ALTER ROLE aifina_cp_runtime WITH PASSWORD :'cp_runtime_pw';
ALTER ROLE aifina_replicator WITH PASSWORD :'replicator_pw';
EOSQL

if [ "${AIFINA_ENABLE_REPLICATION_HBA:-false}" = "true" ]; then
  hba_file="${PGDATA}/pg_hba.conf"
  hba_rule="host replication aifina_replicator samenet scram-sha-256"
  if ! grep -Fqx "${hba_rule}" "${hba_file}"; then
    printf '\n# AiFina 2.0 streaming physical standby replication (SCRAM-SHA-256, internal subnet only)\n%s\n' "${hba_rule}" >> "${hba_file}"
  fi
fi

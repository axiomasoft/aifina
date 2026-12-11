#!/usr/bin/env bash
# Runs examples/contract_fuzz_host (aifina-api) for the Schemathesis job in deep-checks.yml.
#   contract-fuzz-host.sh start <postgres image>   PG 19 on 127.0.0.1:55432, host on :8080
#   contract-fuzz-host.sh stop
# PG boots like pg19-migrations-smoke.sh (infra/pg19/init, SCRAM, generated role passwords).
# The bearer token lands in $RUNNER_TEMP/schemathesis/token, the host log next to it.
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
work="${RUNNER_TEMP:?}/schemathesis"
name=aifina-contract-fuzz-pg
db=aifina_fuzz
secret() { openssl rand -hex 24; }

start() {
  local image=${1:?usage: $0 start <postgres image>}
  mkdir -p "$work"
  local super_pw runtime_pw token
  super_pw=$(secret) runtime_pw=$(secret) token=$(secret)
  echo "::add-mask::$token"
  printf '%s' "$token" > "$work/token"

  docker run -d --name "$name" -p 127.0.0.1:55432:5432 \
    -e POSTGRES_DB="$db" \
    -e POSTGRES_USER=postgres \
    -e POSTGRES_PASSWORD="$super_pw" \
    -e POSTGRES_INITDB_ARGS="--auth-host=scram-sha-256 --auth-local=scram-sha-256" \
    -e PGDATA=/var/lib/postgresql/19/docker \
    -e AIFINA_MIGRATOR_PASSWORD="$(secret)" \
    -e AIFINA_RUNTIME_PASSWORD="$runtime_pw" \
    -e AIFINA_WORKER_PASSWORD="$(secret)" \
    -e AIFINA_CP_RUNTIME_PASSWORD="$(secret)" \
    -e AIFINA_REPLICATOR_PASSWORD="$(secret)" \
    -v "$repo/infra/pg19/init:/docker-entrypoint-initdb.d:ro" \
    "$image" \
    postgres -c password_encryption=scram-sha-256 -c default_toast_compression=lz4 \
    -c jit=off -c timezone=UTC >/dev/null

  # The entrypoint restarts the server after initdb; wait for the final TCP listener.
  local ready=false
  for _ in $(seq 1 60); do
    if docker exec -e PGPASSWORD="$runtime_pw" "$name" \
      psql -h 127.0.0.1 -U aifina_runtime -d "$db" -tAc 'SELECT 1' >/dev/null 2>&1; then
      ready=true
      break
    fi
    sleep 2
  done
  if [[ "$ready" != true ]]; then
    docker logs "$name"
    echo "::error::PG 19 did not accept aifina_runtime connections"
    exit 1
  fi

  AIFINA_FUZZ_ADMIN_DSN="postgres://postgres:$super_pw@127.0.0.1:55432/$db" \
  AIFINA_FUZZ_RUNTIME_DSN="postgres://aifina_runtime:$runtime_pw@127.0.0.1:55432/$db" \
  AIFINA_FUZZ_BEARER_TOKEN="$token" \
  AIFINA_BIND_ADDR=127.0.0.1:8080 \
    nohup "$repo/target/debug/examples/contract_fuzz_host" > "$work/host.log" 2>&1 &
  echo $! > "$work/host.pid"

  # DDL and seeding run before the listener opens.
  for _ in $(seq 1 120); do
    if (exec 3<>/dev/tcp/127.0.0.1/8080) 2>/dev/null; then
      echo "contract fuzz host is listening on 127.0.0.1:8080"
      return 0
    fi
    if ! kill -0 "$(cat "$work/host.pid")" 2>/dev/null; then
      break
    fi
    sleep 1
  done
  cat "$work/host.log"
  echo "::error::contract fuzz host did not start"
  exit 1
}

stop() {
  if [[ -f "$work/host.pid" ]]; then
    kill -INT "$(cat "$work/host.pid")" 2>/dev/null || :
  fi
  docker rm -f "$name" >/dev/null 2>&1 || :
}

case "${1:-}" in
  start) start "${2:-}" ;;
  stop) stop ;;
  *) echo "usage: $0 start <postgres image> | stop" >&2; exit 2 ;;
esac

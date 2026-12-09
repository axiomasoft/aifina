#!/usr/bin/env bash
# Boots the operator PG19 image the way infra/pg19/docker-compose.tiered-pg19.yml does
# (initdb scripts from infra/pg19/init, SCRAM auth, generated role passwords), then applies
# infra/pg19/migrations twice as the NOSUPERUSER aifina_migrator role. The second pass
# proves the migrations are idempotent for repeated deploys.
#   pg19-migrations-smoke.sh <image>
set -euo pipefail

image="${1:?usage: $0 <postgres image>}"
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
name="aifina-pg19-smoke-$$"
secret() { openssl rand -hex 24; }
migrator_pw=$(secret)

cleanup() { docker rm -f "$name" >/dev/null 2>&1 || :; }
trap cleanup EXIT

docker run -d --name "$name" \
  -e POSTGRES_DB=aifina_pod_smoke \
  -e POSTGRES_USER=postgres \
  -e POSTGRES_PASSWORD="$(secret)" \
  -e POSTGRES_INITDB_ARGS="--auth-host=scram-sha-256 --auth-local=scram-sha-256" \
  -e PGDATA=/var/lib/postgresql/19/docker \
  -e AIFINA_MIGRATOR_PASSWORD="$migrator_pw" \
  -e AIFINA_RUNTIME_PASSWORD="$(secret)" \
  -e AIFINA_WORKER_PASSWORD="$(secret)" \
  -e AIFINA_CP_RUNTIME_PASSWORD="$(secret)" \
  -e AIFINA_REPLICATOR_PASSWORD="$(secret)" \
  -e AIFINA_ENABLE_REPLICATION_HBA=true \
  -v "$repo/infra/pg19/init:/docker-entrypoint-initdb.d:ro" \
  "$image" \
  postgres -c password_encryption=scram-sha-256 -c default_toast_compression=lz4 \
  -c jit=off -c timezone=UTC >/dev/null

# The entrypoint restarts the server after initdb; wait for the final TCP listener.
for _ in $(seq 1 60); do
  if docker exec -e PGPASSWORD="$migrator_pw" "$name" \
    psql -h 127.0.0.1 -U aifina_migrator -d aifina_pod_smoke -tAc 'SELECT 1' >/dev/null 2>&1; then
    break
  fi
  if [[ "$(docker inspect -f '{{.State.Running}}' "$name")" != "true" ]]; then
    docker logs "$name"
    echo "::error::PG19 container exited during initdb"
    exit 1
  fi
  sleep 2
done

migrate() {
  docker exec -i -e PGPASSWORD="$migrator_pw" "$name" \
    psql -h 127.0.0.1 -U aifina_migrator -d aifina_pod_smoke \
    -v ON_ERROR_STOP=1 --quiet -f - < "$1"
}

for pass in 1 2; do
  for file in "$repo"/infra/pg19/migrations/*.sql; do
    echo "pass $pass: ${file#"$repo"/}"
    migrate "$file"
  done
done

tables=$(docker exec -e PGPASSWORD="$migrator_pw" "$name" \
  psql -h 127.0.0.1 -U aifina_migrator -d aifina_pod_smoke -tAc \
  "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
   WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND c.relforcerowsecurity")
if (( tables == 0 )); then
  echo "::error::no public table has FORCE ROW LEVEL SECURITY after the migrations"
  exit 1
fi
echo "PG19 migrations applied twice; $tables public tables with FORCE RLS"

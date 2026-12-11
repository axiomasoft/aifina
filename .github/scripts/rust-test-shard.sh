#!/usr/bin/env bash
# Package groups for the parallel `cargo test` shards in ci.yml.
#   rust-test-shard.sh <shard>   print `-p <crate>` arguments for one shard
#   rust-test-shard.sh --check   fail unless every workspace member is in exactly one shard
# Groups follow the crate DAG so each shard compiles a narrow slice of the graph:
# domain = pure SDK and gate crates, storage = PG19/SQLite3MC adapters and their direct
# consumers, api = the HTTP host and the chaos harness driving it, packs = country packs
# and the bwrap parser sandbox.
set -euo pipefail

declare -A SHARDS=(
  # libsqlite3-sys is crates/aifina-libsqlite3-sys, the workspace patch of the crates.io name.
  [domain]="aifina-core aifina-ports aifina-authz aifina-ledger aifina-tax aifina-treasury aifina-stock
    aifina-assets aifina-analytics aifina-parties aifina-docs aifina-studio aifina-licensing
    aifina-partners aifina-migration aifina-olap aifina-render aifina-crypto-gost
    aifina-xml-xsd aifina-schema-gen aifina-ci aifina-ctx aifina-qualification aifina-wasm-host
    aifina-tax-host aifina-bridges aifina-config-trade aifina-config-marketplaces aifina-config-construction
    aifina-reghub aifina-release-gate aifina-testkit libsqlite3-sys"
  [storage]="aifina-store-pg aifina-store-sqlite aifina-org aifina-config-payroll
    aifina-client-bridge aifina-launcher aifina-cli aifina-config-holding aifina-oem-uniffi aifina-vopr"
  [api]="aifina-api aifina-server aifina-chaos"
  [packs]="aifina-parser-sandbox aifina-parser-worker aifina-pack-common-wasm aifina-pack-ru-wasm aifina-pack-ae-wasm
    aifina-pack-ru-connector aifina-law-watch-worker aifina-pack-ru-bank"
)

if [[ "${1:-}" == "--check" ]]; then
  manifest="${2:-crates/aifina-rs/Cargo.toml}"
  expected=$(cargo metadata --manifest-path "$manifest" --no-deps --format-version 1 --locked \
    | jq -r '.packages[].name' | sort)
  # shellcheck disable=SC2086 # word splitting of the package lists is intended
  listed=$(printf '%s\n' ${SHARDS[@]} | sort)
  if ! diff <(echo "$expected") <(echo "$listed"); then
    echo "::error::test shards must list every workspace member exactly once (< missing from shards, > not a member or duplicated)"
    exit 1
  fi
  echo "test shards cover all $(echo "$expected" | wc -l) workspace members"
  exit 0
fi

shard="${1:?usage: $0 <shard>|--check}"
if [[ -z "${SHARDS[$shard]+x}" ]]; then
  echo "unknown shard: $shard (expected: ${!SHARDS[*]})" >&2
  exit 2
fi
for package in ${SHARDS[$shard]}; do
  printf -- '-p %s ' "$package"
done
echo

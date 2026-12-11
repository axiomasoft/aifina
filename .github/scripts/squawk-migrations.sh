#!/usr/bin/env bash
# Lints every committed PostgreSQL migration with Squawk (rules and PG version in
# .squawk.toml) and compares the findings with tools/ci/squawk-migrations.allow.
#   squawk-migrations.sh [base-commit]
# Fails on a finding that is not listed, on a listed count that no longer occurs (the list
# only shrinks) and, given a base commit, on any list entry that grew against that base.
set -euo pipefail

squawk=${SQUAWK:-squawk}
base=${1:-}
allow=tools/ci/squawk-migrations.allow
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
export LC_ALL=C

# plan/examples/migrations are design sketches, never applied to a database.
mapfile -t files < <(git ls-files 'infra/pg19/migrations/*.sql' 'migrations/pg/*.sql' \
  'packs/*/migrations/pg/*.sql' 'packs/*/*/migrations/pg/*.sql')
(( ${#files[@]} > 0 )) || { echo "::error::no PostgreSQL migrations found"; exit 1; }

# Squawk exits 1 whenever it reports a finding; the allow-list decides what fails.
report=$("$squawk" --reporter=json "${files[@]}") || [[ $? -eq 1 ]]
keys() { awk 'NF && $1 !~ /^#/ { print $1, $2, $3 }' | sort; }
found=$(jq -r '.[] | "\(.rule_name) \(.file)"' <<< "$report" | sort | uniq -c \
  | awk '{ print $2, $3, $1 }' | sort)
listed=$(keys < "$allow")

status=0
new=$(join -a1 -j1 -o 1.1,1.2,2.2 -e 0 \
  <(awk '{ print $1 "|" $2, $3 }' <<< "$found" | sort) \
  <(awk '{ print $1 "|" $2, $3 }' <<< "$listed" | sort) | awk '$2 > $3')
if [[ -n "$new" ]]; then
  echo "::error::Squawk findings beyond tools/ci/squawk-migrations.allow:"
  while read -r key _ _; do
    rule=${key%%|*} file=${key#*|}
    jq -r --arg r "$rule" --arg f "$file" \
      '.[] | select(.rule_name == $r and .file == $f) | "\(.file):\(.line + 1): \(.rule_name): \(.message)"' \
      <<< "$report"
  done <<< "$new"
  status=1
fi
stale=$(join -a1 -j1 -o 1.1,1.2,2.2 -e 0 \
  <(awk '{ print $1 "|" $2, $3 }' <<< "$listed" | sort) \
  <(awk '{ print $1 "|" $2, $3 }' <<< "$found" | sort) | awk '$2 > $3')
if [[ -n "$stale" ]]; then
  echo "::error::Lower these counts in tools/ci/squawk-migrations.allow (rule|file listed found):"
  echo "$stale"
  status=1
fi

if [[ -n "$base" ]] && git cat-file -e "$base:$allow" 2>/dev/null; then
  grown=$(join -a1 -j1 -o 1.1,1.2,2.2 -e 0 \
    <(awk '{ print $1 "|" $2, $3 }' <<< "$listed" | sort) \
    <(git show "$base:$allow" | keys | awk '{ print $1 "|" $2, $3 }' | sort) | awk '$2 > $3')
  if [[ -n "$grown" ]]; then
    echo "::error::New Squawk exceptions are forbidden; fix the migration (rule|file now base):"
    echo "$grown"
    status=1
  fi
fi

(( status == 0 )) && echo "Squawk: ${#files[@]} migrations, only listed findings"
exit "$status"

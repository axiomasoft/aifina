#!/usr/bin/env bash
# Compare normalized exception keys with the target revision, independently of
# the code scan. A change to both a dependency and the allow-list must still fail.
set -euo pipefail

base=${1:?expected the base commit}
file=tools/ci/workspace-boundaries.allow
git cat-file -e "$base^{commit}"
test -f "$file"
if ! git cat-file -e "$base:$file" 2>/dev/null; then
  # The workflow and its initial baseline land together.
  exit 0
fi

export LC_ALL=C
keys() { awk 'NF && $1 !~ /^#/ { $1=$1; print }' | sort -u; }
previous=$(git show "$base:$file" | keys)
current=$(keys < "$file")
added=$(comm -13 <(echo "$previous") <(echo "$current"))
if [[ -n "$added" ]]; then
  echo "New workspace boundary exceptions are forbidden:"
  echo "$added"
  exit 1
fi

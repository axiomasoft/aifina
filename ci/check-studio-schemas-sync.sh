#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
for source in crates/studio/src/adapters/account_card.json crates/migration/src/opening/wizard.json crates/studio/tests/fixtures/{dual_persona,owner_shortfall}.json; do
  digest=$(sha256sum "$source")
  for dir in contracts/studio apps/aifina-web/src/generated/schemas; do
    printf '%s  %s\n' "${digest%% *}" "$dir/${source##*/}" | sha256sum --check
  done
done
diff -qr contracts/studio apps/aifina-web/src/generated/schemas

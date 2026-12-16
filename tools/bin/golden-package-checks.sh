#!/usr/bin/env bash
# Run from the workspace. Keep package names and Composer outside the core crates.
set -euo pipefail

export AIFINA_ROOT="$PWD"
export PACKAGES_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}/packages"
export AIFINA_BIN="${1:?path to the workspace CLI}"
scratch=${2:?empty test directory}

# Both upstream gates write files beside their sources. Run those in disposable
# snapshots, retaining the pinned, pre-installed sibling dependencies read-only.
snapshot() {
  mkdir "$scratch/$1"
  git -C "$PACKAGES_ROOT/$1" archive HEAD | tar -xf - -C "$scratch/$1"
}
snapshot paritone
"$scratch/paritone/php/negative-install-gate.sh"
(
  cd "$PACKAGES_ROOT/paritone"
  php/core/vendor/bin/phpunit --do-not-cache-result --fail-on-skipped --fail-on-incomplete
  # PG19 mode requires an explicit package list. The Rust runner also supports
  # Rust-only hosts, so require evidence of both engines for each package.
  cargo run --quiet --locked --manifest-path conformance/Cargo.toml -- \
    run --pg19 --packages tariffler,billium-rust,portal-kit/packages/core,pubhub \
    | tee "$scratch/schema.log"
  for package in tariffler billium-rust portal-kit/packages/core pubhub; do
    grep -Eq "^paritone-conformance --pg19: $package .+pg19=19[0-9]+, Rust === PHP fingerprint [0-9a-f]{64}\\) OK$" "$scratch/schema.log"
  done
)
snapshot portal-kit
"$scratch/portal-kit/ci/zero-laravel-gate.sh"
(
  cd "$PACKAGES_ROOT/portal-kit"
  vendor/bin/phpunit --do-not-cache-result --fail-on-skipped --fail-on-incomplete \
    --log-junit "$scratch/portal.xml"
)
for case_name in testActivationLostResponseAfterServerRestart \
  testEndToEndJ3CheckoutCanonicalJsonWebhookSagaAndRename \
  testHttpOidcStepUpVerifiedContextAndPkceExchange testModeratorReasonAndSoDProblem \
  testSignedCatalogAndRecheckBeforeGrant; do
  grep -Fq "name=\"$case_name\"" "$scratch/portal.xml"
done

(
  cd "$PACKAGES_ROOT/tariffler"
  vendor/bin/phpunit --do-not-cache-result --fail-on-skipped --fail-on-incomplete \
    --fail-on-empty-test-suite tests/Unit/AxlicGoldenTest.php
  for fixture in shared.axlic enterprise.axlic keys.json; do
    cmp "tests/Fixtures/Axlic/$fixture" "$AIFINA_ROOT/crates/aifina-licensing/src/golden/$fixture"
  done
)
(
  cd "$PACKAGES_ROOT/billium-rust"
  cargo test --locked -p billium-api --test quote_snapshot_lifecycle -- --format pretty \
    | tee "$scratch/quote.log"
)
grep -Fxq 'test draft_accept_book_lifecycle_enforces_digest_i128_and_rls ... ok' "$scratch/quote.log"

# The published gate packs Tourism with our CLI and shares one PG19 across
# Paritone fingerprint verification, migrations and HTTP receipt redelivery.
snapshot pubhub
(
  cd "$scratch/pubhub"
  ci/gate.sh | tee "$scratch/publication.log"
)
grep -Fxq '175 cases: PHP === Golden === Rust' "$scratch/publication.log"
grep -Eq 'pubhub .*pg19=19[0-9]+, Rust === PHP fingerprint .* OK' "$scratch/publication.log"
grep -Fxq 'test tourism_publication_delivery_replay_and_revocation ... ok' "$scratch/publication.log"

# Leave the checked server and the same CLI-signed artifact for a cross-process
# delivery to the real buyer endpoint. The Rust fixture owns its PG19 lifetime.
(cd "$scratch/pubhub" && cargo build --locked -p pubhub)
cp -R examples/extensions/tourism "$scratch/tourism"
AIFINA_ADDON_SIGNING_KEY=$(printf '07%.0s' {1..32}) "$AIFINA_BIN" pack "$scratch/tourism"

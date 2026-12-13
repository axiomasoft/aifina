# Технический долг

## Подписанная поставка российского НДС

**Открыто.** Встроенный подписанный выпуск `pack.ru.vat.2026` имеет версию `2026.9.0`, девять файлов в инвентаре и 28 правил с классификацией `entry_kind`. Его манифест закрепляет прежний SHA-256 компонента `73cce800c6820d17c944bdc2d48f08d2ebd8d46ec646fb7b62073f308e6a9381`. Эталонный WASM и соответствующий манифест для переподписи описаны в §21 `QUALITY-PROPOSALS.md`.

**Условие приёмки.** Владелец ключа издателя подписывает канонический манифест. После установки пары `manifest.jcs.json` и `manifest.jcs.sig` тест `vat_component` проверяет доверенный ключ, инвентарь, WASI-политику, компонент и прикладные векторы. Для независимой сверки используйте пример `verify_vat_release` с путём к эталонному WASM в `AIFINA_RU_VAT_RELEASE_COMPONENT`.

Для отдельного нового промышленного выпуска команда `prepare_vat_release` принимает следующую версию и путь к компоненту, затем собирает кандидат для подписи издателем и публикации с обновлённой TUF-метаинформацией.

Исправления P4.2b по валютной оценке, привязке авансов, повторным вычетам, миграции, квартальному закрытию и откату закрыты в [отчёте аудита](REFACTOR-AUDIT-REPORT.md).

## P4.3a · PASS-1

- [PASS-2] P4.3a §6a.4 — `packs/ru/wasm/tests/kudir_lattice.rs:80`. Extend the six receipt/payment/sale replays with 24 four-event permutations and a seeded 1,000-lot oracle covering half-minor ties, retroactive discounts, returns and both directions of VAT regime change.
- [PASS-2] P4.3a §6a.2–5 — `packs/ru/wasm/tests/usn_thresholds.rs:43`. Complete the cross-period advance, relocation, lock and error-precedence matrix, including carry-forwards and asset disposal anniversaries.
- [PASS-2] P4.3a — `packs/ru/atcp/manifest.jcs.sig` is signed with a deterministic dev publisher key (`RU_PACK_PUBLISHER_PUBKEY_HEX`) and must be re-signed by the release HSM publisher key before production release.

### P4.3a (USN 20M / 5-7% / Commutative KUDIR Lattice) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `packs/ru/wasm/tests/kudir_lattice.rs:80` & `kudir_category_lattice.rs:110`: add 24 4-event permutations and seeded 1,000-lot oracle (half-minor ties, retro-UKD, post-cut returns, reverse VAT transition).
- `[PASS-2]` `packs/ru/wasm/tests/usn_thresholds.rs:43` & `threshold_state_machine.rs:145`: complete cross-period advance/carry-forward, FA disposal anniversary, and lock error matrix.
- `[PASS-2]` `packs/ru/atcp/manifest.jcs.sig` & `onboarding_presets.json`: re-sign with release HSM publisher key before production.

### P4.3b USN and KUDIR persistence

- [PASS-2] P4.3b §6b.1,5,6 · `crates/aifina-rs/crates/aifina-schema-gen/src/ru_usn_tables.rs:10`. Run the populated predecessor upgrade, role isolation, fault/rollback, concurrent natural-key and host restart matrices against PG19 and encrypted SQLite3MC.
- [PASS-2] P4.3b §6b.3 · `packs/ru/connector/src/usn/cash.rs:17`. Extend effective-dated book decisions to universal filing-unit supersession and the catch-up invoice work queue on loss of USN. Cover backdated reassessment, non-exempt cash refunds, special-election exit, multi-period and overlay histories.
- [PASS-2: DEV-HARDENED W1.2a sha=28130828] P4.3b §6b.3–4 · `packs/ru/connector/src/usn/lot.rs:112`. Exercise the automatic all-lot transition, reverse VAT restoration, four-event and 1,000-lot batches, quarter-end asset scheduling and period locks. PASS-1 applies the forward VAT cut on its posted source line through the purchase-book writer.

### P4.3b (USN/KUDIR Dual-DB Wiring & Adapters) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `crates/aifina-rs/crates/aifina-schema-gen/src/ru_usn_tables.rs:10`: add PG19/SQLite restart E2E, populated predecessor upgrade, RLS/WORM negative role matrix, and concurrent/fault rollback tests.
- `[PASS-2]` `packs/ru/connector/src/usn/cash.rs:17`: extend effective-dated book decisions to `tax_filing_unit` supersession, OSNO catch-up ISF work queue, 12Q lock exit, and non-exempt cash refunds.
- `[PASS-2]` `packs/ru/connector/src/usn/lot.rs:110`: exercise automatic all-lot `LOT_VAT_REGIME_CUT` & reverse VAT restoration, 24-perm/1,000-lot Dual-DB parity batch, and FA/service schedules.

### P4.4a (OSNO 25% + PBU 18/02 121n, AUSN 8%/20%, PSN 20M->15M->10M, Tourist & Property Core + Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W1.2a sha=28130828]` P4.4a §6a.4 — `packs/ru/wasm/src/osno/mod.rs:175` & `packs/ru/wasm/src/osno/branch_appendix5_allocator.rs:34`: add full §4 golden matrix (depreciation bonus 10%/30% + related-party recapture < 5y, all 3 PBU 18/02 channels under multi-rate & negative base, AUSN unauthorized-bank/headcount/branch/60M-cap & loss carryforward, PSN short <=6m vs 6..12m 1/3+2/3 & retro USN credit, all 4 tourist tax states incl. negative base storno, corporate property 2026 vs 2027 FNS reconciliation) plus `proptest` (`PROP-P4.4-01`: 500 random 1..25 branch Appendix 5 conservation & 1,000 PBU 18/02 portfolios).
- `[PASS-2]` P4.4a — `packs/ru/atcp/manifest.jcs.sig` (`version: 2026.9.0`) is signed with a deterministic dev publisher key (`RU_PACK_PUBLISHER_PUBKEY_HEX`) and must be re-signed by the release HSM publisher key before production release.

### P4.4a (Profit 25%, Regional Split, Patent/NPD/ESHN/AUSN Pure Core & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W1.2a sha=28130828]` `packs/common/wasm/src/math.rs:212`: add Appendix 5 tie-breaker test (2-kopeck allocation with weights 1 and 3 where larger weight wins even if smaller branch is headquarters).

### P4.4b (Dual-DB PG19/SQLite Wiring & Core Adapters for OSNO 25%, AUSN, PSN, Tourist/Property) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W1.2b sha=44a68c03]` P4.4b §6b.3 — `crates/aifina-rs/crates/aifina-store-pg/src/adapters/ru_regimes/mod.rs:1` & `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/ru_regimes/mod.rs:1`: run shared PG19 + encrypted SQLite3MC upgrade/restart E2E matrix through production `CommandBus`/`SemanticQuery` and Stage 8 `MonthCloseDAG`, asserting identical balances, statuses, `sys_outbox` records, and SQLite `PRAGMA foreign_key_list` / FK integrity.
- `[PASS-2: CLOSED W1.3 sha=4aedcb39]` P4.4b §6b.4 — `crates/aifina-rs/crates/aifina-store-pg/src/adapters/ru_regimes/mod.rs:33` & `packs/ru/connector/src/regimes/ausn_bank_markup_outbox.rs:1`: run multi-tenant/multi-org `axioma_app` Paired FORCE RLS isolation matrix on `ru_tax_loss_pool`, `ru_ausn_monthly_settlement`, and `ru_patent_registry`, plus concurrent close/markup contention and idempotent outbox redelivery tests.

### P4.4b (OSNO 25%, AUSN, PSN, Tourist/Property Dual-DB Wiring) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `packs/ru/connector/src/regimes/osno_close_adapter.rs:125`: run shared PG19 + encrypted SQLite3MC upgrade/restart CQRS & Stage 8 E2E parity matrix.
- `[PASS-2]` `crates/aifina-rs/crates/aifina-store-pg/src/adapters/ru_regimes/mod.rs`: run multi-tenant/multi-org `axioma_app` Paired FORCE RLS negative isolation matrix & concurrent contention tests.

### P4.5a statutory packs and corpus

- [PASS-2] P4.5a §6a.3 · `crates/aifina-rs/crates/aifina-ci/src/statutory_vector.rs:1`. Exercise all five tamper cases on isolated copies, including overlay authorization and independently recomputed digests. Expand statutory scenario coverage beyond the core monetary examples.
- [PASS-2] P4.5a §6a.3 · `tools/statutory_harness/xsd_mirror/xsd_manifest.lock.json:1`. Qualify the mirrored XSD bytes against official distributions, complete the remaining forms and supplements, and validate filed XML offline. The initial mirror records the upstream Git revision and SHA-256 for each available schema.
- [PASS-2] P4.5a §6a.3 · `packs/ru/connector/src/bin/build_atcp_pack.rs:1`. Exercise archive and guest policy boundaries, reproducibility across clean hosts, all territorial rate overrides, and the complete categorized catalogs. Production signing uses externally provisioned keys.

### P4.5a (RU Baseline 2026 .atcp Pack, 15 Overlays, AE Pack & 324 Golden Vectors) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `crates/aifina-rs/crates/aifina-ci/src/statutory_vector.rs`: exercise all 5 isolated D6-2 tamper and unauthorized overlay-slot negative cases plus full offline XSD mirror validation.
- `[PASS-2]` `packs/ru/connector/src/bin/build_atcp_pack.rs`: complete remaining territorial schedules, full categorized catalogs, and production HSM key signing.

### P4.5b statutory runner and holding

- [PASS-2] P4.5b §6b.3 · `crates/aifina-rs/crates/aifina-ci/src/statutory_gate.rs:26`. Extend the 20 sealed VAT sale/advance examples, region 77 overlay and AE VAT quote to all 136 P04 examples on both stores. Qualify all 15 overlays, country procedures, offline XML/XSD and CEL controls, the 15 property checks, savepoint refusal and active-version recovery after restart.
- [PASS-2] P4.5b §6b.4 · `crates/aifina-rs/crates/aifina-ci/tests/holding_ru_ae_golden_parity.rs:1`. Run the PG19 runtime path, concurrent activation/idempotency and tenant/org isolation under paired FORCE RLS, plus encrypted SQLite restart, populated upgrade and foreign-key verification.

### P4.5b (Dual-DB RU+Overlay+AE Pack Activation & Golden Runner) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `crates/aifina-rs/crates/aifina-ci/src/statutory_gate.rs:53`: extend 20 VAT vectors + reg-77/AE-DU quotes to all 136 P04 vectors, 15 overlays, AE CT/SBR/RCM WIT ops, offline XSD/CEL, and 15 property/savepoint checks.
- `[PASS-2]` `crates/aifina-rs/crates/aifina-ci/tests/holding_ru_ae_golden_parity.rs:5`: execute live TestPg19 + SQLite3MC restart/upgrade/FK, concurrent activation, and `axioma_app` Paired FORCE RLS negative isolation suites.

### P4.6a Law Watch and RegCloud

- [PASS-2: CLOSED W3.1b sha=317482aa] P4.6a · `crates/aifina-rs/crates/aifina-schema-gen/src/regcloud_tables.rs:1`. Exercise upgrades, restart and cross-organization RLS/FK enforcement once slice b installs the migrations.
- [PASS-2] P4.6a · `crates/axioma-content-watch-worker/src/release_policy.rs:1`. Domain independent-reader, 500-profile regional polygon, queue/quorum, breaker (live consecutive-rejection latching vs legacy rolling 2/20 spec) and TUF release-policy boundaries closed in W3.1a; persisted evidence from execution adapters remains open for W3.1c.

### P4.6a (Law Watch / RegCloud Pure Core & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2]` `packs/ru/connector/src/law_watch/{mod.rs,release.rs}`: persisted TUF cryptographic signature verification boundaries remain open for W3.1c (domain host/quote/quorum/breaker/release-policy boundaries closed in W3.1a).
- `[PASS-2: CLOSED W3.1b sha=317482aa]` `crates/aifina-rs/crates/aifina-schema-gen/src/regcloud_tables.rs`: execute live PG19 Paired FORCE RLS + SQLite3MC migration/restart/FK isolation in W3.1b (`aifina-tax/src/domain/amendment.rs` superseded bitemporal, error-precedence, signed-delta, currency-mismatch, overflow, and safe-harbor matrices closed in W3.1a).

### P4.6b Law Watch installation and publisher

- [PASS-2: CLOSED W3.1b sha=317482aa] P4.6b §6b.4 · `crates/aifina-rs/crates/aifina-tax/src/adapters/amendments.rs:1`. Verify PostgreSQL 19 and SQLite3MC upgrades, restart and response-loss replay, composite FKs, role isolation, concurrent imports and rollback against populated installations.
- [PASS-2] P4.6b §6b.5 · `packs/ru/connector/worker/src/main.rs:1`. Exercise the deployed six-feed service, independent provider binaries, hardware-backed threshold rotation, expiry/rollback and historical receipt replay after revocation. Compare canonical evidence across both stores.

### P4.6b (RegCloud / Law Watch Dual-DB Wiring & Worker) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W3.2a sha=d098d85b]` `crates/aifina-rs/crates/aifina-api/src/routes/tax_regcontent.rs`: run PG19 + SQLite3MC populated upgrade/restart/FK, `axioma_app` Paired FORCE RLS negative isolation, concurrent `apply-bundle`, and lost-response replay matrices.
- `[PASS-2: CLOSED W3.2a sha=d098d85b]` `packs/ru/connector/worker/src/lib.rs`: exercise full 6-feed sandbox E2E, SQL row persistence into `regcloud_*` tables + `RevokedPackImpactScanner` `revocationAdvisory` wiring, and YubiKey `1-of-2 -> 2-of-3` TUF rotation/expiry.

### P4.7a statutory submission core

- [PASS-2: DEV-HARDENED W3.2b sha=b08c91af] P4.7a · `packs/ru/wasm/src/declarations/xml_return_compiler.rs:1` and `packs/ru/connector/src/tks/demand_504_builder.rs:1`. Verify statutory XML against the authority XSD inventory, large books, amended returns and the signed production calendar. Exercise the authority-specific MChD signature/authorization matrix with the submission adapter.
- [PASS-2: CLOSED W3.2c sha=b60e732c] P4.7a · `crates/aifina-rs/crates/aifina-schema-gen/src/ru_tks_tables.rs:1`. Verify populated upgrades, restart, concurrent deduplication and tenant isolation on PostgreSQL 19 and SQLite3MC with the slice-b adapters.

### P4.7a (TKS, KND Declarations, MChD & ON_OTTRNDS 5.04 Pure Core & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: DEV-HARDENED W3.2b sha=b08c91af]` `packs/ru/wasm/src/declarations/xml_return_compiler.rs` & `packs/ru/connector/src/tks/demand_504_builder.rs`: validate emitted KND/ON_OTTRNDS Windows-1251 XML against official FNS XSDs, >2000-row multi-chunk streams, and signed `.atcp` calendar/MChD signature matrices.
- `[PASS-2: CLOSED W3.3a sha=15f5b16a]` `crates/aifina-rs/crates/aifina-schema-gen/src/ru_tks_tables.rs`: run live PG19 Paired FORCE RLS/WORM + SQLite3MC populated 0017 upgrade, restart, FK, and concurrent dedup suites once P4.7b adapters land.

- [PASS-2: DEV-HARDENED W3.3c sha=0018c0ad — external SKZI/TKS sandbox release-ops open] P4.7b · `packs/ru/connector/src/tks/delivery.rs:1` — exercise E2E-11 against operator sandboxes and certified SKZI, six authoritative XSDs, MChD authority/expiry, XXE/CEL/AI refusals, retention and primary outage with lost ACK.
- [PASS-2: CLOSED W3.3a sha=15f5b16a] P4.7b · `crates/aifina-rs/crates/aifina-store-pg/src/adapters/ru_tks/mod.rs:1` and the SQLite counterpart — populated upgrade/restart, FK inspection, paired RLS across tenants, concurrent claims/replay and writer handover with an unresolved operator receipt.

### P4.7b (TKS Submission Outbox, HumanActorProof, PDF417 & ENS Wiring) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: DEV-HARDENED W3.3c sha=0018c0ad — external SKZI/TKS sandbox release-ops open]` `packs/ru/connector/src/tks/{delivery.rs,submission_orchestrator.rs}`: run full E2E-11 (6 official FNS XSDs + uppsala shadow diff, Astral->Kontur 503 failover, inbound demand persistence/dedup, MChD/SKZI & XXE negative matrix).
- `[PASS-2: CLOSED W3.3a sha=15f5b16a]` `crates/aifina-rs/crates/aifina-store-{pg,sqlite}/src/adapters/ru_tks/mod.rs`: run live PG19 Paired FORCE RLS (`axioma_app`) + SQLite3MC populated upgrade/restart, FK check, concurrent claim/replay, and writer-handover lost-ACK suites.
- `[PASS-2]` `packs/ru`: refresh legacy AUSN test expected WASM digest after P4.7a WASM rebuild.

### P5.1a — Bank connectors and treasury

- [PASS-2: CLOSED W4.1b sha=b6104935] P5.1a · `crates/aifina-rs/crates/aifina-schema-gen/src/bank_tables.rs:14` — verify populated upgrades, cross-tenant enforcement and restart on PostgreSQL 19 and SQLite3MC when the store adapters land in P5.1b.
- [PASS-2: CLOSED W4.1b sha=b6104935] P5.1a · `crates/aifina-rs/crates/aifina-treasury/src/oauth_fencing.rs:4` and `packs/ru/connector/bank/src/lib.rs:1` — exercise refresh races with persisted leases/CAS and check provider wire fixtures, webhook verification and egress through the production adapters in P5.1b.

### P5.1a (Bank Connectors, Treasury OAuth Fencing & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W4.1a]` `packs/ru/transport-bank/src/{provider_fixtures.rs,boundary_tests.rs}` & `crates/aifina-store-sqlite/src/engines/bank/profile_conformance_tests.rs`: six distinct redacted wire-fixture decoders (`tochka`, `tbank`, `alfa`, `modulbank`, `sber_gost`, `vtb_cbr_fapi`), cross-profile & raw-body rejection, Tochka 32/36 rail matrix, T-Bank Moscow `[22:00,03:00)`, Alfa `0/1/2`, Modulbank statuses, Sber 32-hex `RqUID` + unsigned `CREATED`, VTB/CBR FAPI PKCE S256 (`42/43/128/129`, RFC vector), NSPK QR (`now-1/now/now+1`, checked ms overflow), and active store decoder parity + zero-egress refusal verified by W4.1a scoped card gate.
- `[PASS-2: CLOSED W4.1b sha=b6104935]` `crates/aifina-rs/crates/aifina-schema-gen/src/bank_tables.rs:14`: verify checked-in PG19/SQLite3MC upgrade migrations, live `axioma_app` Paired FORCE RLS isolation, restart/FK checks, and persisted CAS refresh-lease races.

- [PASS-2: CLOSED W4.1c sha=d5ec88f3] P5.1b · `packs/ru/connector/bank/src/storage.rs:144` — run the 16-contender refresh matrix, expired leases, delayed acknowledgements, writer handover and PITR. Verify gateway-side reconciliation of an ambiguous single-use exchange before releasing the pending generation.
- [PASS-2: CLOSED W4.2c sha=ce8dd6be] P5.1b · `crates/aifina-rs/crates/aifina-store-pg/src/treasury/mod.rs:1` and SQLite counterpart — populated upgrade/restart, QR and receipt durability, foreign-key inspection and cross-organization reads/writes under live application roles.
- [PASS-2: CLOSED W4.2a sha=58dd3929] P5.1b · `packs/ru/connector/bank/src/webhook_verifier.rs:1` — exercise six provider wire fixtures, provider-native JWT/JWS, source-network and mTLS checks at Proxyma, signing-key rotation and end-to-end redelivery.

### P5.1b (Bank Connectors Dual-DB Wiring, Webhooks & OAuth CAS) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: DEV-HARDENED W4.2b sha=9d2fc514]` `packs/ru/connector/bank/src/{webhook_verifier.rs,storage.rs}`: add provider-native webhook verifiers (RS256/CIDR/SHA1/GOST JWS), restart sweeper for stuck `refresh_pending`/`DISPATCHING` jobs, and positive draft E2E.
- `[PASS-2: CLOSED W4.2c sha=ce8dd6be]` `packs/ru/connector/bank/src/storage.rs`: run 16-task × 1,000 proptest OAuth refresh-fencing race, lease TTL expiry, writer-handover/PITR lost-ACK, and full 6-bank + CBR FAPI wire/429 matrices.
- `[PASS-2: CLOSED W4.2c sha=ce8dd6be]` `crates/aifina-rs/crates/aifina-store-pg/src/treasury/mod.rs`: run live TestPg19 `axioma_app` Paired FORCE RLS cross-org isolation, populated upgrade/restart/FK E2E.

- [PASS-2] P5.2a — `aifina-xml-xsd/src/iso20022_camt_pain.rs:1`, `aifina-treasury/src/dedup.rs:1`, `aifina-schema-gen/src/bank_statement_tables.rs:1`. Extend bank/vendor format, identity-conflict, closed-day and restriction boundary matrices. Verify generated DDL through upgrade/restart, tenant isolation and concurrent replay in the adapter slice.

### P5.2a (Bank Statement Import: 1CClientBankExchange, ISO 20022, Dedup, Categorizer & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W4.3a]` `crates/aifina-xml-xsd/src/{iso20022_camt_pain.rs,iso20022_camt_pain/party.rs,encoding_1c.rs,encoding_1c/client_bank.rs}`: extracted `RltdPties` opposite counterparty (`Dbtr` for credit, `Cdtr` for debit, direct or via `Pty`) and textual tax-scheme IDs (`TXID`/`INN`, trimmed, leading zeros retained) with cross-`TxDtls` conflict/ambiguity rejection before remittance normalization (`camt_extracts_opposite_party_direct_wrapped_and_prefixed`, `camt_excludes_non_tax_ids_refs_and_handles_empty_elements`, `camt_rejects_conflicting_identities_without_partial_batch`, `camt_rejects_boundary_format_safety_and_amount_errors`, `client_bank_encoding_distinguishes_stale_directive_and_mismatches`, `client_bank_extracts_credit_and_debit_counterparties_and_retains_checks`, `client_bank_rejects_malformed_account_date_and_amount_cases`; verified by `tools/bin/card-gate.sh -p aifina-xml-xsd --base b8e3df05 --max-added-loc 1100 --max-file-loc 480`).
- `[PASS-2]` `crates/aifina-rs/crates/aifina-treasury/src/dedup.rs:85`: exercise incremental partial-batch `occurrence_seq` seeding against persisted prior rows and `EXPIRED_HOLD` persistence mapping.
- `[PASS-2]` `crates/aifina-rs/crates/aifina-schema-gen/src/bank_statement_tables.rs:17`: execute live PG19 `axioma_app` Paired FORCE RLS, SQLite3MC upgrade/restart/FK, and concurrent replay suites.

- [PASS-2] P5.2b §6b.4–5 — `packs/ru/connector/bank/src/statement/mod.rs:1`. Run E2E-13 (88,510,000 minor), PG19 and SQLite3MC restart/upgrade, indexes/FKs, two-org RLS, concurrent poll/file, rollback and lost-ack matrices. Cover partial poll occurrence ordering and cross-date holds with the slice-a engine.
- [PASS-2: CLOSED W4.4a sha=dd1a0f1e] P5.2b — `crates/aifina-rs/crates/aifina-parser-sandbox/src/bank_statement_worker.rs:1`. Extend closed-day evidence beyond single-day 1C account balances to multi-day files and CAMT OPBD/CLBD. Check ledger mapping and multi-currency reconciliation on both engines.
- [PASS-2] P5.2b — `packs/ru/connector/bank/src/statement/model.rs:1`. Exercise deployed classifier compatibility, malformed replies, timeout and changing approvals across transports. [PASS-2: DEV-HARDENED W4.4b — live AIFINA_BANK_MODEL_ADDR release-ops open]

### P5.2b (Bank Statement Import Dual-DB Wiring & Categorizer) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W4.4c sha=221fd9bb]` `packs/ru/connector/bank/src/statement/mod.rs:146`: run live PG19 Paired FORCE RLS 2-org isolation, PG19/SQLite3MC restart/upgrade/FK, full E2E-13 (88510000 minor), concurrent poll/import/lost-ACK, and partial-poll `occurrence_seq` suites.
- `[PASS-2: CLOSED W4.4b sha=6c69114c]` `crates/aifina-rs/crates/aifina-parser-sandbox/src/bank_statement_worker.rs:52` & `packs/ru/connector/bank/src/statement/draft.rs:83`: extend closed-day balance extraction to multi-day 1C and CAMT OPBD/CLBD, plus full `RuleFacts` priority 10–50 pack wiring and classifier fault/timeout matrix.

- [PASS-2: CLOSED W4.4c sha=221fd9bb] P5.3a — `packs/ru/connector/bank/src/order_58n_builder.rs:180` (payment smoke test) and `crates/aifina-rs/crates/aifina-schema-gen/src/payment_order_table.rs:61` (DDL smoke test). Extend checksum, withholding and edited-order boundary coverage and verify live tenant isolation and upgrade/restart behavior when the store and transport adapters land.

### P5.3a (Payment Orders 58n, Draft-Only Enforcer, Payee Preflight & Schema) — [PASS-1: CORE] Deferred [PASS-2] Notes
- `[PASS-2: CLOSED W4.5a sha=faff893a]` `packs/ru/connector/bank/src/order_58n_builder.rs:83`: expand non-ENP/SFR custom 102/105/22 overrides, field-24 length/multi-marker prefix boundaries, and SQL digit-regex checks.
- `[PASS-2: CLOSED W4.5b sha=9c6a1825]` `crates/aifina-rs/crates/aifina-schema-gen/src/payment_order_table.rs:12`: verify live PG19 Paired FORCE RLS + SQLite3MC upgrade/restart/FK and runtime `BankConnectorPort` egress wiring.

- [PASS-2: CLOSED W4.5b sha=9c6a1825] P5.3b §6b.4 — `crates/aifina-rs/crates/aifina-store-pg/src/treasury/mod.rs:1` and the matching SQLite opener. Exercise populated upgrade and restart, SQLite foreign-key inspection, cross-dialect CHECK parity and application-role isolation.
- [PASS-2: CLOSED W4.5b sha=9c6a1825] P5.3b §6b.5 — `packs/ru/connector/bank/src/payment_orders.rs:188` and `packs/ru/connector/bank/src/proxyma.rs:1`. Exercise concurrent submissions, lost acknowledgements and recovery, settlement exclusively from statements, and the full MFA, registry and egress refusal matrices.
- **[PASS-2: CLOSED W4.5c sha=cb0c94f5] P5.4a (Acquiring Reconciliation Core):** Reconcile full §3 signed-payout reserve/carry-forward/channel columns & 1a..1d QRC/BNPL/120s matching rules, N:1 UPD 68.02 deduction & USN no-credit/55.04 rules, §6a.4 (18 family-09 statutory vectors + 1000 proptest runs), §6b.4 Dual-DB restart/RLS E2E, and `MIGRATION_TABLE_DAG` sync for `bnk_statement_*` / acquiring tables.
- **[PASS-2] P5.4b §6b.4** (`packs/ru/connector/bank/src/acquiring/mod.rs:1`, `crates/aifina-rs/crates/aifina-xml-xsd/src/acquiring_registry_parser.rs:1`). Exercise PG19 restart and encrypted SQLite reopen, predecessor upgrades and composite foreign keys, tenant/RLS denials, concurrent finalization, rollback/lost-response replay, direct invalid payout and exempt-VAT inserts, and production-size parser quota boundaries. §6a.4 statutory and solver matrices remain tracked above.

- [PASS-2] P5.5a — `crates/aifina-rs/crates/aifina-treasury/src/payment_request.rs:312` (`settle`) and `financial_contracts.rs:72`. Exercise concurrent reservation/settlement replay and contractual rounding/day-count boundaries across all seven instruments.
- [PASS-2] P5.5a — `crates/aifina-rs/crates/aifina-schema-gen/src/treasury_tables.rs:89`. Exercise PG19 application-role isolation, SQLite3MC reopen, and populated upgrade/foreign-key parity through the slice b adapters.
- **[PASS-2] P5.5a (Treasury Core):** Exercise all 7 contract-kind rounding/day-count boundary matrices, concurrent reservation/settlement replay, and live PG19 FORCE RLS (`axioma_app`) + SQLite3MC upgrade/restart/FK suites once P5.5b adapters land.

- [PASS-2] P5.5b — `packs/ru/connector/bank/src/treasury_requests.rs` and both `src/treasury/treasury_repo.rs` adapters. Run the §6b.3 live PG19 and file-backed SQLite3MC upgrade, restart and FK matrix. Check statement replay, failure between reservation and audit, direct BEC CHECK, cross-organization and sensitive-article isolation through SQL and HTTP, and 20 concurrent requests against one budget line.
- [PASS-2: CLOSED W4.7c sha=d095411a] P5.6a — `crates/aifina-rs/crates/aifina-schema-gen/src/treasury_tables.rs:16`. Verify snapshot isolation under the PG application role and SQLite3MC upgrade/reopen through the persistence adapters.
- [PASS-2: CLOSED W4.7b sha=30896ba6] P5.6a — `crates/aifina-rs/crates/aifina-treasury/src/forecast/cash_gap_engine.rs:10`. Extend boundary coverage for aggregate overflow, overlapping commitments, and production calendar overrides when wiring the forecast data sources.
- **[PASS-2: CLOSED W4.7b sha=30896ba6] P5.6a (Cash Forecast & ENS Reserve Core):** Verify live PG19 FORCE RLS (`axioma_app`) + SQLite3MC upgrade/reopen persistence adapters, aggregate `i64` overflow boundaries, overlapping commitment dedup, and production work-calendar feeds in PASS-2.

- [PASS-2: CLOSED W4.7c sha=d095411a] P5.6b §6b.3 — `packs/ru/connector/bank/src/ru_ens_piggy_bank.rs:24`. Compare PG19 and SQLite3MC daily-series hashes after reopen and populated upgrades in Asia/Kamchatka, including June 29 and December 30 statutory dates and SQLite foreign keys.
- [PASS-2: CLOSED W4.7c sha=d095411a] P5.6b §6b.4 — `packs/ru/connector/bank/src/forecast/mod.rs:39`. Exercise concurrent generation, receipt replay, rollback, and cross-tenant/org reads and writes as axioma_app and through the native host.

## Первичные документы

- [PASS-2] P6.1a — `crates/aifina-rs/crates/aifina-docs/src/ports.rs:7`. Проверить транзакционные адаптеры на повтор команды, одновременную запись, блокировку проведённого документа и чужие ссылки. Для лимита наличных проверить блокировку накопленной суммы по договору.
- [PASS-2] P6.1a — `crates/aifina-rs/crates/aifina-schema-gen/src/primary_doc_tables.rs:28`. На существующих базах проверить обновление, перезапуск, составные внешние ключи SQLite и изоляцию двух организаций под ролью axioma_app в PG19.
- **[PASS-2] P6.1a (Primary Docs Core + Schema):** Exercise live PG19 FORCE RLS (`axioma_app`) + SQLite3MC upgrade/reopen/composite-FK suites, idempotent command replay/concurrency, posted-doc mutation locks, and agreement-level cumulative cash-limit locking once P6.1b storage adapters land.
- [PASS-2] P6.1b §6b.3 — `crates/aifina-rs/crates/aifina-docs/src/transaction.rs:20`. Verify populated PG19/SQLite3MC upgrades, reopen and foreign keys, Paired FORCE RLS, concurrent posting and lost-response replay against identical document and movement hashes.
- [PASS-2] P6.1b §6b.4 — `packs/ru/connector/src/upd_503_ukd_502.rs:1`. Run E2E-07 (11а/7а and РНПТ), title goldens, shadow uppsala, XXE/archive rejection, signed pack reproducibility, veraPDF A-2u/A-3u, extraction of source XML and detached signatures, byte determinism and latency.
- [PASS-2: DEV-HARDENED W5.2a sha=6849cee3] P6.2a — `packs/ru/connector/src/universal_messages_us.rs:1`. Verify operator XML samples against the deployed schemas for all seven codes during adapter integration.
- [PASS-2] P6.2a — `crates/aifina-rs/crates/aifina-schema-gen/src/edo_tables.rs:1`. Exercise populated upgrades, cursor replay and concurrent envelope insertion on SQLite3MC and PG19, including cross-org denial as axioma_app.
- **[PASS-2: CLOSED W5.2a sha=6849cee3] P6.2a (EDO Provider Port & US Cutoff Core):** Verify deployed operator XSD samples for all 7 US codes and exercise live PG19 FORCE RLS (`axioma_app`) + SQLite3MC populated upgrades, cursor replay, and concurrent envelope insertion once P6.2b storage/adapters land.
- [PASS-2] P6.2b §6b.4 — `packs/ru/connector/src/edo_sync_worker.rs:1`. Run the 500-trace provider matrix with inter-attachment custody failure, post-send timeout, concurrent replay and Diadoc Shelf chunking. Exercise configured operator schemas, signed title and legacy-receipt pairs, GIS transport titles and the offline spool against deployment fixtures.
- [PASS-2] P6.2b §6b.5 — `crates/aifina-rs/crates/aifina-store-sqlite/src/edo_repo.rs:1` and the PG counterpart. Verify populated upgrades, composite foreign keys, tenant isolation as axioma_app and recovery of pending effects and cursors after restart through production CQRS.
- [PASS-2] P6.3a — `crates/aifina-rs/crates/aifina-crypto-gost/src/detached_signature.rs:1`. Exercise certified SKZI, MFA and registry adapters with live TSP/OCSP and archived evidence. Verify durable one-time claims, queue recovery, populated upgrades and tenant isolation on SQLite3MC and PG19.
- **[PASS-2] P6.3a (Split GOST UKEP & MChD 003 Core):** Exercise certified SKZI/TSP/OCSP, MFA & CPRR registry adapters, durable one-time replay claims/queue recovery across restart, and live PG19 FORCE RLS + SQLite3MC populated upgrades.
- [PASS-2] P6.3b §6b.4 — `packs/ru/connector/src/ukep/mod.rs:1`. Exercise populated PG19 and SQLite3MC upgrades and reopening, composite FKs, cross-tenant read/write denial, concurrent challenge claims, and enhancement queue recovery after interruption.
- [PASS-2] P6.3b §6b.5 — `crates/aifina-rs/crates/aifina-client-bridge/src/core/ukep.rs:1`. Verify PKCS#11/NFC/DSS and nmcades/loopback on target devices, Origin/JWS binding, PIN isolation and zeroization, Flutter/strict TS and licensed E2E-15 with live CPRR, TSP and OCSP.
- [PASS-2] P6.4a — `crates/aifina-rs/crates/aifina-docs/src/ocr/xpia_orchestrator.rs:70`. Exercise the production malware-verdict, QR/PDF decoder, Docling and audit adapters with mixed-page documents and quota failures. Verify catalog lookups and concurrent EDO attachment through the storage adapters.
- [PASS-2] P6.4a — `crates/aifina-rs/crates/aifina-schema-gen/src/primary_doc_tables.rs:19`. Exercise populated SQLite3MC/PG19 upgrade and restart, cross-tenant foreign keys and paired policy isolation as axioma_app.
- **[PASS-2] P6.4a (XPIA-Safe OCR & BEC Antifraud Core):** Exercise production malware/QR/PDF/Docling/audit and catalog/storage adapters (mixed-page quotas, concurrent EDO attachment) plus live PG19 FORCE RLS (`axioma_app`) and SQLite3MC populated upgrades/restarts.
- [PASS-2] P6.4b §6b.3 — `packs/ru/connector/src/ocr/storage.rs:78`. Exercise populated SQLite3MC/PG19 upgrades, FK inspection, restart/replay, concurrent intake and attach, rollback and cross-org writes under axioma_app.
- [PASS-2] P6.4b §6b.4 — `packs/ru/connector/src/ocr/docling.rs:120`. Run F15 with deployed OCR models and all three workbook formats. Verify durable rejection audits and E2E-15 scan/EDO in both arrival orders, signed original VAT release, rounding adjustment and payment quarantine.
- [PASS-2] P6.5a — `crates/aifina-rs/crates/aifina-schema-gen/src/archive_tables.rs:1`. The additive archive upgrade is wired in both store adapters. Verify populated upgrades, tenant isolation, concurrent hold extension, deduplication and restart through the command/query entrypoints.
- [PASS-2] P6.5a — `packs/ru/connector/src/on_docnpno_503_knd1184076.rs:1`. Validate the deployed form renderer with the official ON_DOCNPNO 5.03 XSD and operator fixtures. Exercise proof-gated submission and licensed SKZI restamping over archived originals.
- [PASS-2] P6.5b H1–H2 · `packs/ru/connector/src/archive/mod.rs:1`. Exercise all retention events and contested holds, consent withdrawal, byte-preserving PII shred, populated SQLite3MC/PG19 upgrade, restart, backup rollback, tenant isolation and concurrent writers.
- [PASS-2] P6.5b H3–H4 · `packs/ru/connector/src/archive/restamp.rs:1` and `package.rs:1`. Run licensed CryptCP/TSA rollover and outage recovery with real detached evidence, and official offline XSD/uppsala parity with operator PDO, mandate/revocation, deadline, prior-file and 95 MiB scan fixtures.
- [PASS-2] P6.6a — `crates/aifina-rs/crates/aifina-schema-gen/src/asset_tables.rs:1`. Verify populated SQLite3MC and PG19 upgrades, restart, concurrent supersession and live tenant isolation when the store adapters land.
- [PASS-2] P6.6a — `crates/aifina-rs/crates/aifina-assets/src/temporal_revision.rs:1`. Exercise the full estimate, production and valuation boundary matrix and replay disposal through the transactional outbox.
- **[PASS-2: CLOSED W5.6a sha=4f76d9a8] P6.6a (FSBU 6/14/26 Assets Core):** Populated SQLite3MC/PG19 upgrades, restart/concurrent supersession, live PG19 RLS isolation, transactional outbox disposal replay, and full valuation/production boundary matrix deferred to PASS-2.
- [PASS-2: CLOSED W5.6a sha=4f76d9a8] P6.6b H2 — `packs/ru/connector/src/assets_repo/revision.rs:88`. Verify populated PG19/SQLite3MC upgrades, FKs, tenant isolation, concurrent supersession, adjacent and unbounded intervals, T11 parity and historical reads.
- [PASS-2: CLOSED W5.6a sha=4f76d9a8] P6.6b H3 — `packs/ru/connector/src/assets_repo/close.rs:1`. Interrupt and replay close and disposal across a restart, verify ledger, outbox, archive holds, PBU 18 channels and lawful proportional VAT.
- [PASS-2: CLOSED W5.6b sha=592d0d85] P6.7a — `crates/aifina-rs/crates/aifina-schema-gen/src/lease_tables.rs:1`. Verify populated SQLite3MC/PG19 upgrades, live tenant isolation and atomic posting/replay with the lease adapters. Extend dated-yield and prospective revision boundary matrices.
- [PASS-2: CLOSED W5.6c sha=c411c307] P6.7b §6b.3–4 — `packs/ru/connector/src/assets_repo/lease/persistence.rs:1`. Run the full 36-period vector on PG19 and reopened SQLite3MC, populated upgrade/FK and live FORCE RLS isolation checks. Cover M13 partial surrender, M24 statutory subaccount/deferred-tax reconciliation, concurrent accrual/revision, injected failure and restart recovery.
- **[PASS-2] P6.8a / P6.8 §6a.4:** `crates/aifina-rs/crates/aifina-assets/src/bfo_balancer/thousand_rub_balancer.rs:17` — 2,000 balanced cases covering signed boundaries, frozen and zero plugs, permutations and three-date equity margins.
- **[PASS-2: CLOSED W5.7b sha=d11db24c] P6.8 §6b.3:** `packs/ru/connector/src/bfo_0710099_v511.rs:57` — expand the capital-contribution profile to full and simplified corpus, audit attachments, gross classified cash flows and comprehensive GL mappings. Run mirror/shadow validation, reproducible pack build and veraPDF.
- **[PASS-2: CLOSED W5.7b sha=d11db24c] P6.8 §6b.4:** `packs/ru/connector/src/bfo/mod.rs:100` — verify PG19/SQLite3MC restart, upgrades and FKs, concurrent generation/sealing, custody retry, persistent holds, replay and cross-tenant enforcement.
- [PASS-2] P7.1a — `crates/aifina-rs/crates/aifina-schema-gen/src/analytics_tables.rs:1`. Verify populated SQLite3MC/PG19 upgrades, live direction and sensitivity policies, replay and consistent snapshots with the storage adapters.
- **[PASS-2] P7.1a (SKD2 SemanticQuery & RPT Rollups Core):** Defer populated PG19/SQLite3MC stripe upgrades, live direction/sensitivity FORCE RLS enforcement, snapshot tail-merge replay, and full boundary matrices to PASS-2.
- [PASS-2: CLOSED W5.8a sha=dc7aaa2c] P7.1b — `aifina-store-pg/src/adapters/journal/analytics.rs:1` and the SQLite journal adapter. Run §6b.4 populated upgrades, FK inspection, backdating, concurrent/out-of-order commits, crash replay, XOR reconciliation and dual-engine canonical parity.
- [PASS-2] P7.1b — `aifina-store-pg/sql/universal_journal/05_projections.sql:1`. Run §6b.5 live tenant/direction RLS, overlapping-scope disclosure, failed audit commit, standby timeout/primary fallback and EXPLAIN limits under the runtime role. Record the 10M-row cold/warm p95 protocol.
- [PASS-2] P7.2a — `crates/aifina-rs/crates/aifina-analytics/src/reports/mod.rs:1` and `aifina-schema-gen/src/analytics_tables.rs:1`. Verify the report adapters against populated SQLite3MC/PG19, including live RLS, report-to-journal drilldown across permission changes, concurrent posting and watermark replay.
- **[PASS-2] P7.2a (Statutory & Mgmt Reports Core):** Wire SemanticQuery storage adapters and verify populated PG19/SQLite3MC live FORCE RLS, permission-change drilldown, concurrent posting, and watermark replay.
- [PASS-2] P7.2b §6b.3 — `aifina-store-pg/src/adapters/reports.rs:1` and `aifina-store-sqlite/src/adapters/reports.rs:1`. Compare canonical responses after encrypted restart and populated schema upgrade, verify foreign keys, concurrent posting and retries, live PG tenant/direction RLS, contour thresholds and claim-check permissions.
- [PASS-2] P7.2b §6b.4 — `aifina-api/src/routes/reports.rs:1`, `aifina-render/src/skd_pivot_xlsx.rs:1` and `packs/ru/connector/src/reports/reconciliation_act_501.rs:1`. Measure 250k-row XLSX memory and round trip, segmented PDF/A-2u conformance, RU statutory goldens, interrupted delivery and lease replay, and the 150 ms drilldown target. Host-session tokens expire on process restart.
- **[PASS-2] P7.3a (AxDataGrid 100k Core):** Bind concrete zstd/BLAKE3 host codecs, wire SemanticQuery/CommandBus/UiSchemaProvider transport adapters, expand TSV/schema boundary matrices, and run 100k-row UI benchmarks.

- [PASS-2] P7.3b · `apps/aifina-client/lib/src/grid/ax_data_grid.dart:1` and `apps/aifina-web/src/grid/AfDataGrid.tsx:1` · §6b.3. Profile 150k/1M rows with random seeks, bounded caches, scroll scaling, full pivot/keyboard, IME and reordered failures.
- [PASS-2] P7.3b · `crates/aifina-rs/crates/aifina-studio/src/adapters/grid_window.rs:1` · §6b.4. Compare PG19 and encrypted SQLite across restart, upgrade and concurrent writers, including sealed projections and RLS.
- **[PASS-2] P7.4a (Dual Persona AXF Core):** Defer multi-outflow near-term ENP partial-credit boundary matrix and live UiSchemaProvider/SemanticQuery adapter + thin-renderer E2E wiring to PASS-2.
- [PASS-2] P7.4b §6b.3 — apps/aifina-client/lib/src/shell/af_dual_persona_shell.dart:1 and apps/aifina-web/src/workbench/DetailSplitDocWorkbench.tsx:1. Measure the ten-document keyboard trace, 50 ms advance, 300 ms p95 paint and 10 s cold offline cockpit. Exercise MDI eviction, bookmarks, mobile layout and device-bound bank proof.
- [PASS-2] P7.4b §6b.4 — crates/aifina-rs/crates/aifina-docs/src/workbench.rs:1. Exercise disconnect before/after commit, same-key replay, duplicate/out-of-order receipts, RFC 9457 edit recovery, SQLite restart/upgrade and concurrent PostgreSQL 19 tenant isolation.
- [PASS-2] P7.5a · `crates/aifina-rs/crates/aifina-schema-gen/src/metadata_tables/studio.rs:13` · Exercise installed SQLite and PostgreSQL scope isolation, upgrades, concurrent head CAS and immutable revision replay with the store adapters.
- [PASS-2] P7.5a · `crates/aifina-rs/crates/aifina-studio/src/application/publish_gatekeeper.rs:1` · Extend the fast admission cases to large dependency graphs, historical promotion sequences and multi-module overlay conflicts.
- **[PASS-2] P7.5a (Studio IR v2 & Zero-DDL CST Core):** Store adapters are wired in P7.5b. Concurrent head CAS/upgrade/RLS isolation E2E and large-graph/multi-module overlay conflict matrices remain for PASS-2.
- [PASS-2] P7.5b §6b.4–6 · `crates/aifina-rs/crates/aifina-store-pg/src/adapters/metadata/studio_index.rs:1` · Exercise PG19 and encrypted SQLite upgrade/restart, parent FKs, concurrent publish/rollback, invalid index cleanup and retry under locking, RLS/FLS and disclosure thresholds. Measure publish/rollback latency and verify both canvas slots, OpenAPI and DocEvent projections after rollback.
- [PASS-2] P7.6a · `crates/aifina-rs/crates/aifina-studio/src/hooks/savepoint_hook_dispatcher.rs:1` · Slice b owns transaction-bound PG19/SQLite adapters, outbox, API and renderer wiring. Exercise rollback, restart and concurrent circuit probes across those adapters.
- [PASS-2: CLOSED W5.11b sha=e95421e2] P7.6a · `crates/aifina-rs/crates/aifina-wasm-host/src/posting_sandbox.rs:1` · Stress the shared epoch ticker under contention and exercise guest resource limits across concurrent posting workers.
- **[PASS-2: CLOSED W5.11b sha=e95421e2] P7.6a (Studio WASM Hooks & AST Patcher Core):** Exercise concurrent HalfOpen circuit probes, multi-worker epoch/resource contention, broader AST/YAML patch operations, and Slice P7.6b PG19/SQLite TX/outbox/API wiring.

- [PASS-2] P7.6b §6b.4 — `aifina-store-sqlite/src/adapters/metadata/posting_hooks.rs` and the PG TenantTx adapter. Exercise F11, epoch retry with the same receipt key, FK/connection integrity, restart/upgrade, concurrent posting and two-tenant FORCE RLS on PG19 and file-backed SQLite3MC. Verify outbound circuit thresholds and recovery under concurrent requests.
- [PASS-2: CLOSED W5.12b sha=e102247e] P7.6b §6b.5 — `aifina-studio/src/application/overlay_sandbox.rs`, `AfWebViewSlot.tsx` and `af_webview_slot.dart`. Extend forbidden-patch and PII tests, browser CSP/navigation/Tab matrices and native platform WebView confinement checks.

## P7.7a · FAST_CORE

- [PASS-2: CLOSED W6.1b sha=4fb607b8] P7.7a, `crates/aifina-rs/crates/aifina-migration/src/ingest/afmig_adapter.rs:1`. Slice b connects verified PII member references to custody and the encrypted vault, and exercises extractor and sandbox ingestion.
- [PASS-2: CLOSED W6.1c sha=7c4ba273] P7.7a, `crates/aifina-rs/crates/aifina-migration/src/ingest/source_adapter.rs:1`. Slice b covers CommandBus persistence, bridge wiring, and tenant-local replay across SQLite and PG19 restarts.
- **[PASS-2: CLOSED W6.1b sha=4fb607b8] P7.7a (1C Extractor & AFmig Core):** Defer Slice b EPF/sandbox/PII-vault custody handoff and CommandBus PG19+SQLite restart suites plus non-2-decimal currency scale and XLSX subconto boundary matrices.

## P7.7b · FAST_CORE

- [PASS-2: CLOSED W6.1c sha=7c4ba273] P7.7b, `crates/aifina-rs/crates/aifina-store-pg/src/adapters/migration_ingest.rs:1`. Run §6b.4 across all channels and topologies on PG19 as axioma_app and file-backed SQLite3MC. Cover FK upgrade, restart/replay, concurrent dedup, cross-tenant denial, and vault parity.
- [PASS-2: DEV-HARDENED W6.1b sha=4fb607b8] P7.7b, `tools/1c-extractor/bin/aifina-batch-dump.sh:1`. Run §6b.5 with 1C Designer, representative donor configurations, isolated workers, and the complete card gate. Unsupported configuration-specific subledgers declare their adapter status in the manifest.

- [PASS-2: CLOSED W6.2a sha=1227b6c6] P7.8a §6a.4 — `crates/aifina-rs/crates/aifina-migration/src/reconcile/three_gate_service.rs:1`. Cover dirty donor data, tax differences, foreign currencies, rounding boundaries, privacy and 500k-row memory use.
- [PASS-2: CLOSED W6.2b sha=b0d41389] P7.8b §6b.4 — `crates/aifina-rs/crates/aifina-migration/src/opening/balances.rs:1`. Verify seven nonempty registers on PG19 and encrypted SQLite, historical FX/analytic controls, advance settlement, PDF/A-2u, old DB upgrade/FKs and cross-organization RLS.
- [PASS-2] P7.8b §6b.5 — `crates/aifina-rs/crates/aifina-migration/src/opening/documents.rs:1`. Exercise F12 at 5,000 rows, concurrent revisions, replay after restart, quarterly reports and EnterpriseData 1.20 export against a reference donor. [PASS-2: DEV-HARDENED W6.2b — independent BP 3.0 donor export/import release-ops open]
- [PASS-2: CLOSED W6.2c sha=caf4c598] P8.1b §6b.4, `crates/aifina-rs/crates/aifina-store-pg/src/adapters/agent_events.rs:1` and the SQLite counterpart. Exercise PG19 and file-backed SQLite3MC restart, upgrade/FK inspection, application-role tenant isolation, concurrent duplicate calls and rollback with both production custody implementations.
- [PASS-2: CLOSED W6.2a sha=1227b6c6] P8.1b §6b.4, `crates/aifina-rs/crates/aifina-api/src/mcp/tool_execution.rs:1`. Verify continuous pagination, oversized-result replay and the 1,000-call stateless legacy handshake matrix.
- **[PASS-2: CLOSED W6.3a sha=89dfd625] P8.1a (Stateless MCP 2026-07-28 & 128 Tools Core):** §6a.4 300-tree nested context-key proptest & full token-boundary regex, plugin collision matrix, 50-query disclosure corpus & cursor/watermark tampering deferred to PASS-2.
- [PASS-2] P8.2a, `crates/aifina-rs/crates/aifina-schema-gen/src/agent_tables.rs:1`. Verify upgrades, persisted monotone taint and application-role isolation on PG19 and encrypted SQLite alongside the P8.2b adapters. Exercise concurrent token consumption, replay and TX2 rollback after restart.
- **[PASS-2] P8.2a (2-TX HITL & XPIA Core):** Defer PG19/SQLite3MC populated schema upgrades, persisted monotone taint & axioma_app RLS isolation, concurrent token CAS/replay/TX2 rollback, and Tier-2 requires_mfa HITL delegation matrix to PASS-2.
- [PASS-2] P8.2b §6b.4, `crates/aifina-rs/crates/aifina-store-pg/src/adapters/hitl.rs:1`. Run the 213 conformance vectors, process-death/restart and populated upgrade/FK tests on PG19 and encrypted SQLite. Verify application-role isolation, WORM events and monotone taint across two organizations.
- [PASS-2] P8.2b §6b.5, `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/hitl/transaction.rs:1`. Race lease, epochs, period closure, shared grant and concurrent revisions. Run the signed-source XPIA matrix and measure warmed edit, CLI check and dev latency.

- [PASS-2: CLOSED W6.4a sha=1b233d13] P8.3a — `crates/aifina-rs/crates/aifina-schema-gen/src/scenario_tables.rs:1`. Verify upgrades, cross-tenant FK/RLS enforcement, concurrent receipt insertion and restart/replay against both stores when the transactional adapters land.
- [PASS-2: CLOSED W6.4b sha=186be499] P8.3a — `crates/aifina-rs/crates/aifina-api/src/copilots/sagas/accounting_saga_orchestrator.rs:1`. Exercise crash recovery around the pivot, partial compensation, grant revocation and day-end digest projection through the production CQRS adapters.
- **[PASS-2: CLOSED W6.4b sha=186be499] P8.3a (Scenario Runner Sagas & Tier-3 Bank Autopilot Core):** Defer PG19/SQLite3MC populated schema upgrades, live axioma_app RLS/FK enforcement, concurrent receipt replay, and CQRS saga crash-recovery around pivot to PASS-2.
- [PASS-2: CLOSED W6.4b sha=186be499] P8.3b §6b.4, `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/scenario/mod.rs:1`. Reopen PG19 and encrypted SQLite across commit, pivot and lost ACK. Race execute/resume and competing period closures. Verify cross-period and batch red storno against sealed balances.
- [PASS-2: CLOSED W6.4c sha=bcfaf9e3] P8.3b §6b.5, `crates/aifina-rs/crates/aifina-schema-gen/src/scenario_tables.rs:1`. Verify populated upgrades, SQLite foreign_key_list, live axioma_app read/write isolation and identical tenant-local RRF order, including PG halfvec(512) and SQLite int16 embedding retrieval.
- [PASS-2: DEV-HARDENED W6.5a sha=41c53bcb] P8.4a §6a.4, `crates/aifina-rs/crates/aifina-api/src/copilots/month_close/mod.rs:1`. Run the full golden matrix against issued pack releases, including unavailable rules, threshold boundaries and projection overflow. Exercise adversarial narrative and slot encodings. P8.4b owns CQRS, database preview transactions and UI wiring.
- [PASS-2: CLOSED W6.5b sha=7776db00] P8.4b, `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/reports/copilot.rs`. Compare proposed OSV postings to a complete prospective Stage 0–11 DAG run, including superseded closes and FX revaluation. PASS-1 previews use supplied postings or show the effect of sealed close entries for the selected period.
- [PASS-2: CLOSED W6.5b sha=7776db00] P8.4b, `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/month_close/copilot.rs`. Exercise concurrent schedule replacement, signed pack rollover and old-release replay across both stores. The PASS-1 snapshot combines live precheck facts with period controls supplied through `ledger.month_close.inputs.set`.
- [PASS-2: CLOSED W6.5c sha=329e3bc4] P8.5b, `crates/aifina-rs/crates/aifina-schema-gen/src/legal_tables.rs`. Exercise populated upgrades, live PG19 application-role privileges and concurrent signed imports on both stores. Race registry refreshes and restart after custody sealing, before the receipt commits.

### Assistant metering deployment qualification (PASS-2)

Exercise interrupted Control Plane and pod settlement on PostgreSQL 19 with concurrent sweepers and populated upgrades. Qualify the signed air-gap release targets on supported hardware with the packaged inference service and its real models. The FAST_CORE gate uses the SQLite command bus, receipt fixtures, a local Unix peer and a locked 4 KiB shard.

- [PASS-2: CLOSED W6.5c sha=329e3bc4] P9.1c1 — `aifina-store-pg/src/adapters/finbridge/migration.rs`. Qualify the populated PG19 upgrade and restart with real eight-GUC application-role isolation, FK enforcement and concurrent writers.
- [PASS-2: CLOSED W6.6a sha=d362f714] P9.1c1q §6c1q.5, `aifina-store-pg/src/adapters/finbridge/migration.rs:23`. Run the populated installed-c1 double upgrade on TestPg19, reopen, compare receipts, cutoffs and delivery FKs, and verify eight-GUC application-role denials.
- [PASS-2: CLOSED W6.6a sha=d362f714] P9.1c1g §6c1g.4, `aifina-store-pg/src/adapters/finbridge/migration.rs:27`. Run the populated c1q admin upgrade twice on TestPg19 (0003 blob 4041924c), preserve the added group across reopen, verify conflicting-owner rollback, and exercise lineage and cross-tenant denials as axioma_app.
- [PASS-2: CLOSED W6.6b sha=c06ac0dd] P9.1c1k §6-PASS2, `packs/ru/connector/src/usn/sql/selected_cash_entry.sql:1`. Qualify the selected cash register, replay, cross-tenant denial and transaction rollback under PG19 FORCE RLS and across store restart in the integrated Billium scenario.
- [PASS-2: CLOSED W6.6c sha=4f9a5dec] P9.1c1v-db §6c1v-db.1, `aifina-store-pg/tests/paired_force_rls_and_8guc_isolation/vat_advance.rs:1`. Run the populated double upgrade and reopen on PG19 with the application-role value, grant, cross-org visibility and rollback assertions, including rejection of policy predicate drift on predecessor and current ledgers.
- [PASS-2: CLOSED W6.6c sha=4f9a5dec] P9.1c1v-vat §6c1v-vat.1, `packs/ru/connector/src/vat/rounded_advance.rs` and `gross_clearing.rs`. Repeat the signed SQLite registration, historical replay, mixed settlement and late rollback scenario on PG19 through TenantTx, including contending allocations and cross-tenant RLS. The native/PG bus capture, refund and reversal integration belongs to c2-pin/c2-settle/c2-bus.
- [PASS-2: CLOSED W6.7a sha=bb15bcad] P9.1c2 §6c2.4, `aifina-store-pg/src/adapters/finbridge/apply.rs`. Exercise both signed captures through PgCommandBus under axioma_app on PG19. Verify journal and register rollback at all four failure points, period-close serialization, competing claims across sessions, historical cutoffs and cross-tenant read/write denial after restart.
- [PASS-2: CLOSED W6.7a sha=bb15bcad] P9.1c2-pin §6c2.4, `aifina-store-pg/src/adapters/finbridge/apply.rs`. Repeat the native rounded-zero, combined and split captures under PG19 FORCE RLS, including cash/VAT event identity, booking-date and period lock contention, rollback and historical duplicate delivery after restart.
- [PASS-2: CLOSED W6.7b sha=ba4a8d56] P9.1c2-settle §6c2.1/2/4, `aifina-store-pg/src/adapters/finbridge/settlement_scenario.rs`. Run the compiled signed settlement scenario on a fresh PG19 database with owner and application-role connections. Qualify concurrent clearing, rollback and restart under paired FORCE RLS.
- [PASS-2: CLOSED W6.7c sha=3b3800e6] P9.1c2-other §6c2.1, `aifina-store-pg/src/adapters/finbridge/apply.rs:1`. Run write-off and all three exposure cases on PG19 under the application role. Verify paired FORCE RLS, contention over reserve, advance and bank evidence, and receipt/observation replay after restart.
- [PASS-2: CLOSED W6.7c sha=3b3800e6] P9.1c2-credit §6c2.1/3, `aifina-store-pg/src/adapters/finbridge/apply.rs:1`. Run the signed credit and due-recognition cases on PG19 under paired FORCE RLS, including competing streams, period-close contention, stale residual rollback and restart. The c2-bus comparison precedes activation.
- [PASS-2: CLOSED W6.8a sha=56adc02f] P9.1c2-bus §6c2.1–4, `aifina-store-pg/src/adapters/finbridge/settlement_scenario.rs`. Run each compiled OSNO and USN matrix on a fresh PG19 database using its separate owner and axioma_app runtime connections. Qualify cross-session claims, period-close serialization, historical cutoff reads and restart before live acceptance.
- [PASS-2: CLOSED W6.8a sha=56adc02f] P9.1c2-cash-order §6c2-cash-order.3, `aifina-store-pg/src/adapters/finbridge/settlement_scenario.rs`. Run the extended signed USN matrix on PG19 to verify the April receipt/refund order, bank-date КУДиР, Q2 and Q3 threshold states, replay and transaction rollback.
- [PASS-2] P9.1c3-delivery §6c3-delivery.1–4, `aifina-api/src/workers/finbridge.rs:1`. Qualify the Billium deployment credential and pinned egress against the live sender. Run the shared receipt scenario on PG19 under paired FORCE RLS, including concurrent hosts, Tx2 rollback, receipt retention, failover and restart with a pending ACK. Host activation, reconciliation and Hard Close belong to c3-close. [PASS-2: DEV-HARDENED W6.8b sha=f453ba0d — live sender release-ops open]
- [PASS-2: CLOSED W6.8b sha=f453ba0d] P9.1c3-retain §6c3-retain.2–5, `aifina-store-pg/src/adapters/finbridge/settlement_scenario.rs`. Qualify the retained selection scenario on PG19, including cross-session locking, RLS, migration and restart under storage pressure. Live Billium qualification and activation remain under the delivery and close gates.
- [PASS-2] P9.1c3-close §6c3-close.1–3. Qualify the shared close/reconciliation and restart scenarios on live PG19 with paired FORCE RLS, concurrent writers and pending ACK failover. Run SQLite3MC/PG19 E2E-21, 1,000 property cases and the 50-fact F14. Record both candidate SHAs, credential/schema versions, watermark and digest for live Billium checkpoint/ACK. Stable RU VAT release requires publisher-signed manifest and component verification. External activation requires separate deployment authorization. [PASS-2: DEV-HARDENED W6.8c — live sender & stable VAT publisher release-ops open]

### P9.2a sibling admission

- [PASS-2] P9.2a §6a.4 — `aifina-store-pg/src/adapters/flexcrm.rs` and `aifina-store-sqlite/src/adapters/flexcrm.rs`. Exercise replica contention, expiry cleanup under load, store outages, populated upgrades and encrypted host restart.
- [PASS-2: CLOSED W7.1a sha=8e8f18db] P9.2a §6a.1–2 — `aifina-bridges/src/flexcrm/sibling.rs`. Extend signed boundary coverage across both transports, including key rotation, identity aliases and ambiguous or revoked grants.

### P9.2b deal invoices

- [PASS-2] P9.2b §P2.1, §P2.3 — `aifina-store-sqlite/src/adapters/flexcrm/deals.rs` and `apps/aifina-web/src/embed/dealInvoices.ts`. Exercise PG19 cross-replica receipt replay, direction grants, signed outbox delivery after restart, and cursor recovery. Verify PDF/QR navigation with FlexCRM and Vaulter, browser/WebView isolation and cold/warm TTI.

## FlexCRM saga and federation

- [PASS-2] P9.3b §6.1–6.3 — `aifina-store-pg/src/adapters/scenario.rs:36`. Exercise concurrent delivery, rollback, posted-entry reversal, placement isolation and restart on PG19 and SQLite3MC. Verify key rotation, temporal aliases and missed-webhook recovery with the PHP runner.
- [PASS-2] P9.3b §6.4 — `aifina-api/src/mcp/federation.rs:30`. Verify external pin consumption, QR/PDF delivery and the УПД flow. Activate F04/F05 after the stock provider ships.

### FlexCRM attendance and payroll

- [PASS-2] P9.4a §6.1–6.2. Exercise concurrent revisions, crash rollback, upgrade FKs, and tenant/direction/sensitive access on SQLite3MC and PG19. Cover batch boundaries, temporal aliases and replay sequences against the installed T-13 and retro tables in `aifina-schema-gen/src/payroll_tables/attendance.rs:13`.
- [PASS-2] P9.4a §6.3. Reconcile all payout windows against the active deadline rule and production calendar, and verify closed-period replacements and ZUP consumption of corrected shifts from `packs/ru/connector/src/payroll_attendance.rs:1`.

- [PASS-2] P9.5a · `aifina-bridges/src/airesto/shift.rs`, `packs/ru/connector/src/catering/`, `aifina-schema-gen/src/catering_tables.rs` · Card §6.1–6.4 tracks dual-store restart/concurrent replay, generated fiscal and annual boundary cases, bank settlement vectors, FIFO/AVCO integration and externally signed regional wage and inventory policy.

- [PASS-2] P9.6a §6.1–6.3. Exercise signed procurement ingress, both transactional stores, upgrade and replay races, partial allocations, manual incident resolution and month close across the 44/223/275 account matrix.

- [PASS-2] P10.2a §6.1–6.2 · `aifina-schema-gen/src/stock_tables/reconciliation.rs:1`, `aifina-stock/src/shortage.rs:1`, `aifina-ledger/src/application/periods/cost_adjustment/signed.rs:1`. Verify populated SQLite3MC/PG19 upgrade, restart, replay, concurrency and tenant isolation. Exercise multi-parent returns, write-offs, short covers and tax-period corrections against the stock golden vectors after writer integration.

- [PASS-2] P11.3 §6-PASS2. Exercise PG19/SQLite3MC restart, scope and receipt races in `packs/ru/connector/src/sedo.rs:1`. Cover historical calendars, bonus periods, leave and withholding boundaries, cross-month benefits and reserve tier/inventory reconciliation in `configs/payroll/src/application/earnings.rs:1`.
- [PASS-2] P10.2b · `aifina-store-sqlite/src/adapters/stock_reconciliation.rs:1`. Run the paired PG19 and SQLite3MC restart, concurrency and cross-organization reconciliation matrix against populated predecessor databases.
- [PASS-2] P10.3a §6.1–6.3. Exercise populated SQLite3MC and PG19 upgrades, restart and tenant isolation for `aifina-schema-gen/src/stock_tables/traceability.rs:1`. Cover nested SSCC, damaged marks and calendar profile changes in `aifina-config-trade/src/marking.rs:1`, and reconcile `packs/ru/wasm/src/rnpt_tax_router.rs:1` with the full reporting-ground and quarter-boundary matrix.
- [PASS-2] P10.4b §6b · `aifina-store-sqlite/src/adapters/seller_reports.rs:1`. Exercise populated SQLite3MC/PG19 upgrades, live RLS, concurrent stage/post, lost receipts and restart. Cover partial payouts across banking-calendar exceptions and end-to-end connector delivery.
- [PASS-2] P10.5b §6-PASS2.1 · `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/seller_reports/tax_posting.rs:1` and `aifina-schema-gen/src/seller_report_tables/reward_period.rs:1`. Run full E2E-19 on Docker/PG19 and file-backed SQLite3MC (OSNO 22% and USN 15% + VAT 5%, logistics, penalty, both books, KUDiR cols 4/5, COGS, payout 84900000 minor, zero 76.09 balance), populated upgrade/FK, restart/replay, concurrent weeks/closes, GL-vs-register rollback, and cross-org/cabinet isolation under `axioma_app` Paired FORCE RLS.
- [PASS-2: CLOSED W7.4a sha=388c5d86] P10.5b §6-PASS2.2 · `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/seller_reports/{reward_period,stock_posting}.rs:1`. Cover mixed 10/22% rates, Hamilton equal-remainder ties, weekly/monthly sign flips, both Ozon premium policies, incomplete facts, FBO loss, partial returns with exact final residual, 5%-to-22% rate-change return (KVO 17/18 + KUDiR restoration), 1,000 VAT-SPLIT-09/MKT-TAX-03 property traces, `10_sellers_wb_ozon_eaeu` / `MARKETPLACE-REWARD_OFFSET-*` vectors, and signed WASM-vs-native parity.
- [PASS-2] P10.6b §6-PASS2.1 · `crates/aifina-rs/crates/aifina-schema-gen/src/seller_report_tables/eaeu.rs:1` and `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/seller_reports/{eaeu,eaeu_submit}.rs:1`. Run Docker PG19 (`TestPg19` shared `OnceLock`) and file-backed SQLite3MC E2E: populated upgrade (`PRAGMA foreign_key_list`), restart/replay, concurrent track reclassification, cross-tenant `axioma_app` Paired FORCE RLS isolation, and 181-day penalty computation via `packs/ru.wasm`.
- [PASS-2: CLOSED W7.4c sha=69a0aa01] P10.6b §6-PASS2.2 · `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/seller_reports/eaeu_submit.rs:1`. Add `proptest` (`500` bijection traces `EAEU-06`/`OPUS-Z4-07`), OS-sandboxed `SandboxedParserHost` + shadow `uppsala` XSD validation, `configs/marketplaces/studio/eaeu_compliance.aifina.yaml` (`UiSchemaV2`) + `aifina-cli check`, full `10_sellers_wb_ozon_eaeu` corpus, `aifina-ctx build`, and `tools/bin/aifina-gate.sh fast`.

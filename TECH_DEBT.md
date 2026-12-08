
### P3.5 (Periods, Soft/Hard Close, Filing Guards, Late Documents) — R1 Non-Blocking Notes
- `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/periods/mod.rs:13`: map `ERR_REOPEN_APPROVAL` / `ERR_PERIOD_EPOCH` / `ERR_PERIOD_TRANSITION` to `409 aifina.ledger.invalid_period_transition` for HTTP/native status-code parity with PG `locks.rs:49`.
- `crates/aifina-rs/crates/aifina-ledger/src/application/periods/cost_adjustment.rs:250`: retain highest-precedence `ReconBridgeCode` (`PriorPeriodRestatement84` > `TimingAccrualDiff`) rather than last-visited sink in `node_key` order.
- `crates/aifina-rs/crates/aifina-store-pg/src/adapters/periods/routing.rs:100` (and SQLite `routing.rs:101`): wire `_valid_on` to temporal policy slices when dated organization accounting-policy versions are added in Phase 04+.

### P3.6 (FX, Multicurrency Revaluation, UE Contracts, KUDIR Outbox) — R2 ACCEPTED (MAX_ROUNDS=2) Notes
- `crates/aifina-rs/crates/aifina-ledger/src/domain/fx/valuation.rs:284`: in `evaluate_settlement` `FIXED_RATE` branch, book terminal 1-kopeck rounding residual when multiple sub-unit UE invoices (e.g. 2× USD 0.01 @ 90.50 HALF_UP = 182 vs 181 kopecks) clear against a single combined payment.
- `crates/aifina-rs/crates/aifina-core/src/money.rs:451`: trim 1+ lines to stay strictly `<= 450 LOC`.

### P3.7 (Month-Close DAG, PBU 18/02, M1 HR-Lite) — R2 ACCEPTED (MAX_ROUNDS=2) Notes
- `crates/aifina-rs/crates/aifina-api/src/production.rs:444`: inject configured `EgressPort` into `PayrollHandler::new` in production wiring (currently `None` -> `503` for NPD/EFS-1).
- `configs/payroll/src/application/egress_verify.rs:347,404`: enforce uniqueness on `(org_id, fns_receipt_uuid)` for NPD confirmation replay/consumption; atomically claim `QUEUED` EFS-1 row before external egress delivery.
- `crates/aifina-rs/crates/aifina-ledger/src/domain/month_close/cost_allocation.rs:49,128`: select allocation basis independently of BU amount so tax-only overhead applies order WIP retention.
- `crates/aifina-rs/crates/aifina-ledger/src/domain/month_close/stages_tax.rs:122`: validate `zero_cost_policy_basis` against pinned policy rather than accepting any non-blank string.
- `crates/aifina-rs/crates/aifina-ledger/src/application/month_close_post.rs:253`: preserve Stage 9 deferred-tax journal references per `(category, channel, measure)` rather than passing last entry to all snapshots.
- `crates/aifina-rs/crates/aifina-store-pg/src/cqrs_adapters.rs:779`: require captured `license_admission_epoch` on write path (no `1` fallback when `admitted: None`).
- `crates/aifina-rs/crates/aifina-ledger/src/ports/month_close.rs:189`: migrate `ledger.month_close.inputs.set` money fields from bare decimal strings to shared `Money { minor, currency }` wire type.
- See full R2 audit log at `$STATE_DIR/logs/launch.fuPuau4Z/P3.7.review.r2.out` for residual items 1–3 and test hardening M2/M3.

### P4.1 (Universal Tax Engine, Signed .atcp Packs, CEL, Wasmtime) — R1 APPROVED Non-Blocking Notes
- `crates/aifina-rs/crates/aifina-tax/src/domain/quote.rs:128`: `rate_num == 0` zeroes `sign`, suppressing `minimum` floor on zero-rate rules if fixed-fee rules are introduced later.
- `crates/aifina-rs/crates/aifina-tax/src/adapters/events.rs:106`: `events::commit` defaults document quote legs to `TAX_OUTPUT`; future input-credit / reverse-charge rules in `P4.2+` can map `entry_kind` from signed rule metadata.
- `crates/aifina-rs/crates/aifina-wasm-host/src/tax_pack_host.rs:304`: widen single-slot RAM AOT component cache (`LAST`) to a small bounded map when multi-jurisdiction packs run concurrently on one pod.

### P4.2a (RU VAT 22% Pure Core, WASM & Schema) — R2 ACCEPTED (MAX_ROUNDS=2) Notes (to close in P4.2b)
- `packs/ru/atcp/report_mappings.json:3`: map `KND1151001` to a guest procedure accepting `filing_batch::Batch` shape (not `ru.vat.art170_5pct` which expects `coa_profile`/`policy`).
- `packs/ru/connector/src/vat/vat_books_1137_service.rs:193`: check main-sheet `FILED_LOCKED` (`409 period_locked`) BEFORE `422 deduction_period_too_early` on combined locked+too-early case.
- `packs/ru/wasm/src/vat/separate_5pct_types.rs:281`: distinguish OS (`19.01`) vs NMA (`19.02`) input VAT account role when `is_os_nma = true` and `input_vat_account` is omitted.
- `crates/aifina-rs/crates/aifina-schema-gen/sql/ru_vat_{pg,sqlite}_guards.sql`: enforce agreement between book row `filing_unit_id` and invoice tax event's `filing_unit_id` before lock check.
- `packs/ru/connector/src/lib.rs:28`: wire publisher key delegation / trust root cleanly in `P4.2b` installer E2E.

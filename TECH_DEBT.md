
### P3.5 (Periods, Soft/Hard Close, Filing Guards, Late Documents) — R1 Non-Blocking Notes
- `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/periods/mod.rs:13`: map `ERR_REOPEN_APPROVAL` / `ERR_PERIOD_EPOCH` / `ERR_PERIOD_TRANSITION` to `409 aifina.ledger.invalid_period_transition` for HTTP/native status-code parity with PG `locks.rs:49`.
- `crates/aifina-rs/crates/aifina-ledger/src/application/periods/cost_adjustment.rs:250`: retain highest-precedence `ReconBridgeCode` (`PriorPeriodRestatement84` > `TimingAccrualDiff`) rather than last-visited sink in `node_key` order.
- `crates/aifina-rs/crates/aifina-store-pg/src/adapters/periods/routing.rs:100` (and SQLite `routing.rs:101`): wire `_valid_on` to temporal policy slices when dated organization accounting-policy versions are added in Phase 04+.

### P3.6 (FX, Multicurrency Revaluation, UE Contracts, KUDIR Outbox) — R2 ACCEPTED (MAX_ROUNDS=2) Notes
- `crates/aifina-rs/crates/aifina-ledger/src/domain/fx/valuation.rs:284`: in `evaluate_settlement` `FIXED_RATE` branch, book terminal 1-kopeck rounding residual when multiple sub-unit UE invoices (e.g. 2× USD 0.01 @ 90.50 HALF_UP = 182 vs 181 kopecks) clear against a single combined payment.
- `crates/aifina-rs/crates/aifina-core/src/money.rs:451`: trim 1+ lines to stay strictly `<= 450 LOC`.

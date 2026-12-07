
### P3.5 (Periods, Soft/Hard Close, Filing Guards, Late Documents) — R1 Non-Blocking Notes
- `crates/aifina-rs/crates/aifina-store-sqlite/src/adapters/periods/mod.rs:13`: map `ERR_REOPEN_APPROVAL` / `ERR_PERIOD_EPOCH` / `ERR_PERIOD_TRANSITION` to `409 aifina.ledger.invalid_period_transition` for HTTP/native status-code parity with PG `locks.rs:49`.
- `crates/aifina-rs/crates/aifina-ledger/src/application/periods/cost_adjustment.rs:250`: retain highest-precedence `ReconBridgeCode` (`PriorPeriodRestatement84` > `TimingAccrualDiff`) rather than last-visited sink in `node_key` order.
- `crates/aifina-rs/crates/aifina-store-pg/src/adapters/periods/routing.rs:100` (and SQLite `routing.rs:101`): wire `_valid_on` to temporal policy slices when dated organization accounting-policy versions are added in Phase 04+.

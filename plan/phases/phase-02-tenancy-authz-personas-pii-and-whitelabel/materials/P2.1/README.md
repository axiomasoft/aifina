# P2.1 — Детализированные инженерные материалы (`materials/P2.1/`)

> **Карточка задачи:** [`P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md`](../../P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`23-pg19-odyssey-sqlx09-and-dual-db-uow.md`](./23-pg19-odyssey-sqlx09-and-dual-db-uow.md) | 621 | `aifina-store-pg` поверх `sqlx 0.9` (без `chrono`, `PgPoolOptions::before_acquire` против cancellation race #4423), конфиг **Yandex Odyssey 1.3+** (`maintain_params = no`, `pool_smart_discard = yes`, `pool_reserve_prepared_statement = yes`), роли `NOBYPASSRLS` + Noisy Neighbor Shield, `sea-query = 1.0.2` динамические фильтры + `t07_safe_chunk_rows(cols)` (`<=500` строк / `<=16_000` параметров), PG 19 `ON CONFLICT DO SELECT FOR UPDATE` (T14), Dual-DB `UnitOfWork` (`TenantTx` vs `LocalImmediateTx`). |

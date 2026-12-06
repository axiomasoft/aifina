# P2.3 — Детализированные инженерные материалы (`materials/P2.3/`)

> **Карточка задачи:** [`P2.3-online-mode-migration-4s-cutover-and-authority-fence.md`](../../P2.3-online-mode-migration-4s-cutover-and-authority-fence.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`23-offline-sync-cas-and-online-mode-migration-4s.md`](./23-offline-sync-cas-and-online-mode-migration-4s.md) | 485 | Полный протокол Offline-First Sync (`<=400 LOC`: `sync_outbox`, матрица допустимости `Cloud-Offline` vs `Standalone`, PG 19 `ON CONFLICT DO SELECT FOR UPDATE`, пер-тенантный `sys_tenant_sync_seq`, курсор `(server_commit_seq, id)` `LIMIT 500`, CAS chunked upload `HEAD`/`PATCH` `1 MiB` + `X-Chunk-Blake3` + `axum-range = 1.0.0` `HTTP 206/416`) и Online ModeMigration (`Standalone ↔ Cloud`, 0ms read pause, <=4s write freeze с `statement_timeout=3500ms`/авто-откат `3800ms`, двухфазная Merkle-сверка ULID-бакетов в JCS со строковыми `i64` + `BLAKE3`, `placement_epoch + 1`, Ed25519 `seal.jcs` + `LocalAuthorityAnchor`). |

# P7.1 — Детализированные инженерные материалы (`materials/P7.1/`)

> **Карточка задачи:** [`P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md`](../../P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`28-skd2-pg19-rollup-16stripes-wait-lsn-and-rls.md`](./28-skd2-pg19-rollup-16stripes-wait-lsn-and-rls.md) | 1383 | Полная реализация `crates/aifina-analytics` на **PostgreSQL 19 (0 DuckDB на M1!)**: DDL инкрементальных бакетов `rpt_rollup_*` с **16 страйпами** (`stripe_id = hashtext(entry_id) & 15` против lock contention на счёте 51/60/62), covering-индексы (`INCLUDE`), SQL-генератор `GROUPING SETS / ROLLUP / CUBE` с `FORCE RLS` + `Lambda Tail Merge` (горячий хвост), чтение с реплик через PG 19 **`WAIT FOR LSN '...' WITH (timeout = '2s')`** (`ryow` read-your-own-writes), паритет с индексированными представлениями SQLite `>=3.54`, `INV-SEM-2` защита. |

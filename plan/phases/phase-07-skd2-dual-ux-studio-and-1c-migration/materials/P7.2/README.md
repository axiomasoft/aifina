# P7.2 — Детализированные инженерные материалы (`materials/P7.2/`)

> **Карточка задачи:** [`P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md`](../../P7.2-statutory-and-mgmt-reports-osv-chess-cf-and-drilldown.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`28-streaming-xlsx-pdf-o1-ram-and-osv-drilldown.md`](./28-streaming-xlsx-pdf-o1-ram-and-osv-drilldown.md) | 837 | Потоковый экспорт **`O(1)` RAM** на `100k–1M` строк без DuckDB: **`rust_xlsxwriter = "=0.105.0"`** (`constant_memory` + `Workbook::save_to_writer` / `tempfile` spool, `0` OOM, точное форматирование копеек и формул) + **`Typst 0.15.1`** (`comemo::evict(0)`, многостраничные ОСВ/шахматка/ОДДС, PDF/A-2u), серверный `DrilldownToken` (подписанный контекст ячейки ОСВ → карточка счёта → первичка) и `SYS_ACTIVE_RED_SALDO` / `SCP` `__SEALED__` маскирование. |

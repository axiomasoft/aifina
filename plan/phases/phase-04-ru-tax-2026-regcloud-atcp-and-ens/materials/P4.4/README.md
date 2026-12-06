# P4.4 — Детализированные инженерные материалы (`materials/P4.4/`)

> **Карточка задачи:** [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](../../P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-ru-osno-pbu18-ausn-psn-tourist-tax.md`](./26-ru-osno-pbu18-ausn-psn-tourist-tax.md) | 278 | Процедуры `ru.cit.pbu18_balance_method` + `RU_OSNO_PROFIT_25` в `packs/ru.wasm` (25% = 8% + 17%, FIFO пул убытков `<=50%` до 2030, `MoneyAllocation` aggregate-first, 3-канальные `BOOK_TAX_DIFF_TEMP/PERM` `PNL\|OCI\|EQUITY`), АУСН 8%/20% (60M, протокол 1.3.3), ПСН (20M→15M→10M), муниципальный турналог (`RU-SPE` `max(calc_tax, min_amount_minor * qty)` через CEL в `.atcp`). |

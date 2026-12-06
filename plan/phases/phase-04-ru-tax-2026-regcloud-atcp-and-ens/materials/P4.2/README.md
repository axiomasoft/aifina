# P4.2 — Детализированные инженерные материалы (`materials/P4.2/`)

> **Карточка задачи:** [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](../../P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-ru-vat-22-art170-5pct-wasm-and-transition.md`](./26-ru-vat-22-art170-5pct-wasm-and-transition.md) | 395 | Процедура `ru.vat.art170_5pct` в `packs/ru.wasm` (batch prefetch JCS, `i128` `ppm` + `10^9`, точный барьер 5.00%, прямые освобождённые расходы без вычета), переходные авансы 2025→2026 (`20/120` vs `22/122` + доплата 2%, строка 5б, `coa_profile` `76.АВ`), `Wasmtime =51.0.1` `wide_arithmetic` 1.46× + 0 float opcodes. |

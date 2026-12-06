# P4.3 — Детализированные инженерные материалы (`materials/P4.3/`)

> **Карточка задачи:** [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](../../P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-ru-usn-kudir-3cond-lattice-and-thresholds.md`](./26-ru-usn-kudir-3cond-lattice-and-thresholds.md) | 320 | Процедура `ru.kudir.evaluate_lattice` в `packs/ru.wasm` (коммутативная 3-условная `i128`-решётка для товаров перепродажи, 2-условная для услуг/материалов, 50%/30%/20% для ОС), пороговый счётчик `tax_threshold_counter` (`20M/272.5M/490.5M`, дефляторы 2026 `1.090` / 2027 `1.153`, выбор спецставок НДС `5/100`, `5/105`, `7/100`, `7/107` и 3-летний мораторий), карантин смены региона (`relocationQuarantineYears`). |

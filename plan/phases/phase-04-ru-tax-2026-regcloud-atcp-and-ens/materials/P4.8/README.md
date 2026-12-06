# P4.8 — Детализированные инженерные материалы (`materials/P4.8/`)

> **Карточка задачи:** [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](../../P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-ens-7queue-fifo-penalties-wasm-and-reconciler.md`](./26-ens-7queue-fifo-penalties-wasm-and-reconciler.md) | 218 | Процедура `ru.ens.allocate_and_penalties` в `packs/ru.wasm`: 7 очередей списания ЕНС (`68.90` только в `coa_profile`) + пропорциональный сплит внутри одной даты (`MoneyAllocation` без потери копеек) + 3-ступенчатые пени (`1/300` дн. 1–30, `1/150` дн. 31–90, `1/300` с 91-го дня по календарю ключевой ставки ЦБ из `.atcp`), уведомления `КНД 1110355` и 4-проходный сверщик сальдо ЕНС. |

# P8.3 — Детализированные инженерные материалы (`materials/P8.3/`)

> **Карточка задачи:** [`P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md`](../../P8.3-scenario-runner-sagas-and-tier3-9gate-bank-autopilot.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-spotlighting-frozen-plan-bounds-and-saga-gates.md`](./27-spotlighting-frozen-plan-bounds-and-saga-gates.md) | 604 | Полная реализация границы доверия LLM ↔ Rust Core в `aifina-authz`: **`SpotlightingEncoder`** (datamarking/encoding недоверенного текста), **`FrozenPlanBounds`** (криптографически замороженный план допустимых тулов/сумм/получателей ДО чтения недоверенного ввода), 9-барьерный банк-автопилот Tier 3 с физическим запретом авто-списаний (`HumanActorProof` обязателен) и компенсационные саги. |

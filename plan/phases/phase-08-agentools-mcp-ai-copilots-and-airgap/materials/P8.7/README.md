# P8.7 — Детализированные инженерные материалы (`materials/P8.7/`)

> **Карточка задачи:** [`P8.7-m1-core-qualification-harness-and-double-review-gate.md`](../../P8.7-m1-core-qualification-harness-and-double-review-gate.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-agentbench-24tasks-wilson-ci-and-qual-gate.md`](./27-agentbench-24tasks-wilson-ci-and-qual-gate.md) | 311 | Полный каталог **24 задач `AiFina AgentBench`** (L1 Studio / L2 WASM+CEL / L3 СКД+MCP+OEM с точными грейдерами), адаптивный CI-гейт Монте-Карло (`K = 3 → 5` прогонов, **95% нижний доверительный интервал Уилсона**, `first_pass_rate`, число шагов исправления, стоимость токенов) и критерии приёмки M1 Core Qualification. |

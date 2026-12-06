# P7.5 — Детализированные инженерные материалы (`materials/P7.5/`)

> **Карточка задачи:** [`P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md`](../../P7.5-aifina-studio-ir-v2-zero-ddl-cst-and-overlay-sandbox.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`22-studio-catalog-guard-cel-sandbox-publish-gate.md`](./22-studio-catalog-guard-cel-sandbox-publish-gate.md) | 644 | Полная реализация `crates/aifina-studio` (`#![forbid(unsafe_code)]`, 0% бухгалтерии): `CatalogGuard` (12 компонентов + 31-рёберная const-матрица), `PublishGateValidator`/`DomainCalculator` SPI, Zero-Float `cel = 0.16.1` `VariableResolver` + `RuntimeOptions::with_max_iterations(1024)`, `OverlaySandbox` (`axioma.sandbox = true`), A2UI 1.0 Express / RFC 6902 соавтор, 7-стадийный `PublishGatekeeper` (`<100ms`, `ArcSwap`, rollback `<10ms`), `cst_record`/`cst_module_link` без `ALTER TABLE`. |

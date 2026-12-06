# P8.6 — Детализированные инженерные материалы (`materials/P8.6/`)

> **Карточка задачи:** [`P8.6-controllm-window-metering-and-airgap-local-ai-pack.md`](../../P8.6-controllm-window-metering-and-airgap-local-ai-pack.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-controllm-budgets-and-airgap-mcp-security.md`](./27-controllm-budgets-and-airgap-mcp-security.md) | 299 | Метеринг окон/токенов/стоимости ControLLM (целочисленные микро-единицы, `0` float), жёсткий circuit-breaker квот по тенанту, профиль Air-Gap Local AI Pack (`0` внешнего egress, строгий `EgressPort` allowlist, детерминированный fallback на rule-based проверки). |

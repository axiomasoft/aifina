# P8.1 — Детализированные инженерные материалы (`materials/P8.1/`)

> **Карточка задачи:** [`P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md`](../../P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-rmcp-312-progressive-discovery-and-claimcheck.md`](./27-rmcp-312-progressive-discovery-and-claimcheck.md) | 842 | Stateless Streamable HTTP MCP сервер на `rmcp = "=3.12.1"` (`default-features = false`, без `chrono` и без `auth` — собственный Axum OAuth2/AgentKey + Zero-Trust `tenant_id`/`org_id`/`actor_id` context injection), Progressive Discovery (6 мета-тулов → 128 доменных инструментов, экономия 88% контекста), Claim-Check (`>32 KiB` → CAS handle), `405` на GET/DELETE, `Mcp-Protocol-Version`. |

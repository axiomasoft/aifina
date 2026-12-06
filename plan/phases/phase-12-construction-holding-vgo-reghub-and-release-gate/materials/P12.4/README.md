# P12.4 — Детализированные инженерные материалы (`materials/P12.4/`)

> **Карточка задачи:** [`P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md`](../../P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`24-sep1865-webview-iframe-csp-and-4barrier-reghub.md`](./24-sep1865-webview-iframe-csp-and-4barrier-reghub.md) | 893 | Полный протокол **`af-app-bridge` (MCP Apps SEP-1865 `2026-01-26`)**: JSON-RPC 2.0 6 запросов + 8 уведомлений, запрет `ui/message` (`-32601`) и `org_id`/`tenant_id` (`-32602`), **Web** `<iframe sandbox="allow-scripts">` на изолированном субдомене `*.apps.aifina.ru` с жёстким CSP + `postMessage` origin-check, **Flutter Desktop/Mobile** `telosnex_inappwebview` (`AfWebViewSlot`, 150ms resize debounce, focus-enter/exit, `aifina/capability/mint`), 4-барьерный RegHub Marketplace + мгновенный kill-switch + Apps 2B (`Standard Webhooks`, Outbox, `Idempotency-Key` 30d, Circuit Breaker). |

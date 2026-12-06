# P7.6 — Детализированные инженерные материалы (`materials/P7.6/`)

> **Карточка задачи:** [`P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md`](../../P7.6-studio-wasm-hooks-savepoint-and-ast-patcher.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`24-javy-v9-js-plugins-wit-host-and-savepoint.md`](./24-javy-v9-js-plugins-wit-host-and-savepoint.md) | 688 | Компиляция TypeScript/JS плагинов через **Javy v9.1.0** (`QuickJS-NG` + `javy-plugin` под WIT `aifina:docs@1.0.0`, запрет `Number` для денег / только `BigInt`/строки, deterministic build), исполнение `before-post`/`after-post`/`validate-doc`/`on-transition` внутри SQL `SAVEPOINT` с `0` I/O в транзакции, маппинг trap/fuel/epoch → RFC 9457 (`urn:aifina:problem:wasm-*`), `aifina test` метрики (`instructionCount`, `memoryUsageKiB`, `moduleSizeKiB`). |

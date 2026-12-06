# P12.3 — Детализированные инженерные материалы (`materials/P12.3/`)

> **Карточка задачи:** [`P12.3-studio-3phase-promote-to-code-module-plg-online.md`](../../P12.3-studio-3phase-promote-to-code-module-plg-online.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`27-headless-oem-uniffi-kiota-and-promote-to-code.md`](./27-headless-oem-uniffi-kiota-and-promote-to-code.md) | 531 | Level 3 **Headless OEM SDK**: встроенные биндинги через **`uniffi = "=0.31.0"`** (Python/Swift/Kotlin/C# поверх `crates/aifina-sdk-oem`, `0` float, строковый `MoneyDto`) + сетевые клиенты поверх OpenAPI 3.1 (`utoipa 6`) через **Microsoft Kiota `>= 1.36.1`** (TS/C#/Go/Java) и **`openapi-generator 7.28.0`** (Python/PHP), 3-фазный Promote-to-Code (`Studio IR → Rust Module Crate` без даунтайма и потери данных `cst_*`). |

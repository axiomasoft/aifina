# P6.4 — Детализированные инженерные материалы (`materials/P6.4/`)

> **Карточка задачи:** [`P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md`](../../P6.4-xpia-safe-ocr-pipeline-docling-hsv-and-bec-antifraud.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-calamine-sandbox-quotas-and-xpia-intake.md`](./25-calamine-sandbox-quotas-and-xpia-intake.md) | 315 | `calamine >= 0.39.0` (RUSTSEC-2026-0628 CVSS 7.5) внутри одноразового `aifina-parser-sandbox` с квотами `128 MiB` RAM, `500_000` ячеек, `5 s` CPU, zip-ratio `<= 50x`, `UntrustedData` + `SpotlightingEncoder` + `FrozenPlanBounds`, анти-BEC сверка реквизитов. |

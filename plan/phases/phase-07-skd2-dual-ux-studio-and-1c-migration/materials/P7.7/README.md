# P7.7 — Детализированные инженерные материалы (`materials/P7.7/`)

> **Карточка задачи:** [`P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md`](../../P7.7-onec-extractor-epf-afmig-unpacker-and-enterprisedata.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-onec-afmig-unpacker-ed118-and-sandbox.md`](./25-onec-afmig-unpacker-ed118-and-sandbox.md) | 283 | Полный потоковый конвейер миграции из 1С (`crates/aifina-migration`): распаковщик `.afmig` (`zip` с защитой от Zip-Slip/Zip-Bomb, проверка Ed25519/SHA-256 `manifest.jcs.json`), потоковый парсер `EnterpriseData 1.18+` / `CommerceML` строго внутри `aifina-parser-sandbox` (`quick-xml` pull-parser, `O(1)` RAM, строгие десятичные строки для денег и количеств `10^11`), таблица маппинга объектов 1С:БП 3.0 / УТ 11 / ЗУП 3.1. |

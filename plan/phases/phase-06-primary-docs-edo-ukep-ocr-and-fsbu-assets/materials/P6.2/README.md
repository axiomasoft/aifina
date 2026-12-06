# P6.2 — Детализированные инженерные материалы (`materials/P6.2/`)

> **Карточка задачи:** [`P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md`](../../P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-edo-xml-validation-csp-and-detached-cades.md`](./25-edo-xml-validation-csp-and-detached-cades.md) | 249 | Валидация входящих/исходящих XML ЮЗЭДО (Диадок v8 / СБИС / ГИС ЭПД / УС `2027-01-11`) через `transcode_cp1251_xml` + `aifina-parser-sandbox`, route-scoped CSP на `/edo/sign/*` БЕЗ `COEP: require-corp` для `nmcades`/Browser Plug-in, строгий detached `CAdES-BES -> CAdES-XLT1` цикл. |

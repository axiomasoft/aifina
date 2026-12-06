# P6.8 — Детализированные инженерные материалы (`materials/P6.8/`)

> **Карточка задачи:** [`P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md`](../../P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-bfo-xsd511-validation-and-typst-verapdf.md`](./25-bfo-xsd511-validation-and-typst-verapdf.md) | 284 | Генерация и валидация ГИР БО `КНД 0710099` XSD `5.11` (`quick-xml >= 0.41` + `transcode_cp1251_xml` + `libxml2 2.15.4` sandbox + CI shadow `uppsala =0.12.1`) и печатной формы `PDF/A-2u` (`Typst 0.15.1` `A_2u` + `Ua_1` + `PDF417` + `comemo::evict(0)` + `veraPDF`). |

# P6.1 — Детализированные инженерные материалы (`materials/P6.1/`)

> **Карточка задачи:** [`P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md`](../../P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-xml-cp1251-xsd-shadow-uppsala-and-typst-pdfa.md`](./25-xml-cp1251-xsd-shadow-uppsala-and-typst-pdfa.md) | 321 | 14-строчный `transcode_cp1251_xml` (`encoding_rs::WINDOWS_1251`, переписывание `encoding="windows-1251"` → `UTF-8` ДО `libxml2`), тонкая `<=200 LOC` обёртка `aifina-xml-xsd` + CI shadow diff-тест `uppsala =0.12.1` на FNS XSD (УПД 5.03, УКД 5.02, Счёт 5.01, ЭТрН), `Typst 0.15.1` (`PdfStandard::A_2u`/`A_3u` + `Ua_1` + `comemo::evict(0)` после каждого документа) + `~100 LOC` XMP-патчер `lopdf >=0.35` + `veraPDF` профиль. |

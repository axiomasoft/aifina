# P4.7 — Детализированные инженерные материалы (`materials/P4.7/`)

> **Карточка задачи:** [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](../../P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`26-streaming-knd-1151001-512-11mib-wasm-compiler.md`](./26-streaming-knd-1151001-512-11mib-wasm-compiler.md) | 377 | Потоковый WASM-компилятор декларации НДС **КНД 1151001 XSD `5.12`** через WIT resource `stream-compiler` (`aifina-tax.wit`): `open` → чанкованный `push-chunk` (1 000 счетов-фактур на чанк) → `finish`, строгий бюджет **<= 11 MiB linear memory** на 100 000 счетов-фактур (против 683.6 MiB при DOM-сборке), контрольные соотношения CEL, `HumanActorProof` на `TaxSubmissionPort::submit_signed_container`. |

# P12.6 — Детализированные инженерные материалы (`materials/P12.6/`)

> **Карточка задачи:** [`P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md`](../../P12.6-ga-full-acceptance-oci-sbom-and-double-review-release-gate.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`29-ga-release-signing-16kb-elf-tuf-and-perf-gates.md`](./29-ga-release-signing-16kb-elf-tuf-and-perf-gates.md) | 370 | GA Release Gate чек-лист дистрибуции на 5 ОС: подпись бинарников (Windows Authenticode EV + macOS Developer ID Notarization с неизменным Designated Requirement + Astra Linux ZPS + iOS App Store `HAVE_GETHOSTUUID=0` + Android Play 16KB ELF `max-page-size=16384`), TUF `.aup` релизная подпись 2-of-3 offline root, OCI + CycloneDX SBOM, финальные перф-гейты (холодный старт `<400 ms`, 120 FPS `p99 <= 8.33 ms`, T0 `<1 ms`, PublishGate `<100 ms`, ModeMigration `<=4 s`). |

# P6.3 — Детализированные инженерные материалы (`materials/P6.3/`)

> **Карточка задачи:** [`P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md`](../../P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-cryptopro-libcades-ffi-fsb-gate-and-mchd003.md`](./25-cryptopro-libcades-ffi-fsb-gate-and-mchd003.md) | 611 | Полный `crates/aifina-crypto-gost`: `libcades_ffi.rs` (**единственный `unsafe`-файл `<=200 LOC`**, `OnceLock<CadesSymbols>` обход CPCSP-15604, `extern "system"`, проверка `WChar = u16/u32` в `build.rs` по `cades.h`, RAII `BlobGuard`/`InfoGuard`), ФСБ-гейт (`422 urn:aifina:problem:expired-skzi` против CSP 4.0 и ViPNet 4.4.8 с `2026-12-28`, прайс/лицензии TSP/OCSP Client), КриптоПро Browser Plug-in `cadesplugin_api.js >= 2.4.2` (Web `nmcades` MV3), OpenSSL 3.5 LTS + `gost-provider v3.0.5` CI + живой cross-test `CryptCP 5.0`, и 7-шаговый `mchd_003_validator.rs <= 250 LOC` (Приказ № 1001, 3-польный ЦПРР, TTL=0 для `ACTIVE` / `<=300s` негатив, 2026 ЕГРЮЛ авто-отзыв). |

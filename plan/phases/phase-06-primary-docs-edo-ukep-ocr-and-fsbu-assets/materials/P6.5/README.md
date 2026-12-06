# P6.5 — Детализированные инженерные материалы (`materials/P6.5/`)

> **Карточка задачи:** [`P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md`](../../P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`25-cades-e-a-restamp-scanner-and-art93-archive.md`](./25-cades-e-a-restamp-scanner-and-art93-archive.md) | 291 | Жизненный цикл `Detached ONLY` подписи `CAdES-BES → CAdES-XLT1 → CAdES-E-A` (`0xdd`, `archive-time-stamp-v3` + `ATSHashIndexV3` через КриптоПро DSS 2.0 `>=2.0.5153` + SVS либо `CryptCP 5.0 >=5.0.13600 -enhance -cadesa`), ежедневный рекурсивный сканер RustCrypto `cms >= 0.2.3`/`x509-cert >= 0.3.1`/`der >= 0.8.3` на `NotAfter - 90d`, `FileCustodyPort` `HTTP 423 Locked`, `ON_DOCNPNO 5.03` в `КНД 1184076` через `libxml2` sandbox. |

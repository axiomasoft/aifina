# Spec v2/04 — Оптимальная последовательность исполнения (`P1.5..P12.6`), переработка ERP SDK в Rust и JIT-плейбук адаптации фаз

> **Статус:** Нормативный операционный план AiFina 2.0.
> **Цель:** Выстроить порядок выполнения так, чтобы (1) минимизировать расход токенов, времени сборки и число раундов ревью (`first_pass >= 85%`, `round3 == 0`), (2) встроить создание всего Rust ERP SDK без создания новой Фазы 0 и без ломки DAG из 89 карточек, (3) полностью исключить «перекрёстный ад» массовой переписки карточек `P2..P12`.

---

## 1. Почему именно эта последовательность экономит 40–60% ресурсов

1. **Сначала снос мусора (`Wave 0` внутри `P1.5`), потом новый код:** удаление 9 900 LOC четырёх самописных велосипедов, `duckdb` (+112 МБ, 4,5 мин сборки, раскол `arrow 54/60`) и `serde_jcs 0.1` в самом начале `P1.5` сразу сокращает время каждого `cargo clippy` / `cargo test` на всех последующих 78 карточках.
2. **Сначала живой CI (`P1.7`), потом домен (`P2..P12`):** после `P1.7` любые нарушения инвариантов (float, страновые токены в `aifina-tax`, циклы DAG, session `SET`, skipped тесты, `> 250 LOC` самописной инфры) ловятся локально за `< 10 с` **до** вызова дорогого независимого ревьюера.
3. **Разделение на гранулярные Rust-крейты + `sccache`:** правка одного доменного крейта (`aifina-tax`, `aifina-ledger`) пересобирает только его (5–15 с вместо полного ребилда), а UI-правки в `apps/aifina-web` (Vite HMR `< 200 мс`) и `apps/aifina-client` (Flutter Hot Reload `< 500 мс`) вообще не трогают Rust.
4. **Just-In-Time (JIT) адаптация фаз:** карточки `P2..P12` не переписываются «впрок» до появления живых крейтов — перед стартом каждой фазы тратится ровно **15 минут** на синхронизацию §2 (путей) и §5 (команд) только её 5–8 карточек под фактические сигнатуры репозитория.

---

## 2. Мастер-последовательность исполнения (`Волны 1..10`)

```mermaid
flowchart LR
    W1["Волна 1 (P1.5)<br/>Wave 0 Reuse First +<br/>aifina-core/ports/api/server"] --> W2["Волна 2 (P1.6)<br/>aifina-store-sqlite +<br/>aifina-launcher + FRB v2 +<br/>Thin Flutter & React Shells"]
    W2 --> W3["Волна 3 (P1.7)<br/>aifina-ci + Canary +<br/>erp-sdk Golden Parity +<br/>aifina-ctx + Phase 01 GREEN"]
    W3 --> W4["Волна 4 (Phase 02)<br/>JIT P2 -> aifina-store-pg +<br/>aifina-authz + org PII +<br/>licensing + partners"]
    W4 --> W5["Волна 5 (Phase 03)<br/>JIT P3 -> aifina-org +<br/>aifina-parties + aifina-ledger +<br/>Studio cst_* base"]
    W5 --> W6["Волна 6 (Phase 04)<br/>JIT P4 -> Universal aifina-tax +<br/>packs/ru (.atcp + .wasm) +<br/>packs/ae Golden Parity Gate"]
    W6 --> W7["Волна 7 (Phase 05-06)<br/>JIT P5-P6 -> treasury + docs +<br/>assets + CryptoProvider/МЧД"]
    W7 --> W8["Волна 8 (Phase 07)<br/>JIT P7 -> analytics PG19 +<br/>Studio 2.0 (Flutter & React) +<br/>aifina-migration"]
    W8 --> W9["Волна 9 (Phase 08)<br/>JIT P8 -> rmcp + aifina-cli +<br/>aifina-dev-mcp + AgentBench +<br/>M1 Core Gate (P8.7)"]
    W9 --> W10["Волна 10 (Phase 09-12)<br/>JIT P9-P12 -> bridges (FlexCRM)<br/>+ aifina-stock + configs/* +<br/>UniFFI/Kiota OEM + GA (P12.6)"]
```

### Детальная разбивка по волнам (что именно делать на каждой границе)

| Волна | Карточки | Что собирается из Rust ERP SDK и продукта | Обязательные точки контроля и экономии ресурсов |
|---|---|---|---|
| **Волна 1** | **`P1.5`** *(уже обновлена)* | **Wave 0** (удаление 4 велосипедов 9 900 LOC, чистка `Cargo.toml`, `aifina-parser-sandbox`, `libxml2`, `rust_xlsxwriter`, `CryptoProvider`, сжатие `mchd_003`) + **ERP SDK Layer 0** (`aifina-core`, `aifina-ports`) + `aifina-api` / `aifina-server` (`Axum 0.8 + utoipa + rmcp + WS`) | **Не начинать `P1.6` до слияния `P1.5`:** `aifina-store-sqlite` и `aifina-client-bridge` используют типы из `aifina-core`/`aifina-ports`. |
| **Волна 2** | **`P1.6`** *(обновлена по `v2/05`, `v2/07`, `v2/08`)* | **ERP SDK Layer 1 (Offline)** (`aifina-libsqlite3-sys` + `aifina-store-sqlite` на `sqlite3mc-src =207.1.0` / SQLite `3.54.1` + `OsSecretStorePort`, `aifina-launcher` `tough >=0.24`, `aifina-client-bridge` FRB `=2.13.0` + Dart Pub Workspace обход Issue #3296) + два тонких UI-каркаса (`apps/aifina-client` Flutter Native + `apps/aifina-web` React 19) | **POC на старте `P1.6`:** проверить сборку `aifina-libsqlite3-sys` (`sqlite3mc-src =207.1.0`) и `sqlite3_key_v2` (при объективном блокере тулчейна переключиться на feature `fallback-sqlcipher` → `sqlcipher-src =421.0.0`). |
| **Волна 3** | **`P1.7`** *(уже обновлена)* | **Anti-Decay CI** (`aifina-ci`, `deny.toml`, Canary `EXIT 11`, Zero-Skip `EXIT 12`, `pooler_tx_lint`, `jsonschema`, JCS 440, `aifina-ctx`, `tools/bin/aifina-gate.sh`) + перенос golden-векторов `../packages/erp-sdk` в Rust CI | **Архивация Dart-обвязок:** после `P1.7` и `Phase 01 GREEN` удалить старые Dart-заглушки `modules/*`, `packages/aifina_ports`, `packages/aifina_rust_bridge` и корневой `pubspec.yaml` (оставив только `apps/aifina-client/pubspec.yaml`). |
| **Волна 4** | **`P2.1..P2.7`** *(JIT перед `P2.1`)* | **ERP SDK Layer 1b (Tenancy & Authz):** `aifina-store-pg` (`sqlx 0.9` + `TenantTx` 1-RTT 8-GUC + Paired `FORCE RLS` + `Outbox`), `aifina-authz` (8 ролей, PDP, Adaptive SoD, FLS), `aifina-org` (PII Vault 152-ФЗ), `aifina-licensing`, `aifina-partners` | **Параллельность внутри фазы:** после `P2.2` карточки `P2.3` и `P2.4` логически независимы, но в одном репо держим `parallel = 1` с опережающим `Stage 0` на 2 карточки вперёд. |
| **Волна 5** | **`P3.1..P3.7`** *(JIT перед `P3.1`)* | **Core SDK Level 2–3:** `aifina-org` + выделенный **`aifina-parties`** (`PartyId` `pty_...`, SAP BP), базовый `aifina-studio` (`cst_record`, `cst_module_link`), `aifina-ledger` (Universal Journal, мультикнижность, `fin_entry_seal`, красное сторно, закрытие месяца) | Выделение `aifina-parties` в `P3.1` навсегда закрывает риск цикла `ledger ↔ docs`. |
| **Волна 6** | **`P4.1..P4.8`** *(JIT перед `P4.1`)* | **Universal Tax Core + First Country Pack:** `aifina-tax` (10 таблиц строго по [`v2/02`](02-universal-tax-engine-and-packs.md), 7 методов, CEL, `.atcp` v2) + `packs/ru` (`ru.atcp`, `packs/ru.wasm`, `packs/ru/connector`) + **эталонный `packs/ae`** в `P4.5` | **Golden Parity Gate (`P4.5`):** сквозной тест холдинга `RU + AE` на одном инстансе `aifina-tax` при `0` страновых токенов в `crates/aifina-tax`. |
| **Волна 7** | **`P5.1..P5.6`, `P6.1..P6.8`** *(JIT перед `P5.1` и `P6.1`)* | `aifina-treasury`, `aifina-docs`, `aifina-assets` + `packs/ru/connector` (КриптоПро `libcades`/DSS, МЧД 003 `<= 250 LOC`, ЭДО, ТКС, OCR, 402-ФЗ архив) | В `P6.3/P6.5` обязателен живой cross-test `CAdES-A` с `CryptCP 5.0` и дифф-тест `libxml2` vs `uppsala` на боевых XSD ФНС (УПД 5.03, МЧД 003, НДС 5.12). |
| **Волна 8** | **`P7.1..P7.8`** *(синхронизировано с `v2/05..08`)* | `aifina-analytics` (СКД 2.0 на PG 19 `ROLLUP/CUBE`, 16-stripe бакеты, `WAIT FOR LSN`, потоковый `rust_xlsxwriter =0.105.0`, 0 `DuckDB`) + **Конструктор Управляемые формы 2.0 (`aifina-studio`, `v2/08`)** + оба ультра-тонких UI-рендерера (`apps/aifina-client` `two_dimensional_scrollables ^0.5.7` / `MdiWorkspaceHost` + `apps/aifina-web` `@tanstack/react-table ^9.3.1` + `@tanstack/react-virtual ^3.14.31`) + `aifina-migration` (`.afmig` + `mig_3gate_recon`) | Один и тот же JSON `UiSchemaV2` из `aifina-studio` тестируется одновременно в Flutter и React (`0%` бизнес-логики в UI). |
| **Волна 9** | **`P8.1..P8.7`** *(синхронизировано с `v2/03`, `v2/08`)* | Stateless MCP `2026-07-28` (`rmcp =3.12.1`, Progressive Discovery `<= 12` тулов), XPIA (`Spotlighting` + `FrozenPlanBounds` + 2-TX), 5 AI-агентов, `aifina-cli`, `aifina-dev-mcp` (12 тулов), 24-задачный `AgentBench` (`K=3->5`) + **`M1 Core Gate` (`P8.7`)** | Закрывает весь M1 Core с двойной подписью ревьюеров. |
| **Волна 10** | **`P9.1..P12.6`** *(синхронизировано с `v2/05`, `v2/07`)* | `aifina-bridges` (виджет FlexCRM `<aifina-deal-invoices>` как Web Component из `apps/aifina-web`), **`aifina-stock`** (Core SDK Level 3 в `P10.1`) + `configs/{trade,marketplaces,payroll,construction,holding}` + Headless OEM (`aifina-oem-uniffi` `uniffi =0.31.0` + `Kiota >=1.36.1` + `openapi-generator 7.28.0`) + `RegHub` (4-барьерный Kill-Switch) + `aifina-vopr`/`aifina-chaos` 10k DST + `cargo-mutants >= 90%` + **`GA Gate` (`P12.6`)** | Вынос склада в `crates/aifina-stock` в `P10.1` избавляет `configs/construction` (`P12.1`) от зависимости от `configs/trade`. |

---

## 3. Готовый JIT-плейбук адаптации следующей фазы (15 минут перед стартом `Phase 02..12`)

Перед запуском первой карточки любой следующей фазы `Phase 0N` (когда предыдущая фаза получила `GREEN`) запускается **одна короткая 15-минутная задача синхронизации**:

```text
Задача: JIT-адаптация карточек Phase 0N перед стартом исполнения.
Источники истины:
  1. plan/00-ARCHITECTURE-OVERRIDE.md
  2. plan/specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md
  3. plan/specs/v2/02-universal-tax-engine-and-packs.md (обязательно для Phase 04+)
  4. plan/specs/v2/03-studio-managed-forms-and-3level-sdk.md (обязательно для Phase 07+)
  5. plan/specs/v2/05..08 (Dual-DB/SKD2/VOPR, RU Crypto/Sandbox/1C, Wasm/SEP-1865/FRB, Managed Forms/AxDataGrid)
  6. Фактическое дерево крейтов crates/aifina-rs/crates/ на текущем HEAD.

Что обновить в каждой карточке Phase 0N (НЕ переименовывая файлы и НЕ удаляя доменные/бухгалтерские требования!):
  - §1 Minimal Starting Reads: добавить ссылку на релевантный файл plan/specs/v2/01..08.
  - §2 Locked Write Set: заменить устаревшие Dart-серверные пути (apps/aifina-server, packages/aifina_*, modules/*)
    на точные Rust-крейты (crates/aifina-rs/crates/aifina-*, packs/ru/*, configs/*) и/или тонкие UI-пути (apps/aifina-client, apps/aifina-web).
  - §5 Executable Acceptance Gate Commands: заменить dart analyze/test для серверной логики на cargo fmt/clippy/test + aifina-gate.sh.
  - §6 Reviewer Checklist: синхронизировать имена крейтов и точные Rust-трейты.
  - Phase 0N PHASE.md: обновить §4 скрипт закрытия фазы.
Проверить: 0 битых относительных ссылок и зелёный `python3 plan/supervisor.py scout-prompt P<N>.<k>` для всех карточек фазы.
```

---

## 4. Статус архивных исследовательских отчётов и старых аудитов

**100% всех технических решений, SQL DDL, WIT-интерфейсов, версий библиотек, CVE-митигаций, правил нейминга и UI-контрактов** из исследований `0_chatgpt`, `18..21` и `research-prompts-v2` (`#22..#29` Carbon & Neon) полностью перенесены в `plan/specs/v2/01..08`, `plan/examples/` и карточки `plan/phases/`. Источником истины для исполнителей являются `plan/00-ARCHITECTURE-OVERRIDE.md`, `plan/specs/v2/01..08`, `plan/specs/ddl/00-*` и карточки `plan/phases/`.

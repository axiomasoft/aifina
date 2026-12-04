# План разработки платформы AiFina 2.0 (`plan/`)

> **Статус программы:** **`Session 2 + Independent Review (Codex Astra) FINALIZED — все 17 исследовательских треков поглощены (16 внешних серий Gemini Deep Research / 20 отчётов + прямой синтез R15), 75 ADR заморожены, 42 / 42 замечаний внутреннего аудита и 32 / 32 пункта независимого ревью закрыты, план на 100% готов к автономной разработке роем ИИ-агентов (/goal).`**
>
> - **Главный пульт оркестрации ИИ-роя (`89` задач в `13` фазах + ранний пилот `M0.5`):** [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](./EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md)
> - **Реестр закрытия 4-линзового аудита и независимого ревью Codex Astra (`42/42 + 32/32 CLOSED`):** [`AUDIT-CLOSURE-LEDGER.md`](./AUDIT-CLOSURE-LEDGER.md) · пакет и верификатор ревью [`аудит/README.md`](./аудит/README.md)
> - **Единый реестр архитектурных решений (`ADR-001 .. ADR-075`):** [`DECISIONS.md`](./DECISIONS.md)

---

## 1. Архитектурная формула целевой платформы `AiFina 2.0`

**AiFina 2.0** — полноценный двуликий AI-native аналог платформы и типовых конфигураций «1С:Предприятие 8.3» в экосистеме `Axioma`: **«Ядро прикладных метаданных + Трёхконтурная Главная книга (Субкниги + MGMT + РСБУ 94н / НУ ПБУ 18/02) + Налоги РФ 2026+ и `.atcp v2` + ЮЗЭДО / УКЭП / Банки + 10-секундный Кокпит Владельца и Рабочее место Главбуха + Визуальный/AI Конструктор `AiFina Studio` (`axioma_dev_sdk 2.0`) + B2B2C Мультибухгалтерия + Отраслевые конфигурации и Маркетплейс `RegHub`»**.

```mermaid
flowchart TB
    subgraph Clients["Единый клиентский слой Flutter 3.47.3 (Web dart2wasm/skwasm · Desktop · Mobile)"]
        OwnerUX["Кокпит Владельца (<= 10 с, Cash Gap P10/P50/P90, 2D-бюджет AXF <= 7 разделов)"]
        ChiefUX["Пульт Главбуха и Аутсорсера (AxDataGrid 100k+ строк, СКД 2.0, 0 модального стекинга)"]
        StudioUX["AiFina Studio (Визуальный + AI конструктор AxiomaIR <-> Dart AST, Zero-DDL cst_*)"]
    end

    subgraph CoreDart["Ядро бизнес-логики и учёта на Dart ^3.13.0 (Relic ^2.0.1 + erp-sdk 17 core + 8 contracts)"]
        Bus["CommandBus + PDP AuthZ (p99 <= 2 мкс, 8 ролей, Adaptive SoD, ai_forbidden = true на списание)"]
        Ledger["Трёхконтурная ГК (MGMT + RSBU 94н + MGMT_ELIM, Zero-Reposting, int64 копейки, WORM сторно)"]
        Tax["Налоги РФ 2026+ (НДС 22% стр. 5б, УСН 20М/5%/7%/15% решётка, ОСНО 25%, ЕНС 68.90, ЗУП 5-ступ. НДФЛ)"]
        MCP["Stateless MCP 2026-07-28 (POST /mcp/v1, 128 + 6 + 10 тулов, 5 AI-агентов, R0SubstringGuard)"]
    end

    subgraph RustEngine["Вычислительный и крипто-контур Rust Edition 2024 (crates/aifina-rs — 0% бизнес-логики учёта!)"]
        R1["aifina-render: Typst 0.15.1 PDF/A-2u & PDF/A-3u + O(1) потоковый XLSX ZIP64 (<= 32 MiB)"]
        R2["aifina-xml-xsd: quick-xml windows-1251 + calamine =0.26.1 + офлайн XSD ФНС/СФР/ЭДО (KsRuleAst в Dart)"]
        R3["aifina-crypto-gost (#![forbid(unsafe_code)]): ГОСТ 34.10/34.11, Split CAdES-X/A, 7-шаговый МЧД 003"]
        R4["aifina-wasm-host & aifina-olap: WASI 0.2 (<= 10M fuel, <= 16 MiB, <= 15 ms) + 3-Gate сверка ОСВ 1С"]
        R5["Оболочки: aifina-ffi (Native Assets + StorageSafetyGate + PKCS#11) | aifina-sidecar (Axum + bwrap --tmpfs /run)"]
    end

    subgraph Storage["Три равноправных контура хранения с побайтовым Dual-DB паритетом (T01..T14)"]
        C1["Контур 1 Standalone: SQLite3MultipleCiphers 2.7.1 (ChaCha20-Poly1305, WAL, > 4 ГБ)"]
        C2["Контур 2 Local Server On-Prem: AOT dart build cli + PG 19 / SQLite + Air-Gap AI Pack + .axlic 3/5"]
        C3["Контур 3 Cloud SaaS 152-ФЗ: Tiered PG 19.0 + Yandex Odyssey 1.3+ + Парный FORCE RLS (8-GUC пролог)"]
    end

    Clients --> Bus
    Bus --> Ledger & Tax & MCP
    Ledger & Tax & MCP <-->|"9-методный RustComputePort (C11 ABI 32B / HTTP)"| R5
    R5 --> R1 & R2 & R3 & R4
    Ledger & Tax --> C1 & C2 & C3
```

### Ключевые архитектурные опоры
1. **Чёткое разделение `Dart` и `Rust` (`ADR-001`, `ADR-002`):**
   - **100% учётной, налоговой, кадровой логики, метаданных, `AuthZ` и ИИ-оркестрации живёт на `Dart ^3.13.0` / `Flutter 3.47.3` / `Relic ^2.0.1`** поверх живого ядра `packages/erp-sdk` (`17 core + 8 contracts` пакетов) и протокола `axiomasoft/agentools` (`L3`, `213/213` векторов `PHP 8.6 <-> Dart`).
   - **Весь CPU-bound рендеринг, парсинг гигантских таблиц/XML, ГОСТ-криптография, песочница WASI 0.2 и векторная сверка вынесены в единый Rust Workspace `crates/aifina-rs` (`Edition 2024`, `rustc 1.99.1`, `unwrap_used = "deny"`, `panic = "unwind"` с `catch_unwind -> 255`, `0%` бухгалтерских и налоговых правил внутри Rust)** и вызываются через единый `RustComputePort` (на Desktop и On-Prem — через C11 FFI Native Assets `aifina-ffi`, в Cloud SaaS — через изолированный `aifina-sidecar` с `bwrap --unshare-net --tmpfs /run`).
2. **12 незыблемых законов ядра:** `0 float/double` в деньгах, ставках и количествах (`int64` минорных единиц + `BigInt` + `Decimal(34)`, запрет `dart2js`); `100% append-only` WORM-проводки в `fin_journal_line` (`0` колонок ПР/ВР, только Красное сторно `is_red_storno` с 4-колоночным потолком `I3`: `amount_minor, base_amount_minor, nu_amount_minor, qty_micro`); `Rules-as-Data` в ацикличных подписанных пакетах `.atcp v2` внутри `.atcp-bundle` (`0` налоговых констант в коде, реформа РФ 2026+ по `425-ФЗ`/`176-ФЗ` и заморозка порога УСН на 2027–2029 по `228-ФЗ`); единый первичный факт для Субкниг + `MGMT` + `RSBU`/`НУ`; `SemanticQuery` как единственный аналитический движок для UI и MCP; `ai_forbidden = true` на исполнение платежей + `FrozenPlanBounds` против XPIA; этика лицензий `Valid -> Grace -> Read-Only` (`INV-BILL-2`, единый выпуск `.axlic` с монотонным `envelopeSeq` в `apps/control-plane`); парный `RESTRICTIVE + PERMISSIVE` PG 19 `FORCE RLS` на едином 8-GUC прологе; запрет monkey-patching `&Вместо`; `0` строк `'aifina'` в `erp-sdk` и кросс-провайдерный закон `executor != reviewer` в `:ro` `bwrap`.

---

## 2. Навигация по всем уровням плана (`Zero-Noise` карта из 225 файлов)

### Уровень 0 — Корневой архитектурный синтез и мастер-реестры (`plan/`)

| Документ | Назначение |
|---|---|
| [`00-VISION-AND-EVOLUTION-SYNTHESIS.md`](./00-VISION-AND-EVOLUTION-SYNTHESIS.md) | Эволюция продукта до полноценного AI-native аналога 1С, закрытие 24 исторических коллизий (`C-01..C-24`) и 12 незыблемых инвариантов ядра |
| [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](./01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md) | Макро-формула стека (`Dart + Relic + Rust crates/aifina-rs`), матрица 3 контуров развёртывания, дерево монорепо `aifina/` и швы роста |
| [`02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md`](./02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md) | 6 примитивов метаданных без травм 1С, трёхконтурная ГК (`MGMT + RSBU + MGMT_ELIM`), `Zero-Reposting`, налоги РФ 2026+ и `.atcp v2` |
| [`03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md`](./03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md) | Иерархия `L0..L3` (`Tiered PG 19 + Odyssey`), 8 ролей и активные персоны, `PII Vault` 152-ФЗ, 3 плоскости `.axlic` + `Tariffler` и B2B2C аутсорсинг |
| [`04-AI-MCP-UX-AND-EXTENSIBILITY.md`](./04-AI-MCP-UX-AND-EXTENSIBILITY.md) | `Stateless MCP 2026-07-28`, 5 AI-агентов учёта, СКД 2.0, двуликий UX (`AXF`), `AiFina Studio` + `axioma_dev_sdk 2.0` + `Fluent Query DSL` и швы экосистемы |
| [`05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md`](./05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md) | Сводная дорожная карта `13` фаз (`Phase 00..12`, эшелоны `M1..M4`), таблица `100%` закрытия всех `23` развилок `DF-01..DF-23` и конвейер верификации |
| [`DECISIONS.md`](./DECISIONS.md) | **Мастер-реестр всех 75 замороженных архитектурных решений (`ADR-001 .. ADR-075`)** с трассировкой на модули, `DF-*`, `C-*` и `Premortem К1..К6` |
| [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](./EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) | **Главный ростер ИИ-роя (`89` задач `P0.1..P12.6`)**, бюджет усилий моделей, изоляция `:ro` `bwrap`, стоп-триггеры `D6-1..D6-5` и готовый промпт `/goal` |
| [`AUDIT-CLOSURE-LEDGER.md`](./AUDIT-CLOSURE-LEDGER.md) | **Поштучный леджер закрытия 42 замечаний враждебного 4-линзового аудита (`L1-01..L4-09`, `0` открытых дефектов)** и квитанции автопроверок |

---

### Уровень 1 — Кластеры архитектурных решений (`plan/decisions/01..10-*.md`)

| Кластер | Диапазон ADR | Тематика |
|---|---|---|
| [`decisions/01-platform-stack-rust-and-3-contours.md`](./decisions/01-platform-stack-rust-and-3-contours.md) | `ADR-001 .. ADR-008` | Стек `Dart + Relic ^2.0.1`, границы `Rust crates/aifina-rs`, `ULID` + `ext_identity_link`, `sqlite3mc 2.7.1`, `Slot A/B`, `dart2wasm` и 17 пакетов `erp-sdk` |
| [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](./decisions/02-tenancy-access-licensing-and-whitelabel.md) | `ADR-009 .. ADR-016` | `Tiered PG 19 + Odyssey`, парный `FORCE RLS` (8-GUC), `L0..L3`, 8 персон и SoD, двухключевой `PII Vault`, 3 плоскости `.axlic` и консолидация ВГО |
| [`decisions/03-metadata-ledger-and-zero-reposting.md`](./decisions/03-metadata-ledger-and-zero-reposting.md) | `ADR-017 .. ADR-023` | 6 примитивов метаданных, План счетов 94н + `000.OB`, 3 книги и `ReconBridgeCode`, `Zero-Reposting`, клиринг `60/62 + 76.АВ`, 5 дат и мультивалюта ПБУ 3 / 363-ФЗ |
| [`decisions/04-tax-fsbu-regcloud-and-ens.md`](./decisions/04-tax-fsbu-regcloud-and-ens.md) | `ADR-024 .. ADR-032` | НДС `22%` (425-ФЗ, стр. `5б`), УСН `20 млн ₽` (`425-ФЗ` / `228-ФЗ`) и решётка КУДиР `15%`, ПБУ 18/02 № 121н, ФСБУ 6/26/25/4 (`v5.11`), `.atcp v2` и ЕНС `68.90` |
| [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](./decisions/05-edo-ukep-archive-and-bank-treasury.md) | `ADR-033 .. ADR-040` | УПД `5.03` / УКД `5.02`, роуминг ЭДО и УС до `2027-01-11`, Split ГОСТ `CAdES-X/A` + МЧД `003`, XPIA-safe OCR, архив 402-ФЗ, банки, `57.03` и прогноз кассовых разрывов |
| [`decisions/06-trade-inventory-and-marketplace-sellers.md`](./decisions/06-trade-inventory-and-marketplace-sellers.md) | `ADR-041 .. ADR-046` | Склад `FIFO/AVCO` (`ZQC-01`), `inv_lot_lineage`, неотфактурованные поставки и ТЗР, Честный ЗНАК (`FBO 00005` vs `FBS`) + РНПТ УСН `5%/7%`, селлеры WB/Ozon/ЯМ и ЕАЭС |
| [`decisions/07-payroll-hr-zup-and-ndfl.md`](./decisions/07-payroll-hr-zup-and-ndfl.md) | `ADR-047 .. ADR-051` | Бесшовный переключатель `M1 HR Lite <-> conf:payroll_zup` (`0 ALTER TABLE`), вытеснение, ПП № 540, 5-ступенчатый НДФЛ + РК/СН `2006`, взносы МСП № 4125-р, `6-НДФЛ/РСВ/ЕФС-1` и ФССП |
| [`decisions/08-skd2-ux-and-1c-migration.md`](./decisions/08-skd2-ux-and-1c-migration.md) | `ADR-052 .. ADR-057` | СКД 2.0 (`SemanticQuery` + `rpt_rollup`), `AxDataGrid` (`trina_grid`), Кокпит Владельца vs Пульт Главбуха, командная палитра и миграция из 1С (`AiFina_Extractor.epf` + 3-Gate ОСВ) |
| [`decisions/09-studio-sdk-agentools-and-ai.md`](./decisions/09-studio-sdk-agentools-and-ai.md) | `ADR-058 .. ADR-065` | `AxiomaIR v2 <-> axioma_dev_sdk 2.0`, `axioma_query_dsl`, WASM-хуки и `Promote to Module plg_*`, `axioma_agentools` L3, `Stateless MCP`, 5 AI-копилотов и Air-Gap AI Pack |
| [`decisions/10-ecosystem-reghub-verification-and-swarm.md`](./decisions/10-ecosystem-reghub-verification-and-swarm.md) | `ADR-066 .. ADR-075` | Швы `FinBridge` (`Billium`), `FlexCRM`, `conf-construction` ПБУ 2/2008, `AiResto`, `Agelto`, маркетплейс `RegHub` (4-барьерный Kill-Switch, MoR), PITR-защита, `VOPR 10k`, 17 AST-линтов и устав ИИ-роя |

---

### Уровень 2 — Доменные инженерно-методологические спецификации (`plan/domains/01..10-*.md`)

| Домен | Файл спецификации | Ключевое наполнение |
|---|---|---|
| **Домен 01** | [`domains/01-metadata-kernel-and-triple-book-gl.md`](./domains/01-metadata-kernel-and-triple-book-gl.md) | 6 примитивов метаданных, План счетов 94н + забаланс `000.OB`, 3 книги, `SettlementAllocationEngine` (`60/62 + 76.АВ`), 5 дат и `MonthCloseDAG` |
| **Домен 02** | [`domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](./domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) | НДС `22%` / переход 2025–2026 / стр. `5б`, УСН `20М/5%/7%/15%`, налог на прибыль `25%` и ПБУ 18/02, ФСБУ 6/14/26/25/28/4, пакеты `.atcp v2` и ЕНС `68.90` |
| **Домен 03** | [`domains/03-open-banking-treasury-and-cash-forecasting.md`](./domains/03-open-banking-treasury-and-cash-forecasting.md) | OpenAPI топ-6 банков РФ, 4-уровневый дедуп выписок, платёжки 58н, эквайринг/СБП `57.03`, платёжный календарь, щит `55.ИГК` и квантильный прогноз `P10/P50/P90` |
| **Домен 04** | [`domains/04-primary-docs-edo-ukep-mchd-and-archive.md`](./domains/04-primary-docs-edo-ukep-mchd-and-archive.md) | УПД `5.03` / УКД `5.02` / ЭТРН, Диадок и СБИС, Split ГОСТ УКЭП `CAdES-X Long Type 1` -> `CAdES-A`, 7-шаговый валидатор МЧД `003`, XPIA-safe OCR и архив 402-ФЗ + ст. 93 НК |
| **Домен 05** | [`domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md`](./domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md) | Куб `SemanticQuery`, инкрементальные `rpt_rollup*`, стандартные бухотчёты с drill-down, 2D-бюджет `AXF` для Владельца и Главбуха, выгрузка `.epf` из 1С и 3-Gate сверка `000 === 0` |
| **Домен 06** | [`domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md`](./domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) | `Control Plane` (`11` таблиц `aifina_cp`), `Partner/Holding Affinity`, 4-секундный переезд подов, конвейер бухфирмы на 500 баз, матрица `ICMR` и элиминация 5 классов ВГО (`MGMT_ELIM`) |
| **Домен 07** | [`domains/07-trade-fifo-inventory-and-marketplace-sellers.md`](./domains/07-trade-fifo-inventory-and-marketplace-sellers.md) | Разделение физ. и стоимостного склада, `FIFO/AVCO` (`ZQC-01`), короткие позиции и ТЗР, Честный ЗНАК и гибридный роутер РНПТ, отчёты селлеров WB/Ozon/ЯМ и статистика ФТС ЕАЭС |
| **Домен 08** | [`domains/08-payroll-hr-zup-ndfl-and-insurance.md`](./domains/08-payroll-hr-zup-ndfl-and-insurance.md) | Штатное расписание GiST, матрица вытеснения и ст. 137 ТК РФ, средний заработок ПП № 540, 5 ступеней НДФЛ + РК/СН `2006`, взносы МСП № 4125-р, сводный счёт `70` (`k >= 3`), ФССП и отчётность |
| **Домен 09** | [`domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md`](./domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) | Двусторонняя синхронизация `AxiomaIR v2 <-> Dart SDK 2.0` (`IrKeyLedger`), `axioma_query_dsl`, песочница WASM под `SAVEPOINT` и 3-фазный онлайн-промоушен `cst_* -> plg_*` |
| **Домен 10** | [`domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md`](./domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) | Протокол `Stateless MCP 2026-07-28`, `Prepare -> Edit -> Approve -> Commit`, 5 AI-агентов + `KnowKit R0SubstringGuard` + радар ст. 54.1 НК, Air-Gap AI, швы экосистемы и маркетплейс `RegHub` |

---

### Уровень 3 — Мастер-спецификации по 5 инженерным осям (`plan/specs/S01..S05` + 20 подспецификаций)

| Ось | Корневой индекс оси | Детальные инженерные подспецификации |
|---|---|---|
| **`S01` — Схема БД, паритет СУБД и матрица `FORCE RLS`** | [`specs/S01-database-schema-parity-and-rls-matrix.md`](./specs/S01-database-schema-parity-and-rls-matrix.md) | [`ddl/00-conventions-types-triggers-and-rls-templates.md`](./specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`ddl/01-control-plane-and-sdk-baseline-tables.md`](./specs/ddl/01-control-plane-and-sdk-baseline-tables.md) · [`ddl/02-core-org-parties-pii-and-ledger-tables.md`](./specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](./specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`ddl/04-studio-ai-seams-and-configurations-tables.md`](./specs/ddl/04-studio-ai-seams-and-configurations-tables.md) |
| **`S02` — Сквозные учётные и межсистемные потоки (`E2E-01..24`)** | [`specs/S02-e2e-accounting-tax-and-ecosystem-flows.md`](./specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) | [`flows/01-posting-red-storno-advance-clearing-and-late-docs.md`](./specs/flows/01-posting-red-storno-advance-clearing-and-late-docs.md) · [`flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](./specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) · [`flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](./specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) · [`flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md`](./specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) |
| **`S03` — Внешние контракты, OpenAPI, C-ABI, MCP и `.atcp v2`** | [`specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md`](./specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) | [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) (`123` маршрута, `38` RFC 9457 кодов, C-ABI) · [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) · [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) (`128+6+10` тулов, `6` саг) |
| **`S04` — Доступ, персоны, SoD, конвейер аутсорсера и лицензии** | [`specs/S04-access-personas-sod-and-3plane-licensing.md`](./specs/S04-access-personas-sod-and-3plane-licensing.md) | [`access/01-abilities-roles-and-active-persona-matrix.md`](./specs/access/01-abilities-roles-and-active-persona-matrix.md) (`78` привилегий, `9` `ai_forbidden`) · [`access/02-sod-rules-is-sensitive-and-partner-conveyor.md`](./specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md) · [`access/03-3plane-licensing-tariffler-slots-and-quotas.md`](./specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md) |
| **`S05` — Формальные аксиомы, `324` Golden-вектора, PR в SDK и CI** | [`specs/S05-formal-invariants-golden-tax-and-upstream-prs.md`](./specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) | [`safety/01-formal-accounting-and-tax-invariants.md`](./specs/safety/01-formal-accounting-and-tax-invariants.md) (`VOPR`, `T01..T14`) · [`safety/02-statutory-golden-vectors-and-xsd-ks-harness.md`](./specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md) (`12` семейств / `324` вектора) · [`safety/03-upstream-packages-pr-blueprint.md`](./specs/safety/03-upstream-packages-pr-blueprint.md) · [`safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md`](./specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) (`L01..L17`, `M01..M12`, `F01..F15`) |

---

### Уровень 4 — Валидированные эталонные схемы, SQL-миграции, Rust C-ABI, AXF и Golden-векторы (`plan/examples/`)

- **JSON Schema Draft 2020-12 (`6` файлов + схема манифеста 1С):** [`atcp-v2-manifest.schema.json`](./examples/schemas/atcp-v2-manifest.schema.json) · [`atcp-v2-xsd-mapping.schema.json`](./examples/schemas/atcp-v2-xsd-mapping.schema.json) · [`axioma-ir-v2.schema.json`](./examples/schemas/axioma-ir-v2.schema.json) · [`finbridge-accounting-fact.v1.schema.json`](./examples/schemas/finbridge-accounting-fact.v1.schema.json) · [`axioma-entitlement-envelope.v1.schema.json`](./examples/schemas/axioma-entitlement-envelope.v1.schema.json) · [`mcp-tool-descriptor.v1.schema.json`](./examples/schemas/mcp-tool-descriptor.v1.schema.json)
- **Эталонные стартовые расчётные и протокольные Golden-векторы (`5` наборов: `13` учётных/налоговых векторов с `51` сбалансированной проводкой + `10` протокольных векторов JCS/идемпотентности; полный регуляторный корпус из `324` векторов строится и пиннится в `P4.5`):** [`vat-22pct-and-2025-2026-transition.json`](./examples/golden-vectors/vat-22pct-and-2025-2026-transition.json) · [`usn-15pct-3condition-fifo-lattice.json`](./examples/golden-vectors/usn-15pct-3condition-fifo-lattice.json) · [`ndfl-2026-5step-and-sme-insurance.json`](./examples/golden-vectors/ndfl-2026-5step-and-sme-insurance.json) · [`fsbu25-lease-36m-and-account62-reconciliation.json`](./examples/golden-vectors/fsbu25-lease-36m-and-account62-reconciliation.json) · [`rfc8785-jcs-and-source-fact-ref-vectors.json`](./examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json)
- **Эталонные SQL-миграции PG 19 + SQLite 3 STRICT (`4` файла):** [`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`](./examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql) · [`0002_ledger_dual_balance_red_storno_and_worm_triggers.sql`](./examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql) · [`0003_bitemporal_gist_open_items_and_pii_vault.sql`](./examples/migrations/0003_bitemporal_gist_open_items_and_pii_vault.sql) · [`0004_drift_sqlite_strict_parity_triggers.sql`](./examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql)
- **Rust Workspace & C11 FFI ABI:** [`Cargo.workspace.toml`](./examples/rust/Cargo.workspace.toml) · [`aifina_rs_ffi.h`](./examples/rust/aifina_rs_ffi.h)
- **Декларативные макеты `AXF v1` и обработка выгрузки из 1С:** [`owner-cockpit-home.axf.yaml`](./examples/axf/owner-cockpit-home.axf.yaml) · [`chief-accountant-osv-workbench.axf.yaml`](./examples/axf/chief-accountant-osv-workbench.axf.yaml) · [`AiFina_Extractor_Spec_and_BSL_Core.md`](./examples/onec-extractor/AiFina_Extractor_Spec_and_BSL_Core.md) · [`extraction-manifest.v1.schema.json`](./examples/onec-extractor/extraction-manifest.v1.schema.json)

---

### Уровень 5 — 13 фаз и 89 механических карточек автономной разработки (`plan/phases/phase-00..12/`)

| Фаза | Эшелон | Карточки | Индекс фазы | Краткое содержание |
|---|---|---:|---|---|
| **Phase 00** | `M1 Core` | `P0.1 .. P0.7` (`7`) | [`phase-00/PHASE.md`](./phases/phase-00-ecosystem-and-sdk-upstream-prs/PHASE.md) | Продуктово-нейтральные апстрим-PR в `erp-sdk` (`17 core + 8 contracts`, PG 19 8-GUC, `.atcp v2`), `agentools`, `billium`, `tariffler`, `vaulter`, `knowkit`, `proxyma` (`0` `'aifina'`) |
| **Phase 01** | `M1 Core` | `P1.1 .. P1.7` (`7`) | [`phase-01/PHASE.md`](./phases/phase-01-monorepo-rust-engine-and-ci-chassis/PHASE.md) | Монорепозиторий `aifina/`, чистые порты `aifina_ports`, Rust-движок `crates/aifina-rs` (`5` крейтов + `ffi`/`sidecar`), сервер `Relic ^2.0.1`, клиент `sqlite3mc 2.7.1` и 17 AST-линтов |
| **Phase 02** | `M1 Core` | `P2.1 .. P2.7` (`7`) | [`phase-02/PHASE.md`](./phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/PHASE.md) | `Control Plane` (`11` таблиц `aifina_cp`), `Tiered PG 19 + Odyssey`, парный `FORCE RLS` (`M01..M12`), 4-сек переезд подов, 8 персон + SoD, `PII Vault`, лицензии `.axlic` и B2B2C кабинет бухфирмы |
| **Phase 03** | `M1 Core` | `P3.1 .. P3.7` (`7`) | [`phase-03/PHASE.md`](./phases/phase-03-metadata-kernel-and-triple-book-gl/PHASE.md) | 6 примитивов метаданных, План счетов 94н + `000.OB`, 3-контурная ГК и Красное сторно, клиринг `60/62 + 76.АВ`, 5 дат и ПБУ 22, мультивалюта ПБУ 3 / 363-ФЗ, `MonthCloseDAG`, ПБУ 18/02 и `M1 HR Lite` |
| **Phase 04** | `M1 Core` | `P4.1 .. P4.8` (`8`) | [`phase-04/PHASE.md`](./phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/PHASE.md) | Загрузчик `.atcp v2` и `KsRuleAst`, НДС `22%` (`5б`), УСН `20М/5%/7%/15%`, ОСНО `25%` / АУСН / ПСН / турналог, корпус **`324` Golden-векторов + `xsd_mirror`**, `Law Watch`, ТКС и ЕНС `68.90` |
| **Phase 05** | `M1 Core` | `P5.1 .. P5.6` (`6`) | [`phase-05/PHASE.md`](./phases/phase-05-open-banking-treasury-and-cash-forecast/PHASE.md) | OpenAPI топ-6 банков через `Proxyma`, 4-уровневый дедуп выписок и `isTainted` категоризатор, платёжки 58н (`3` барьера против ИИ-списания), эквайринг `57.03`, казначейство и прогноз `P10/P50/P90` |
| **Phase 06** | `M1 Core` | `P6.1 .. P6.8` (`8`) | [`phase-06/PHASE.md`](./phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/PHASE.md) | Первичка и УПД `5.03` / УКД `5.02` / ЭТРН, Диадок и СБИС, Split ГОСТ УКЭП + МЧД `003`, XPIA-safe OCR и антифрод BEC, архив 402-ФЗ + ст. 93 НК, ФСБУ 6/14/26/28, ФСБУ 25 лизинг и БФО ФСБУ 4 (`v5.11`) |
| **Phase 07** | `M1 Core` | `P7.1 .. P7.8` (`8`) | [`phase-07/PHASE.md`](./phases/phase-07-skd2-dual-ux-studio-and-1c-migration/PHASE.md) | СКД 2.0 (`SemanticQuery` + `aifina-olap`), бухотчёты с drill-down и XLSX ZIP64, `AxDataGrid`, Кокпит Владельца + Пульт Главбуха, конструктор `AiFina Studio`, WASM-хуки, `.epf` выгрузка 1С и 3-Gate сверка |
| **Phase 08** | **`M1 Core Gate`** | `P8.1 .. P8.7` (`7`) | [`phase-08/PHASE.md`](./phases/phase-08-agentools-mcp-ai-copilots-and-airgap/PHASE.md) | `Stateless MCP 2026-07-28` (`128` тулов), 2-TX `Prepare-Commit` + `aifina-dev-mcp`, саги и автопилот выписок `Tier 3`, `AI Month-Close` + `AI CFO`, `KnowKit R0SubstringGuard` + ст. 54.1 НК, Air-Gap AI и **рубеж `P8.7` Double Review** |
| **Phase 09** | `M2 Seams` | `P9.1 .. P9.6` (`6`) | [`phase-09/PHASE.md`](./phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/PHASE.md) | Продуктивные мосты `FinBridge` (`Billium` `Δ_62 === 0`), `FlexCRM` (`skwasm` виджеты, федеративный MCP и у.е., двухрежимный табель Т-13), `AiResto` (`conf-resto`, ТТК, льгота `3 млрд ₽`) и `Agelto` (`55.ИГК`) |
| **Phase 10** | `M2 Trade` | `P10.1 .. P10.6` (`6`) | [`phase-10/PHASE.md`](./phases/phase-10-conf-trade-fifo-and-marketplace-sellers/PHASE.md) | `conf-trade-warehouse` (`FIFO/AVCO` `ZQC-01`, короткие позиции, неотфактурованные `60.НФ`, ТЗР, Честный ЗНАК `00005` vs `FBS`, гибрид РНПТ УСН `5%/7%`) и `conf-marketplace-sellers` (WB/Ozon/ЯМ, СПП/баллы, ЕАЭС) |
| **Phase 11** | `M3 ZUP` | `P11.1 .. P11.6` (`6`) | [`phase-11/PHASE.md`](./phases/phase-11-conf-payroll-hr-zup-and-statutory/PHASE.md) | Полный ЗУП `conf-payroll-hr` (`0 ALTER TABLE` свитч): ШР GiST и `hr_efs1_outbox`, матрица вытеснения и ст. 137 ТК, ПП № 540 + СЭДО СФР + резерв `96.01`, 5-ступ. НДФЛ + МСП `15%`, ФССП и XSD/КС `6-НДФЛ/РСВ/ПСВ/ЕФС-1` |
| **Phase 12** | **`M4 GA Gate`** | `P12.1 .. P12.6` (`6`) | [`phase-12/PHASE.md`](./phases/phase-12-construction-holding-vgo-reghub-and-release-gate/PHASE.md) | `conf-construction` ПБУ 2/2008 (`46.02`, КС-2/3, М-15), `conf-holding-vgo` (5 классов ВГО `MGMT_ELIM`), онлайн `Promote to Module plg_*`, маркетплейс `RegHub`, `VOPR 10k` + `F01..F15` + `Mutation >= 90%` и **финал `P12.6` Double Review** |

---

### Уровень 6 — Первичные аудиты кодовой базы и корпус исследований (`plan/artifacts/`, `plan/research/`)

- **Аудиты живой экосистемы и архивных итераций (`plan/artifacts/`):**
  - [`artifacts/01-early-docs-and-legacy-plan-audit.md`](./artifacts/01-early-docs-and-legacy-plan-audit.md) — ранние концепции, боли 1С v2.1 и архивный план июля 2026
  - [`artifacts/02-master-plan-v3-and-erp-research-audit.md`](./artifacts/02-master-plan-v3-and-erp-research-audit.md) — `00_MASTER_PLAN_V3` и 32 файла исследований `Research/ERP/`
  - [`artifacts/03-erp-impl-and-finance-boundary-audit.md`](./artifacts/03-erp-impl-and-finance-boundary-audit.md) — `Research/ERP-IMPL/` и октябрьские контракты `Research/Финансы/`
  - [`artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md`](./artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md) — аудит живого кода `erp-sdk` (`809 PASS`), `agentools` (`213/213`), `billium`, `flexcrm`, `airesto`
  - [`artifacts/05-github-packages-rust-and-code-signatures-audit.md`](./artifacts/05-github-packages-rust-and-code-signatures-audit.md) — сквозной аудит всех `33` репозиториев организации `axiomasoft/*`, Rust-крейтов `agenthub` и всех `72` сигнатур `SchemaTable` ядра `erp-sdk`
- **Корпус 17 исследовательских треков (`plan/research/`):** [`research/INDEX.md`](./research/INDEX.md) (17 исходных промптов `01..17-*.txt`, 20 полученных внешних `.md` отчётов Gemini Deep Research по 16 трекам в `plan/research/output/` и прямой синтез верификационного трека `R15` по `15-ci-verification-formal-accounting-invariants-and-ai-swarm-execution.txt` + `Research/ERP-IMPL/`, на 100% поглощённые в `DECISIONS.md`, `domains/` и `specs/`).
- **Независимое внешнее ревью плана (`Codex Astra`, `32` адресных утверждения `1a..E5`) и машинный верификатор `verify.mjs`:** [`аудит/README.md`](./аудит/README.md) · [`аудит/ЗАДАНИЕ-РЕЦЕНЗЕНТУ.md`](./аудит/ЗАДАНИЕ-РЕЦЕНЗЕНТУ.md) · [`аудит/07-карта-утверждений.md`](./аудит/07-карта-утверждений.md).

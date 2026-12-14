# Визуальный Атлас Архитектуры, Карта Пакетов и Полная Выжимка Консилиума 3 Моделей

> **Дата фиксации:** 2026-12-14 (Итог Этапа 2 проектирования)  
> **Участники консилиума:** **Gemini 4 Neon (XHigh)** *(ведущий синтезатор + 6 кластерных аналитиков)* + **GPT-6.3 Astra (xHigh)** *(аудит живого кода 4 репозиториев, 155k токенов)* + **Claude Opus 5.5 (High)** *(хирургический аудит 6 критических узлов)*  
> **Зачем создан этот документ:** Весь план запуска огромен (**17 отчётов Deep Research ≈ 1.7 млн знаков** включая `DR-07` Flutter UI & `Themeply` + ревизия Flutter 3.50 `A2UI 1.0` / `Stable Native Interop` / `Genkit Dart 1.0` + 8 ADR + 8 вех Слоя 1 / 24 атомарных слайса + 9 блоков Слоя 2). Этот атлас даёт **полное визуальное понимание всей системы на 6 диаграммах**, **единый справочник всех новых и существующих пакетов** и **100% выжимку всех мыслей трёх моделей**, чтобы ни одна ценная инженерная идея не потерялась при переходе к разработке.

---

## 1. Стратегия Двух Слоёв (Главный принцип исполнения)

```mermaid
flowchart LR
    W0["Wave-0 Hygiene P0: Apple G2, Wasmtime LTS, sqlite3mc 2.8.0, AGENTS.md Vue"]
    subgraph Layer1["Слой 1 — Лёгкий рабочий MVP (W1-M1..W1-M8: утверждаем живые контракты и вскрываем сложности)"]
        M1["W1-M1: erp-sdk v2 + paritone + Tariffler/Billium DB"]
        M2["W1-M2: portal-kit + Dedicated Cloud + OIDC SSO + PITR"]
        M3["W1-M3: 1C Tariffs + SeatLeasePort + Autonomous LAN Hub"]
        M4["W1-M4: Design Lock + Flutter Desktop 12/12 + Onboarding"]
        M5["W1-M5: Vue 3.5 Web 12/12 + AxDataGrid + Deal-Invoices"]
        M6["W1-M6: AiFina Enterprise Vertical + Rust WIT + Vibe SDK"]
        M7["W1-M7: Multi-Chat + Dual-MCP + Approval Token + ControLLM"]
        M8["W1-M8: PubHub MVP + J1..J5 + Lost-Response + FlexCRM Brief"]
    end
    GATE{"Слой 1 GREEN: Все J1..J5 + 5 Lost-Response + PITR"}
    subgraph Layer2["Слой 2 — Глубокая детализация ПОСЛЕ Слоя 1 (W2-01..W2-09: все мысли зафиксированы в WAVE2-BACKLOG.md)"]
        W2A["W2-01..03: HA LAN/HSM, Full Enterprise/JS-WASM, Rust Write Tariffler"]
        W2B["W2-04..06: Mobile/Win-Vulkan/UKЭП/SEP-1865, Hybrid Sync, Air-Gap AI/OCR"]
        W2C["W2-07..09: Paid PubHub MoR, FlexCRM/AiResto, Shared Pod 600 SMB/Forgejo"]
    end

    W0 --> M1
    M1 --> M2 --> M3
    M1 --> M4 --> M5
    M1 --> M6
    M3 & M5 & M6 --> M7 --> M8 --> GATE
    GATE --> W2A & W2B & W2C
```

- **Слой 1 (Волна 1 MVP):** максимально лёгкий, быстрый, но **честный end-to-end комплекс** — 0 замаскированного водопада, 100% проверка живых контрактов, 3 ранних чекпоинта (`после M3`, `после M5`, `после M6`), обязательные проверки **потери ответа после фиксации** и **PITR восстановления**.
- **Слой 2 (Волна 2):** **НЕ микро-детализируется сейчас** в десятки карточек — но **100% того, что и как нужно будет сделать**, уже подробно зафиксировано в [`wave2/WAVE2-BACKLOG.md`](wave2/WAVE2-BACKLOG.md), чтобы после зелёного Слоя 1 перейти к детализации без потери ни одной мысли и без переписывания 12 несущих швов!

---

## 2. Полная карта взаимодействия всей экосистемы (5 ключевых диаграмм)

### Диаграмма 1 — Макро-архитектура: кто с кем взаимодействует
```mermaid
flowchart TB
    subgraph L0["Слой 0 — Глобальный кросс-языковой стандарт (PHP + Rust)"]
        PGK["packages/paritone (spec/v1, behavior, paritone-migrations.v1, conformance CLI)"]
        THM["packages/themeon / Themeply (DTCG 2025.10 OKLCH -> Vue CSS + @themeply/flutter Dart)"]
    end

    subgraph PORTALS["Конвейер порталов (PHP 8.4-8.6 + Vue 3.5)"]
        PK["packages/portal-kit (core + oidc 0-Laravel + laravel + Vue UI)"]
        TRF["packages/tariffler (Универсальный PHP + Rust: 37 таблиц trf_*)"]
        CLLM["packages/controllm (Биллинг ИИ + маршрутизация 152-ФЗ)"]
        TEN["packages/tenant + azguard + packman"]
        PUB["packages/pubhub (Единый каталог и кабинет разработчика)"]
    end

    subgraph RUST["Критические Rust-сервисы и 4-слойный ERP/AiFina стек"]
        BIL["packages/billium-rust (Деньги, QuoteSnapshot, AR, MoR)"]
        ERP["packages/erp-sdk (axioma-*: Core, Studio, Licensing, Authz, WASM)"]
        AF["aifina Core + packs/ru (Бухгалтерия, Налоги, Банк, ЭДО, СКД 2.0)"]
        ENT["configs/enterprise (Hub-and-Spoke + trade/payroll/holding/construction/marketplaces)"]
        HD["aifina-host-deployer (Cloud Docker + PG19 + Caddy + pgBackRest)"]
    end

    subgraph RUNTIMES["Среды работы клиентов AiFina"]
        CLOUD["Cloud SaaS (*.aifina.ru: PG19 + OIDC BFF + aifina-server)"]
        LAN["Office LAN Hub (Portable PG19 NT SERVICE + SPKI TLS + SeatLeasePort)"]
        SOLO["Solo Desktop (SQLite3MC 2.8.0 + aifina-launcher TUF Slot A/B)"]
        FL["apps/aifina-client (Flutter 3.50.3 WidgetsApp + naked_ui + aifina_ui + ffigen)"]
        WEB["apps/aifina-web (Vue 3.5 + Nuxt UI v4 + Vanilla TS deal-invoices)"]
        AI["Dual-MCP AI (aifina-app-mcp + aifina-cloud-mcp + isolated PII Vault)"]
    end

    PGK --> TRF & PK & BIL & ERP
    THM --> PK & FL & WEB
    TRF & CLLM & TEN --> PK
    PK -->|"Signed Wire / QuoteSnapshot"| BIL
    PK -->|"Catalog / Vendor SSO"| PUB
    PK -->|"HostDeployCommandV1"| HD --> CLOUD
    PK -->|"Signed .axlic (ten_)"| CLOUD & LAN & SOLO
    ERP --> AF --> ENT
    ENT --> CLOUD & LAN & SOLO
    PUB -->|"Signed .afpkg + grant"| CLOUD & LAN & SOLO
    FL -->|"FRB v2 / SPKI TLS / PKCE"| SOLO & LAN & CLOUD
    WEB -->|"HTTPS BFF / WS"| CLOUD
    AI --> FL & WEB
    AI -->|"RESERVE / SETTLE"| CLLM
```

### Диаграмма 2 — Глобальная прослойка `paritone` и Двуязычный `Tariffler` (PHP + Rust)
```mermaid
flowchart TB
    subgraph KIT["packages/paritone (Layer 0 — 0 Laravel, forbid unsafe)"]
        SCH["schemas/ (paritone.json, migrations.manifest.v1, behavior.schema.json)"]
        SPEC["spec/v1/ (identifier-registry.v1, WireMoney, JCS, Ed25519, ProblemDetails, GUC profiles)"]
        MIG["migrations runners: paritone-migrate-php (PG19) + axioma-paritone-migrate (PG19+SQLite3MC)"]
        CONF["paritone-conformance CLI (3-Way Gate: Wire + Schema + Behavior parity)"]
    end

    subgraph TRF["packages/tariffler (Универсальный PHP + Rust пакет)"]
        TSQL["migrations/pg19/*.sql (37 таблиц trf_*, 0 loadMigrationsFrom, ax_schema_fingerprint SQL)"]
        TBEH["spec/v1/behavior/*.json (резерв, реплей, истечение, смена тарифа)"]
        TPHP["php/ (W1 Write Owner: планы, ревизии, снимки .axlic -> Cloud Portal / FlexCRM)"]
        TRST["rust/ (W1 Read/Verify SDK + behavior parity -> W2 Full Rust Write SDK через ax_writer_epoch)"]
    end

    subgraph OTHERS["Прочие общие пакеты на том же стандарте"]
        OBIL["billium-rust (legacy_adopt 43 SQL -> W2 billium-client-php 0-Laravel)"]
        OTEN["tenant (GUC profiles: axioma.* & billium.*) + azguard (Split Planes PAP/PDP)"]
        OCLM["controllm (W1 Unified Budget Contract -> W2 controllm-proxy-rust SSE)"]
    end

    KIT --> TRF & OTHERS
    TPHP & TRST -->|"NDJSON stdio"| CONF
    TSQL -->|"PHP == Rust fingerprint"| MIG
```

### Диаграмма 3 — Облачный Provisioning, Dual Control Plane и OIDC SSO
```mermaid
sequenceDiagram
    participant U as Клиент (Vue 3.5)
    participant PK as portal-kit (core + oidc)
    participant BIL as billium-rust
    participant HD as Host Deployer + Caddy
    participant CP as aifina_cp (21 табл.)
    participant AF as aifina-server + PG19

    U->>PK: Выбор тарифа -> Draft Quote
    PK->>BIL: QuoteSnapshot (i128 HalfEven, tax_regime, revrec_policy)
    U->>PK: Оплата (PSP) -> PAYMENT_CONFIRMED
    PK->>PK: 1. INSTANCE_RESERVED (ten_, inst_, dom_)
    PK->>HD: 2. HostDeployCommandV1 (op_idempotent, Ed25519)
    HD->>AF: 3. DATABASE_READY (PG19) -> 4. PLACEMENT_COMMITTED
    PK->>CP: 5. ENTITLEMENT_APPLIED (26-param cp_apply_entitlement_envelope p_x =>)
    CP->>AF: 6. RUNTIME_ADMITTED (read/write check)
    HD->>AF: 7. ROUTE_READY (Caddy wildcard *.aifina.ru) -> 8. READY
    U->>AF: Кнопка Открыть -> OIDC Auth Code + PKCE -> __Host-af_sess BFF
    AF->>PK: JWKS Ed25519 + (gen, ctr) epoch + Direct LISTEN
```

### Диаграмма 4 — Office LAN Hub, Floating Seats и Анти-клонирование
```mermaid
flowchart LR
    PORTAL["portal.aifina.ru (ACT-* 1x + Nonce Ratchet)"]
    subgraph OFFICE["Офисная локальная сеть (100% автономна при падении портала)"]
        HUB["AiFina Office LAN Hub (LocalLanAuthorityAdapter + aifina-server TLS 1.3)"]
        PG["Managed Portable PG19 (NT SERVICE\\AiFinaHubPg via pg_ctl, FORCE RLS)"]
        C1["ПК 1 (Flutter Desktop: SPKI-pinned HubTlsBinding)"]
        C2["ПК 2 (Flutter Desktop: SPKI-pinned HubTlsBinding)"]
        C3["ПК 3 (3-й при лимите N=2 -> 429 SEAT_POOL_EXHAUSTED + Read-Only OK)"]
    end

    PORTAL -->|"1. ACT-* -> .axlic (ten_, 3/5 HW, hubIdentityPubKey)"| HUB
    PORTAL <-->|"2. Periodic Check-In (Idempotent Ratchet: REWIND vs FORK)"| HUB
    HUB <--> PG
    C1 & C2 -->|"3. QR/PAKE Pairing + acquire_seat (TTL 150s / hb 35+-5s)"| HUB
    C3 -.->|"Read-Only / Export / Autosave bypass (MatchedPath)"| HUB
```

### Диаграмма 5 — Встроенный ИИ-агент (Dual-MCP, Серверный `approval_token`, 152-ФЗ и `ControLLM`)
```mermaid
flowchart TB
    CHAT["Мульти-чат в Flutter / Vue (1366x768: Inspector XOR AI Chat)"]
    ORCH["Trusted Host Orchestrator (aifina-api / Local Rust)"]
    GATE["Zero-PII Outbound Gate (0 ИНН/ФИО/сумм в сеть)"]
    CMCP["aifina-cloud-mcp (knowledge.search, битемпоральность, Ed25519 pin)"]
    LMCP["aifina-app-mcp (схема 16 / W1 6-8 активных, Monotonic Taint, бан сч.70)"]
    VAL["ZeroRawNumberValidator (NFKC + strip Cf + WireMoney MetricLedger)"]
    PV["Изолированный PII Vault (Приказ РКН №140: conversation_id + [[PERSON_01]])"]
    CLLM["Единый бюджет ИИ / ControLLM (HELD -> DISPATCHING -> SETTLED/PENDING_RECONCILIATION)"]
    HITL["Физический клик в UI + HumanActorProof -> одноразовый approval_token"]
    COMMIT["app.commit_approved (403 без approval_token! 0 авто-платежей)"]

    CHAT --> ORCH
    ORCH --> GATE --> CMCP
    ORCH --> LMCP --> VAL --> CHAT
    ORCH <--> PV
    ORCH <--> CLLM
    CHAT --> HITL --> COMMIT
```

---

## 3. Полный реестр всех пакетов и репозиториев (что уже есть vs что создаётся новое)

### 3.1. НОВЫЕ пакеты и крейты, которые появляются по итогам плана

| Новый пакет / крейт | Расположение | Язык / Стек | Точная цель и зона ответственности | Префиксы БД / ULID | Волна 1 vs Волна 2 |
|---|---|---|---|---|---|
| **`axiomasoft/paritone`** *(мета-пакет)* | `~/projects/packages/paritone` | Spec + PHP `8.4–8.6` (0 Laravel) + Rust `2024` | Глобальная кросс-языковая прослойка для PHP+Rust: `paritone.json`, `identifier-registry.v1`, 6 базовых примитивов, `paritone-migrations.v1`, `ax_schema_fingerprint()`, `paritone-conformance` (Wire+Schema+Behavior) | `ax_schema_migrations` | **W1-M1** (ядро + PG19 + ~120 векторов + `Tariffler`/`Billium`) → **W2-03** (665+ векторов, SQLite 12-step, `axioma-paritone` extract) |
| **`axiomasoft/portal-kit`** *(4 пакета: `core`, `oidc`, `laravel`, `ui`)* | `~/projects/packages/portal-kit` | PHP `8.4–8.6` (`core`+`oidc` 0 Laravel!) + Laravel 13 + Vue 3.5 + Nuxt UI v4 + `Themeply` | Единый переиспользуемый конвейер порталов для **AiFina**, **FlexCRM** (`flex1.ru`) и **AiResto**: профиль (Покупатель+Разработчик), OIDC EdDSA IdP, корзина/заказы, чекаут `Billium`, тарифы `Tariffler`, Provisioning Saga, `prt_domains`, лицензии, 152-ФЗ JIT Consent | `prt_*` / `pac_`, `usr_`, `inst_`, `ord_`, `dom_` | **W1-M2** (`core`+`oidc`+`laravel`+Vue ЛК для AiFina) → **W2-08** (Filament 5, WebAuthn, FlexCRM, AiResto, White-Label) |
| **`axiomasoft/pubhub`** | `~/projects/packages/pubhub` | По плану `pubhub/plan/` (Rust/PHP + PG19) | Единый кросс-продуктовый магазин решений и кабинет разработчика (загрузка `.afpkg`, автопроверки, модерация SoD, TUF/Ed25519 выдача, квитанции, отзывы; в W2 платный MoR) | `ph_*` / `vnd_`, `lst_`, `rel_`, `dlv_` | **W1-M8** (бесплатный MVP + «Туризм») → **W2-07** (платный MoR `0%/15%`, Smart Dual-Track, НПД, партнёрка) |
| **`configs/enterprise`** | `~/projects/aifina/configs/enterprise` | Rust + `AxiomaIrBundle` YAML + CEL + WASM + Typst | Продуктовая надстройка **«AiFina Предприятие»** (слот `conf:enterprise`): Hub-and-Spoke корпоративный слой (проекты, договоры, заказы, резервы) + `optional_capabilities` к `configs/*` | `ent_*` / `prj_`, `ctr_`, `csg_`, `ord_`, `arm_` | **W1-M6** (1 сквозная вертикаль + `trade`/`payroll`) → **W2-02** (прайсы, бюджеты/БДДС, BPM, `holding`/`construction`/`marketplaces`) |
| **`crates/aifina-app-mcp`** | `~/projects/aifina/crates/aifina-app-mcp` | Rust `2024` (`rmcp =3.12.1`) | Единое ядро Local In-App MCP (Cloud + Desktop FRB): схема 16 мета-тулов, `UiManifestIndex`, `UiDirectiveV1`, серверный `approval_token`, `ZeroRawNumberValidator`, Dual-DB `ai_chat_*` | `ai_chat_*` / `thr_`, `msg_`, `tcl_`, `uid_` | **W1-M7** (6–8 хендлеров под `J4`, non-stream unscrub) → **W2-06** (все 16 + `LegacyToolBridge` + 5 автономных агентов) |
| **`crates/aifina-cloud-mcp`** | `~/projects/aifina/crates/aifina-cloud-mcp` | Rust `2024` (Axum, stateless RO) | Облачный справочник методик, НК РФ и инструкций (0 данных клиента!), битемпоральность 2025 vs 2026, Ed25519-пиннинг | read-only индекс | **W1-M7** (`knowledge.search`) → **W2-06** (3 тула + Tantivy/Qdrant RRF + локальный `KnowKit .atcp`) |
| **`crates/aifina-host-deployer`** | `~/projects/aifina/crates/aifina-host-deployer` | Rust `2024` | Подписанный агент на облачном хосте (`axioma.*` лейблы): 6 команд управления PG19 + Docker + Caddy Unix Admin API + `cgroups v2` + SQLite WAL идемпотентность | локальный WAL / `op_` | **W1-M2** (Dedicated Stack + wildcard Caddy) → **W2-09** (2-ярусный гибрид, Multi-Node WireGuard, `tls-ask`) |
| **`crates/axioma-hw-probe`** *(W2)* | `~/projects/packages/erp-sdk/crates/axioma-hw-probe` | Rust (`<=250 LOC` изолированный FFI) | Аппаратная телеметрия анти-клонирования ВМ и RDSH (`VMGENID`, `/dev/vmclock0`, Non-Orderly TPM 2.0 NV, Win32 `ProcessIdToSessionId`) | — | **W1** (шов `HwProbePort`) → **W2-01** (полная реализация) |
| **`@themeply/flutter`** *(закрыто `DR-07`)* | `~/projects/packages/themeon/packages/flutter` | TypeScript → generated Dart | Компилятор DTCG 2025.10 OKLCH-токенов в типизированный Dart `AfThemeData` (`0%` Material, `AfGamutColor` Display P3/sRGB, `InheritedModel<AfThemeAspect>`, 6 защищённых инвариантов `red_storno`/`red_storno.fg`/`status.danger`/`debit`/`credit`/`tax.urgent`) | — | **W1-M4a** (полная интеграция в `Design Lock`) |
| **`axioma-mor-core`** *(W2)* | `~/projects/packages/billium-rust` / `erp-sdk` | Rust `2024` (0 I/O, `i64`) | Чистая математика MoR-маркетплейса: `0%/15%` тиры, LIFO-возвраты, Smart Dual-Track НДС, holdback | `bil_*` | **W2-07** |

### 3.2. СУЩЕСТВУЮЩИЕ репозитории и их точная роль

| Существующий пакет / репо | Текущий стек | Что делаем в Слое 1 (Волна 1) | Что делаем в Слое 2 (Волна 2) |
|---|---|---|---|
| **`aifina`** | Rust (56 крейтов) + Flutter + React→Vue | Wave-0 Hygiene, фикс `F1..F7`, LAN Hub + `SeatLeasePort`, Flutter Desktop 12/12 + онбординг, перевод `aifina-web` на Vue 3.5, `configs/enterprise`, Dual-MCP ИИ, установка из `PubHub` | Полное «Предприятие», Mobile iOS/Android, Web УКЭП MV3/LNA, SEP-1865 L3, Hybrid Sync 353 табл., Air-Gap AI, Shared Pod 600 SMB |
| **`packages/erp-sdk`** | Rust v2 (`axioma-*`) | Pull v2 + `sqlite3mc 2.8.0`, синхронизация `axioma-licensing`, `axioma-studio`, `axioma-schema-gen` | Вынос `axioma-paritone`, `axioma-hw-probe`, OEM `UniFFI`/`Kiota` |
| **`packages/tariffler`** | PHP 8.4–8.6 → **Двуязычный PHP + Rust** | Перевод 37 таблиц `trf_*` на `paritone-migrations.v1` (0 `loadMigrationsFrom()`), тарифы 1С, `spec/v1/behavior/` PHP+Rust parity | Полноценный **Rust Write SDK / Quota Lease Engine** + `ax_writer_epoch` |
| **`packages/billium-rust`** | Rust + `bridges/billium-laravel` | Режим `legacy_adopt` (43 SQL не ломаются!), контракт `Draft→Accepted→Booked` `QuoteSnapshot`, чекаут `portal-kit` | `billium-client-php` (0 Laravel для FlexCRM), UDS, боевые PSP РФ + 54-ФЗ + MoR выплаты `PubHub` |
| **`packages/packman`, `tenant`, `azguard`, `controllm`** | PHP 8.4–8.6 / Laravel 13 | Подключение в `portal-kit`, `ParitoneSqlMigrationSource` в `packman-schema`, единый бюджет ИИ и `TIER_B` в `controllm` | `controllm-proxy-rust` SSE (>20 стримов), миграции `paritone-migrations.v1`, `axioma-authz` UDS PDP |
| **`packages/themeon` (`Themeply`)** | TypeScript (9 → 10 пакетов) | Единые OKLCH-токены `AiFina Atelier` + новый **`@themeply/flutter`** + `@themeply/vue` + `portal-kit-ui` | Ось `contrast: high` (WCAG AAA) + White-Label редактор тем + CI-дифф Dart vs Vue CSS |
| **`packages/agenthub`** | Rust (Axum + `bwrap` + Docling) | Зафиксирован порт `IngestPort` | Подключение OCR вложений ИИ-чата (Cloud Landlock+seccomp / Linux bwrap) |
| **`flexcrm`** | PHP 8.6 (0 Laravel) | **СТРОГО READ-ONLY (0 коммитов!)** + ведение `02-FLEXCRM-ADOPTION-SUMMARY.md` | Подключение `portal-kit-core`+`oidc`, `PubHub`, `billium-client-php`, `<aifina-deal-invoices>` |
| **`airesto`** | Документация + Flutter POS | Учёт `DeliveryMode::VenueFleet` и `KioskPos` в SPI | Сборка портала `AiResto` на `portal-kit` и кросс-бандл с AiFina |

---

## 4. Единый реестр идентификаторов (`identifier-registry.v1`) и Матрица 11 ревизий полномочий

### 4.1. Канонический `identifier-registry.v1` (закрывает `P0-01` от Astra xH!)
| Сущность | Канонический префикс ULID | Владелец генерации | Комментарий |
|---|---|---|---|
| **Tenant / `.axlic.accountId`** | **`ten_`** | `portal-kit` / `aifina_cp` | Совпадает с живым `state_cp.rs:339`, `authority.rs:288`, `signatures.rs:428`! |
| **Бухгалтерский счёт ГК** | **`acc_`** | `aifina-ledger` | **ЗАПРЕЩЕНО** использовать `acc_` для портального аккаунта (`ulid.rs:15`)! |
| **Коммерческий аккаунт портала** | **`pac_`** | `portal-kit` | Выделенный непересекающийся префикс |
| **Инстанс (Cloud / LAN / Solo)** | **`inst_`** | `portal-kit` / LAN Hub | Immutable даже при смене поддомена (`FlexCrmProfile`: `acc_<16hex>` строго внутри профиля) |
| **Организация (юрлицо/ИП)** | **`org_`** | `aifina-org` | Основной учётный контур |
| **Пользователь / Актор** | **`usr_`** / **`act_`** | `portal-kit-oidc` / `aifina-authz` | Единый `principal_id` |
| **Плательщик Billium** | **`pyr_`** / **`bil_`** | `billium-rust` | Типизированная внешняя ссылка |
| **Аренда места / Узел / Аудит (`SeatLease`)** | **`lse_`**, **`nod_`**, **`sau_`** | `SeatLeasePort` | 0 `UUID` и 0 `IDENTITY`; для AI-резервов отдельный префикс **`ail_`**! |
| **Домен / Операция деплоя / Портальный заказ / Согласие 152-ФЗ** | **`dom_`**, **`op_`**, **`pord_`**, **`cns_`** | `portal-kit` / `Host Deployer` | **`pord_`** для портального заказа (убрана коллизия с `ord_` в Enterprise!) |
| **Enterprise: Проект / Договор / Этап / Заказ клиента / Резерв** | **`prj_`**, **`ctr_`**, **`csg_`**, **`ord_`**, **`arm_`** | `configs/enterprise` | **`csg_`** для `ent_contract_stage` (не `cst_`!), **`ord_`** строго для `ent_sales_order` |
| **ИИ-чат / Сообщение / Тул / Директива / AI-резерв** | **`thr_`**, **`msg_`**, **`tcl_`**, **`uid_`**, **`ail_`** | `aifina-app-mcp` / `ControLLM` | Plus `mref_` (`MetricLedger`) и `fms_` (`FormSession`) |
| **Онбординг / Расширение / PubHub** | **`onb_`**, **`ext_`**, **`vnd_`**, **`lst_`**, **`rel_`**, **`dlv_`** | `aifina-studio` / `PubHub` | Разводим `extension_ulid (ext_)` и `extension_slug` |

### 4.2. Матрица 11 независимых ревизий полномочий (Рекомендация №1 от Astra xH)
| Эпоха / Счётчик | Что защищает | Кто инкрементирует | Где и как проверяется |
|---|---|---|---|
| `policy_epoch` `(gen, ctr)` | Глобальные роли и права доступа | `portal-kit` / restore БД (`gen++`) | `Ed25519JwksVerifier` + распределённый кэш + direct `LISTEN` |
| `staff_epoch` `(gen, ctr)` | Членство/увольнение сотрудника или партнёра | `portal-kit` / `aifina_cp` | `PartnerStaffEpochCache` (fail-closed `503`, WS kick `<1с`) |
| `tariffler_policy_epoch` | Коммерческий снимок тарифа/слотов | `Tariffler` | `cp_apply_entitlement_envelope` (`409 STALE`) |
| `envelope_seq` (`instance_envelope_seq`) | Порядок доставки `.axlic` конкретного инстанса | `portal-kit` / Licensing Issuer | Атомарно `(seq, sha256, payload)` на инстанс (0 `GREATEST`!) |
| `revocation_epoch` | Отзыв ключей (CRL / чарджбэк / rebind) | `portal-kit` | Локальный CRL в `axioma-licensing` |
| `placement_epoch` | Размещение организации на конкретном Pod/БД | `aifina_cp` / `OnlineOrgMover` | В `CommandBus` на каждой записи (`409 retry` на старом узле) |
| `expected_writer_epoch` | Защита от дублей после PITR restore | `RuntimeAuthority` (`cp_bump_writer_epoch_for_pitr`) | Egress fence перед банком / ЭДО / ТКС |
| `ax_writer_epoch` | Передача права записи таблицы PHP ↔ Rust | `paritone` (W2) | `SELECT ... FOR UPDATE` + триггер `axioma.writer_epoch` |
| `pool_epoch` & `fencing_seq` | Актуальность пула и конкретной аренды места | `SeatLeasePort` | Транзакционный допуск `CommandBus` (`verify_write_admission`) |
| `module_epochs` (`plg_module_epoch`) | 4-барьерный Kill-Switch сторонних плагинов | `PubHub` / `aifina-reghub` | WASM-хост, `ContributionRegistry`, `UiManifestIndex`, UI (`<50ms`) |
| `row_version` | Оптимистичная блокировка и Offline Sync | Любая мутация сущности | `FormSession`, `promote/*` backfill, `W2-05` sync |

---

## 5. Полная выжимка Консилиума 3 моделей (чтобы не потерялась НИ ОДНА мысль!)

### Вклад 1 — Gemini 4 Neon (XHigh) (Ведущий синтез всех 17 DR-отчётов + Ревизия Flutter 3.50 + Live-Code кросс-аудит)
- Выявил систематический сдвиг в 6+ отчётах: чужие GUC (`app.tenant_id::uuid` вместо живых `axioma.*` `TEXT`), `UUID`/`IDENTITY` вместо `PrefixedUlid`, `amountStr`/`price_str`/`serde_jcs` вместо `WireMoney` и `serde_json_canonicalizer =0.4.1`, РФ-хардкод в core-слоях и упоминания `airesto`/`WebVue` в core-крейтах.
- Обнаружил 21 живую таблицу `aifina_cp` (вместо 17 в DR-14) и живую 26-параметровую `cp_apply_entitlement_envelope`, 10 живых `PersonaId` (вместо выдуманных в DR-10/11), коллизию префикса `cst_` в `ent_contract_stage` → `csg_`, коллизию `nav.sidebar.after` (DR-09 vs DR-10), нарушение L0 #6 (mutation testing в DR-04), потерю hardening (`rust:1.99.1`, `cargo auditable`, `distroless:nonroot`) в DR-17, живой формат `[[PERSON_01]]` + Приказ РКН № 140, и все 3 тайм-бомбы (`Apple Sub-CA 2027-02-01`, `Wasmtime 51.0.1 EOL 2027-01-20`, `sqlite3mc 2.7.1 GHSA-r3rv-3mw2-rv5c`).
- Интегрировал `DR-07` (`WidgetsApp.router` + инкапсулированный `naked_ui: ^1.5.0` + `@themeply/flutter` + 6 защищённых инвариантов + Windows C++ Impeller→Skia Gate) и закрыл упущения `DR-07` по трём релизам Flutter 3.50: (a) **Stable Native Interop (`ffigen` ObjC/`jnigen`)** вместо хрупкого `macos_window_utils` на macOS и MethodChannel-зоопарка в W2; (b) **A2UI 1.0** (`allowedParents`/`allowedChildren` + `callAgentFunction`) как контрактный ориентир для inline-виджетов ИИ-чата без втягивания Material-каталога; (c) осознанный отказ от **`Genkit Dart 1.0`** по L0 Law #3 (0% AI/бизнес-логики в Dart, единый Rust-движок для Flutter и Vue 3.5).
- Спроектировал боевой анти-пинг-понг конвейер Слоя 1 (`WAVE1-ORCHESTRATOR-AND-ROSTER.md`, 24 атомарных слайса с `Shared §6` + мультирепо `plan/supervisor-kit/`) на основе всех 5 ретроспектив PASS-2.

### Вклад 2 — GPT-6.3 Astra (xHigh) (Живой аудит 4 репозиториев, 155k токенов)
- **Спас активацию лицензий (`P0-01`):** доказал по живому `ulid.rs:15` + `state_cp.rs:339`, что `acc_` уже занят ГК-счётом, а `.axlic.accountId` обязан быть `ten_` → введён `identifier-registry.v1`.
- **Спас миграции `billium-rust` (главная поправка!):** программно сопоставил все 43 SQL-файла с `migration.rs:23-246` и доказал, что реальных коллизий версий **0** (43 файла = версии `1..43`), а `__SCHEMA__` используется в `GRANT`/`SET search_path` → отменил опасное дробление на 9 пакетов, утвердил `legacy_adopt`.
- **Вскрыл 6 критичных багов живого кода:** (1) гонка первой записи и `GREATEST` в `0004_cp_licensing.sql:203-299` (`P0-02`); (2) миф о «5 RO-таблицах» `aifina_cp` (`P0-03`); (3) два кошелька ИИ + `addon:ai_autopilot` + баг 31 дек→1 янв в `credits.rs:76,303` (`P0-04`); (4) отсутствие `preview_proration()` в `billium-rust` (`occurrence.rs:289` → контракт `Draft→Accepted→Booked Quote`); (5) потерю outbox при применении `.axlic` до `cp_tenant_placement` (`P0-07`); (6) зависимость `aifina-server/main.rs:88` от внешнего `authority_anchor` (`P0-08` → `LocalLanAuthorityAdapter`), а также дрейф WIT `aifina:docs` vs `axioma:docs` в тестах, ошибку формулы `3*50+15=165 > 150s TTL`, пустой `prosrc` у `Tariffler` (`prosqlbody` → `pg_get_functiondef()`), и локальные `policy_epoch` в `sessions.rs:217`.
- **Внёс 5 фундаментальных паттернов:** (1) Матрица 11 ревизий полномочий; (2) PITR Recovery E2E тест; (3) 3-уровневый паритет PHP↔Rust (`Wire + Schema + Behavior`); (4) `release-compatibility.json`; (5) Тесты **потери ответа после успешной фиксации** на всех 5 маршрутах `J1..J5` + оптимальный 3-трековый параллельный граф `W1-M1..W1-M8`.

### Вклад 3 — Claude Opus 5.5 (High) (Хирургический аудит 6 узлов за 1 ход, 0 лишних токенов)
- **Спас компиляцию Rust и владение БД:** поймал **Rust orphan rule** при выносе `axioma-paritone` без фич `sqlx`/`rusqlite`; заменил невозможный «Single Active Writer на деплой» на **табличный `owner_runtime` + `GRANT` + `ax_writer_epoch`**; предложил **единую SQL-функцию `ax_schema_fingerprint()`**; исключил `PDO_SQLITE` из PHP-раннера.
- **Спас Windows Office LAN Hub и LAN TLS:** поймал, что **`postgres.exe` отказывается работать под `LocalSystem`** (нужен `NT SERVICE\AiFinaHubPg` через `pg_ctl`!); заменил UX-кошмар установки `HubLanRootCA` на **SPKI-пиннинг `HubTlsBinding`** в W1 (и `*.plex.direct` для Web-в-LAN в W2); разделил **идемпотентный `Ratchet` → `RATCHET_REWIND` (3/30д)** от истинного `FORK_CLONE_DETECTED` (обе ветки живы); перевёл `INV-BILL-2` bypass на `MatchedPath`/enum.
- **Спас безопасность ИИ и WASM-контура:** доказал, что **`_meta.ui.visibility: ["app"]` — НЕ безопасность** (введён серверный одноразовый **`approval_token`** с `403` без него!); доказал, что **Javy не производит WIT-компоненты** (в W1 — чистый единый WIT ABI на Rust `wasm32-wasip2`, JS/TS тир в W2); поймал срабатывание **`sqlite3_set_authorizer()` на `prepare`**, а не на `step` (только `SQLITE_DENY` + non-`DETERMINISTIC` UDF); поймал обходы `ZeroRawNumberValidator` (`NFKC + strip Cf`), утечку `[[PERSON_07]]` без `(conversation_id, placeholder)`, слабость `k>=3` против разностных запросов (ролевой бан счёта 70 в W1), `(generation, counter)` от воскрешения уволенных после restore, `Sec-Fetch-Site: same-origin` + `400` на 2 куки, и **абстрактную роль `MigrationSuspense`** вместо `76.*` в core!
- **Спас Слой 1 от замаскированного водопада:** вместе с Astra xH хирургически вырезал из `W1-M1..W1-M8` все тяжёлые W2-проекты (Shared Pod 6 реплик, Javy/SEP-1865 L3, TPM/VMClock, WebAuthn/Filament, OCR/streaming-unscrub), сохранив все 12 несущих швов и сделав Слой 1 по-настоящему лёгким и быстрым!

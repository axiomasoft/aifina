# 01. Системная архитектура, три контура развёртывания и стек AiFina 2.0

> **Статус:** `Finalized Architecture (AiFina 2.0 Synchronized)` — нормативная архитектура платформы, согласованная с [`00-ARCHITECTURE-OVERRIDE.md`](00-ARCHITECTURE-OVERRIDE.md), [`MODULE-NAMING-AND-BOUNDARIES.md`](MODULE-NAMING-AND-BOUNDARIES.md) и [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
> **Связанные документы:** мастер-реестр [`DECISIONS.md`](DECISIONS.md), кластеры [`decisions/01-platform-stack-rust-and-3-contours.md`](decisions/01-platform-stack-rust-and-3-contours.md) и [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](decisions/02-tenancy-access-licensing-and-whitelabel.md), спецификации [`specs/v2/01..04`](specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) и [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md) .. [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Макро-формула платформы AiFina 2.0 («1С:Предприятие нового поколения»)

AiFina 2.0 проектируется как полноценная AI-native учётная и налоговая платформа по формуле **«Толстый `Unified Rust Core` (100% логики + Управляемые формы 2.0) + два ультра-тонких UI-рендерера (`Flutter Native` + `React 19 Web`) + `Reuse First`»**:

$$\text{AiFina 2.0} = \underbrace{\text{Unified Rust Core (9 Core + 5 Platform Crates + Studio 2.0)}}_{\text{crates/aifina-rs (Edition 2024, rustc >= 1.99.1, 0\% Dart Server)}} + \underbrace{\text{Two Thin UI Renderers}}_{\text{Flutter Native + React 19 Web}} + \underbrace{\text{Country Packs (.atcp v2 + .wasm)}}_{\text{packs/ru · packs/ae}} + \underbrace{\text{Configs \& Cloud Bridges}}_{\text{configs/* · FlexCRM · Billium · Vaulter}}$$

```mermaid
flowchart TB
    subgraph UI["Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямых SQLite/PG)"]
        FL["apps/aifina-client: Thin Flutter Native Desktop (Win/Mac/Linux) & Mobile (iOS/Android) ONLY — AxDataGrid, Managed Forms 2.0, WebView SEP-1865"]
        WEB["apps/aifina-web: Thin React 19 / TS SPA (Cloud & On-Prem Browser) — TanStack/AG Grid, Managed Forms 2.0, iframe SEP-1865, FlexCRM Web Component"]
    end

    subgraph EXT["Внешние интеграции, OEM и ИИ"]
        APPS["L2B Out-of-Process Apps (OpenAPI 3.1 + Standard Webhooks + Outbox + Circuit Breaker)"]
        OEM["L3 Headless OEM (Direct Rust Crates / UniFFI / Kiota SDK)"]
        AI["AI IDE & Агенты: Stateless MCP 2026-07-28 + aifina-dev-mcp (12 тулов) + aifina CLI"]
    end

    subgraph CORE["Толстый Unified Rust Core (crates/aifina-rs, Edition 2024, #![forbid(unsafe_code)] в домене)"]
        API["aifina-api & aifina-server: Axum 0.8 + 9-барьерный Tower + utoipa 6 + rmcp >= 3.12.1 + WS"]
        BR["aifina-client-bridge: flutter_rust_bridge >= 2.13.0 (Native C-ABI ONLY)"]
        L0["Слой 0: aifina-core (PrefixedUlid, Money i64, RationalRate, JCS 440) · aifina-ports (10 портов) · aifina-authz"]
        DAG["9 Core SDK (org, parties, ledger, tax, stock, assets, treasury, docs, analytics) + 5 Platform (studio, licensing, partners, bridges, migration)"]
        WASM["aifina-wasm-host: Wasmtime >= 49.0.3 / 51.x (WASI 0.2 sync, AOT, Fuel+Mem+Epoch)"]
        SANDBOX["aifina-parser-sandbox (bwrap / sandbox-exec / Win JobObject) + Reuse-First адаптеры <= 250 LOC: Typst 0.15.1, rust_xlsxwriter >= 0.105, calamine >= 0.39, libxml2, CryptoProvider"]
    end

    subgraph PACKS["Изолированные страновые пакеты и конфигурации"]
        RU["packs/ru: ru.atcp v2 + packs/ru.wasm (batch prefetch) + Outbox Connector (КриптоПро, МЧД 003, ТКС, ЭДО)"]
        AE["packs/ae (эталонный второй пакет для Golden Parity Gate чистоты aifina-tax)"]
        CFG["configs/{trade, marketplaces, payroll, construction, holding}"]
    end

    subgraph STORAGE["Хранилища и инфраструктура Axioma (Dual-DB Parity T01..T14 + fin_entry_seal)"]
        SQ["aifina-store-sqlite: rusqlite + sqlite3mc 2.7.1 (SQLite >= 3.54, STRICT, WAL) + StorageSafetyGate"]
        PG["aifina-store-pg: sqlx 0.9 TenantTx (1-RTT 8-GUC) + Yandex Odyssey 1.3+ + Tiered PG 19 FORCE RLS"]
        ECO["Axioma Cloud: Control Plane (aifina_cp) · Tariffler · Billium · ControLLM · Vaulter · KnowKit · Proxyma"]
    end

    FL <== "Native FRB v2 (Offline) / HTTPS+WS (Cloud)" ==> BR
    FL & WEB & APPS & AI <== "HTTPS / WS / MCP (OpenAPI 3.1)" ==> API
    OEM <== "Direct Crates / UniFFI" ==> DAG
    BR & API --> L0 --> DAG
    DAG <--> WASM --> RU & AE & CFG
    DAG --> SANDBOX & SQ & PG
    API --> ECO
```

---

## 2. Утверждённый технологический стек и конвергенция (`00-ARCHITECTURE-OVERRIDE.md`, `specs/v2/01`)

1. **100% ядра, сервера, БД-адаптеров, налогов, WASM и схем UI — на `Rust` (`crates/aifina-rs`, Edition 2024, `rustc >= 1.99.1`):**
   - **Слой 0 (`#![forbid(unsafe_code)]`, `unwrap_used = "deny"`, `expect_used = "deny"`, 0 I/O):**
     - `aifina-core`: `PrefixedUlid`, `Money` (`i64` minor units, wire `{"currency":"RUB","minor":"1250050"}`), `RationalRate (rate_num, rate_den)`, явный `RoundingMode` (без `Default`), `QtyScaled11` (`i128`), `QtyMicro` (`i64`), `BusinessDate`, `MoneyAllocation`, `CumulativeTargetPoster`, проверенный на 440 векторах RFC 8785 JCS (`serde_jcs 0.1` запрещён), `Failure -> RFC 9457 (+ hint)`, `TenantCtx`, `UnitOfWork`.
     - `aifina-ports`: 10 чистых портов (`GostSignerPort`, `TaxSubmissionPort`, `EdoProviderPort`, `BankConnectorPort`, `FileCustodyPort`, `DocumentRenderPort`, `TabularParserPort`, `OcrPort`, `EntitlementPort`, `EgressPort`), `CommandBus`, `SemanticQuery`, `HumanActorProof` (`0` методов авто-списания), `CryptoProvider`, `XsdValidator`, `UiSchemaProvider`, `OutboxPort`. **Строго `0` `axum`/`sqlx`/`rusqlite`/`tokio`.**
     - `aifina-authz`: 8 ролей, `ActivePersona`, PDP, Adaptive SoD, Sensitive FLS, `Boundary-Free Payload Law`, `ai_forbidden`, `SpotlightingEncoder`, `FrozenPlanBounds`.
   - **Слой 1 (Инфраструктурный рантайм и Reuse First адаптеры `<= 250 LOC`; порог `> 250 LOC` требует ADR):**
     - `aifina-api` + `aifina-server`: `Axum 0.8` + 9-барьерный Tower-конвейер + `utoipa 6` (автогенерация OpenAPI 3.1) + **`rmcp >= 3.12.1`** (`default-features = false`, без `chrono` — обход RUSTSEC-2026-0543; Stateless `POST /mcp/v1`) + тикетный WebSocket `/ws/v1/intents` + GracefulShutdown (POSIX / Windows SCM).
     - `aifina-store-pg`: **`sqlx >= 0.9.1`** (`tls-rustls`, `#![forbid(unsafe_code)]`) + `TenantTx` (1-RTT 8-GUC пролог + shared `org:` lock) + PG 19 Paired `FORCE RLS` (`axioma_app` + `axioma_ledger_guard`) + `cmd_receipt` + Transactional Outbox.
     - `aifina-store-sqlite`: **`rusqlite` + сборка upstream амальгамации `sqlite3mc 2.7.1` поверх SQLite `>= 3.54`** через `cc` (обход RUSTSEC-2026-0459; документированный резерв: `sqlcipher-src v421`) + `StorageSafetyGate` + 3-слотовый keystore + `LocalAuthorityAnchor` (`seal.jcs`) + `LocalVaultCasAdapter` + `.aifina-backup`.
     - `aifina-launcher`: единый нативный Rust-бинарник автообновлений TUF `.aup` (4 роли Ed25519) + `Slot A / Slot B`.
     - `aifina-client-bridge`: **`flutter_rust_bridge >= 2.13.0`** (**Native Desktop & Mobile ONLY**, `RustOpaque<GridSession>`, `ZeroCopyBuffer<Vec<u8>>`; `0` FRB-WASM в браузере).
     - `aifina-wasm-host`: **`Wasmtime >= 49.0.3 / 51.x`** (`WASI 0.2` sync, AOT `.cwasm`, `PoolingAllocationConfig`, `Fuel <= 10M + Mem <= 16 MiB + Epoch <= 15 ms`, `cranelift_nan_canonicalization`, 0 WASI Preview 0/1, 0 `relaxed_simd`).
     - `aifina-parser-sandbox`: изоляция процессов (`bwrap` на Linux / `sandbox-exec` на macOS / Win32 `JobObject` на Windows) для всех недоверенных парсеров (`libxml2`, `calamine`, `.afmig`).
     - `aifina-render`: `Typst 0.15.1` (`PDF/A-2u/3u` + `~100 LOC` XMP-патчер через `lopdf` + гейт `veraPDF`) + **`rust_xlsxwriter >= 0.105`** (`~100 LOC`, барьер `10^15 - 1`, защита от формульных инъекций `=+-@`) + ГОСТ QR / PDF417.
     - `aifina-xml-xsd`: обёртка `<= 200 LOC` над `libxml2` (`XML_PARSE_NONET`, запрет `NOENT`/`DTDLOAD`/`<!DOCTYPE>`, `encoding_rs`) внутри `aifina-parser-sandbox` + shadow CI `uppsala >= 0.12.1` + `calamine >= 0.39.0` (обход RUSTSEC-2026-0628) + `quick-xml >= 0.41.0` (обход RUSTSEC-2026-0194).
     - `aifina-crypto-gost`: **`CryptoProvider`** поверх сертифицированных СКЗИ (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` — обход RUSTSEC-2026-0286), RustCrypto (`cms`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`) для парсинга метаданных и OpenSSL 3.5 LTS + `gost-provider` в CI. **0 самописных `gost_verify.rs`, `cades_enhancer.rs`, `gost3410`.**
     - `aifina-ci`, `aifina-ctx` (`syn` Rust AST-слайсер), `aifina-cli` (`aifina init/dev/check/test/replay/pack/publish/mcp dev`).
   - **Жёсткий 8-уровневый ацикличный DAG крейтов (проверяется алгоритмом Кана в `aifina-ci`):**
     - Уровень 0: `aifina-core`
     - Уровень 1: `aifina-ports`, `aifina-authz`
     - Уровень 2: `aifina-org`, **`aifina-parties`** *(выделен из `org` для исключения цикла `ledger ↔ docs`)*
     - Уровень 3: `aifina-ledger`, **`aifina-tax`** *(0% страновых токенов)*, **`aifina-stock`** *(выделен из `trade` для исключения цикла `construction → trade`)*
     - Уровень 4: `aifina-assets`, `aifina-treasury`
     - Уровень 5: `aifina-docs`
     - Уровень 6: `aifina-analytics` *(PG 19 `ROLLUP/CUBE` + `FORCE RLS`, 0 `DuckDB` на M1)*
     - Уровень 7 (5 Platform): `aifina-studio`, `aifina-licensing`, `aifina-partners`, `aifina-bridges`, `aifina-migration`
     - Уровень 8: `packs/*`, `configs/*`, `aifina-api`, `aifina-server`, `aifina-client-bridge`, `aifina-launcher`
   - **Жёсткий бан в `deny.toml` и CI:** 0 серверного Dart (`Relic`, `Shelf`, `Serverpod`, `Drift`, `drift_postgres`, `build_runner`, `packages/aifina_ports`, `packages/aifina_rust_bridge`, runtime-зависимости от `../packages/erp-sdk`), 0 `serde_jcs 0.1`, 0 `duckdb` на M1, 0 `gost3410`, 0 самописных колёс (`gost_verify.rs`, `cades_enhancer.rs`, `xsd_offline_validator.rs`, `xlsx_zip64_stream.rs`, ручного `aifina-ffi/src/lib.rs`, HTTP бизнес-маршрутов в `aifina-sidecar`).

2. **Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямого доступа к SQLite/PG):**
   - **`apps/aifina-client` (Thin Flutter Native Desktop & Mobile ONLY):** Flutter 3.47+ / Dart 3.11+, Impeller/Skia, локальный UI-state, `AxDataGrid` поверх `RustOpaque<GridSession>`, рендерер **Управляемых форм 2.0**, визуальный редактор `Studio`, разделяемый изолированный WebView-слот (`CoreWebView2` / `WKWebView` / WPE Texture, MCP Apps SEP-1865) для 5% сторонних виджетов. **Запрещено:** Flutter Web (`main_web.dart`, `flutter_bootstrap.js`, `skwasm`, `dart2wasm`, `dart2js`), прямой `sqlite3`/`drift`/`postgres`.
   - **`apps/aifina-web` (Thin React 19 / TypeScript SPA для Cloud & On-Prem Browser):** `tsc --strict`, `noUncheckedIndexedAccess: true`, `0 any`, `0 number` для денег (строго `MoneyDto { minor: string; currency: string }`), Vite, TanStack Table v9 / AG Grid, автогенерированный клиент из `contracts/openapi/aifina-v1.openapi.json`, рендерер тех же самых JSON-схем **Управляемых форм 2.0**, КриптоПро Browser Plug-in, `<iframe sandbox>` (SEP-1865) для 3rd-party плагинов, `Module Federation 2.0` **только** для 1st-party `configs/*` и Web Component `<aifina-deal-invoices>` для встраивания в `FlexCRM`.

3. **Протокольное выравнивание швов экосистемы (`ADR-003`, `ADR-004`, `specs/v2/01`):**
   - **Идентификаторы:** **Префиксные ULID** (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_`, `pay_`, `cmd_`, `cst_`, `ext_`; `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C"` в PG 19, `length(id) BETWEEN 30 AND 31` в SQLite) + реестр `ext_identity_link` для внешних `UUIDv7`/`BIGINT`.
   - **Деньги и числа:** `i64` minor units + JSON на проводе `{"currency":"RUB","minor":"1250050"}` (строка); рациональные `(rate_num, rate_den)` + явный `RoundingMode` (без `Default`); `QtyScaled11` (`i128`) и `QtyMicro` (`i64`); строгий RFC 8785 JCS (440 тест-векторов).

---

## 3. Паритет трёх контуров развёртывания (`ADR-001`, `ADR-005`, `ADR-006`, `ADR-009`)

Все три контура исполняют **один и тот же Rust-код** доменного ядра (`crates/aifina-rs`), переключая хранилище и транспорт через 10 чистых портов `crates/aifina-ports`:

| Характеристика | Контур 1: **Standalone Desktop («Файловая 1С 2.0»)** | Контур 2: **Local Server On-Prem (Enterprise / Air-Gap Box)** | Контур 3: **Cloud SaaS РФ (`152-ФЗ`)** |
|---|---|---|---|
| **Целевой сегмент** | Микро-ИП, фриланс-бухгалтеры с локальными сейфами, 100% офлайн | Компании 2–500 чел., заводы, госсектор и закрытые контуры ИБ (Air-Gap) | Основной МСБ, селлеры, бухфирмы-аутсорсеры (`50–500` баз), холдинги, клиенты `FlexCRM` / `AiResto` |
| **Топология рантайма** | Единый процесс `apps/aifina-client` (Flutter Native Desktop) + встроенный Rust-движок через **`aifina-client-bridge` (FRB v2 Native)** + `aifina-parser-sandbox` | Единый нативный бинарник **`aifina-server` (Rust)** + `aifina-parser-sandbox`: Linux (`systemd` + `bwrap` + UDS), Windows Turnkey Installer (`InnoSetup`: `aifina_server.exe` Windows SCM Service + портативный `PostgreSQL 19.0` на порту `55432` без Docker/WSL + Win32 `JobObject`) или `docker compose`; браузерный UI — `apps/aifina-web` (React 19), нативный — `apps/aifina-client` | Stateless-воркеры **`aifina-server` (Rust `api` / `worker`)** + `aifina-parser-sandbox` (`bwrap --unshare-net --tmpfs /run`); браузер — `apps/aifina-web` (React 19), десктоп/мобайл — `apps/aifina-client` |
| **СУБД и пулинг** | **`aifina-store-sqlite`**: `rusqlite` + **`sqlite3mc 2.7.1`** поверх **SQLite `>= 3.54` (`STRICT`, `WAL`, `ChaCha20-Poly1305`)** + 3-слотовый `DEK` (`OS Keychain` / `Argon2id 64 MiB` / `Recovery Key`) + 4-шаговый барьер **`StorageSafetyGate`** против NFS/SMB/Cloud-Sync + `.aifina.lock` | Локальный **PostgreSQL 19.0** (`aifina-store-pg` `sqlx 0.9` + `FORCE RLS`) + `Odyssey` / встроенный пул; до 3–5 мест допустим `aifina-store-sqlite` (`sqlite3mc 2.7.1`, SQLite `>= 3.54`) | **Tiered PostgreSQL 19.0**: `aifina_cp` + **Shared Pods** (`2500–4000` орг. / `150M` строк, Partner Affinity) + **Dedicated DBs** (`aifina_acc_<hex>`, Holding Affinity) за **Yandex Odyssey 1.3+** (`transaction` + `pool_reserve_prepared_statement yes`, `sqlx 0.9 TenantTx`) |
| **Резервное копирование** | Самодостаточный комплект **`.aifina-backup`** (`db.aifina` через `VACUUM INTO` + `db.aifina.keystore` с обёртками `DEK`/`DMK` + `cas/sha256/*` + `regcontent/*.atcp` + `external-receipts-ledger.jcs.json`) | `pg_basebackup` / WAL-G + манифест CAS/пакетов `.atcp` (либо `.aifina-backup` для SQLite; `Litestream` допустим только на шифрованном LUKS2-разделе Linux) | Непрерывный архив WAL в S3 РФ ЦОД + PITR со страховкой внешнего анкера `RuntimeAuthority` (`cp_runtime_authority_ledger`) |
| **Файлы (402-ФЗ) и печать** | Локальный зашифрованный `LocalVaultCasAdapter` + триггер `423 Locked` + `aifina-render` (`Typst 0.15.1` + `rust_xlsxwriter >= 0.105`) | Локальный S3/MinIO или встроенный `Vaulter` + PG триггер `423` + `aifina-render` | Облачный `Vaulter` (CAS + ClamAV + Legal Hold `423`) + `aifina-render` внутри `aifina-server` |
| **AI, OCR и парсинг таблиц** | `aifina-xml-xsd` (`libxml2` + `calamine >= 0.39` в `aifina-parser-sandbox`) + декодер QR + опциональный `Ollama` / облачный API | Облачный шлюз РФ LLM ИЛИ **Air-Gapped AI Pack** (`Ollama`/`vLLM` `Qwen3.5` + локальный `KnowKit` Docling + `Loqum`) | Полный контур `rmcp >= 3.12.1` + `AgentHub` + `KnowKit` + `ControLLM` + `Proxyma` |
| **Обновления и законы** | Нативный **`aifina-launcher`** (`Slot A / Slot B`, `<= 15 с` self-test) и `.atcp` v2 по Ed25519 TUF (HTTPS или Air-Gap `.aup`/`.atcp`) | **`aifina-launcher`** (`Slot A / Slot B`, `--migrate-and-selftest`, `/readyz <= 30 с`, автооткат БД) + `.atcp`/`.aup` | Централизованный раскат контейнеров и дистрибуция из `Regulatory Cloud` |
| **Лицензии и переезд** | Подписанный конверт `AxiomaEntitlementEnvelope v1` (`.axlic`, `envelopeSeq`, `K-of-N = 3/5`, `Grace -> Read-Only`) + двусторонний `ModeMigration` | Офлайн-конверт `.axlic` (`envelopeSeq`, `3/5` HW fingerprint, `INV-BILL-2`) + двусторонний `ModeMigration` и 2-шаговое восстановление `FENCED_RECONCILIATION_MODE` | `aifina-licensing` (`AxlicIssuerService` поверх слотов `Tariffler` `slot='app:accounting'`) + `Billium` + 4-секундная онлайн-эвакуация `Shared Pod -> Dedicated DB` и экспорт `0 lock-in` |

### 3.1 Матрица владения книгой, автономности рабочих мест и поведения при обрыве связи

Для исключения двойного толкования ролей клиентов во всех трёх контурах действует единый закон **единственного авторитетного писателя книги (`ADR-015`)**:

| Рабочее место клиента | Владелец авторитетной Главной книги | Поведение при потере связи / сервера | Печать, файлы и электронная подпись |
|---|---|---|---|
| **Thin Flutter Desktop (`Standalone`, `apps/aifina-client`)** | Локальный встроенный Rust-движок (`aifina-store-sqlite`, `sqlite3mc 2.7.1`, `.aifina.lock`) | Полный автономный ввод, проведение, закрытие периода, отчёты СКД 2.0 и генерация XML по установленным `.atcp` v2 с явной индикацией даты последней проверки свежести правил (`Проверено <дата>`) | `aifina-render` и `aifina-xml-xsd` вызываются локально через FRB v2; подпись УКЭП — через `CryptoProvider` (`КриптоПро`/`PKCS#11`, `HumanActorProof`); доусиление `CAdES-X Long` и отправка в ЭДО/ТКС/банк встают в Outbox-очередь |
| **Thin React 19 Web (`apps/aifina-web`) или Flutter Desktop → `On-Prem Server`** | Единственный локальный Rust-сервер организации `aifina-server` (`PostgreSQL 19.0`) | При потере внешнего интернета офис продолжает полноценно работать в ЛВС; при недоступности `aifina-server` клиент сохраняет несохранённый черновик формы и опрашивает `cmd_receipt` по `Idempotency-Key` после восстановления | Сервер формирует PDF/A и XLSX; `CAdES-BES` создаётся провайдером АРМ (КриптоПро Browser Plug-in / `PKCS#11`), `CAdES-X Long` — через `CryptoProvider` на сервере; в Air-Gap поддерживается импорт `.atcp-bundle` с носителя |
| **Thin React 19 Web (`apps/aifina-web`) или Flutter Desktop → `Cloud SaaS`** | Облачный `aifina-server` пода клиента (`Tiered PG 19.0`) | Показывает метку последнего ответа сервера; при обрыве во время проведения запрашивает итог по исходному `Idempotency-Key` при переподключении и **никогда не отображает статус `POSTED` / «Сдано» до подтверждения `200 OK` от сервера** (`PENDING_SERVER_ACK`) | Сервер генерирует файлы и отдаёт потоково; подписание в Web проверяет наличие КриптоПро Browser Plug-in на АРМ до запуска сценария |
| **Thin Flutter Mobile Companion (`iOS / Android`, `apps/aifina-client`, объём `M1`)** | Сервер организации или SaaS (`0` локальной Главной книги на телефоне в `M1`) | Кокпит Владельца с водяным знаком актуальности кэша (`asOf`), очередь загрузки фото/сканов первички и согласование заявок на платёж; автономный ввод учётных документов в `M1` не включается | Раздельные контуры управленческого согласования и юридически значимой подписи (`Госключ` / `NFC` токен с `HumanActorProof`) |

---

## 4. Финализированная структура монорепозитория `aifina` (канон `specs/v2/01`)

```text
/home/vostrikov/projects/aifina/
├── AGENTS.md                                  # L0-законы для всех ИИ-агентов
├── crates/
│   └── aifina-rs/                             # Единый Cargo Workspace (Edition 2024, resolver="3", rustc >= 1.99.1)
│       ├── Cargo.toml                         # Единые пины [workspace.dependencies] + lints
│       ├── Cargo.lock
│       ├── deny.toml                          # cargo-deny: лицензии, CVE, запрет дублей и banned-крейтов
│       └── crates/
│           ├── aifina-core/                   # Слой 0: PrefixedUlid, Money i64, RationalRate, RoundingMode, JCS 440, RFC 9457
│           ├── aifina-ports/                  # Слой 0: 10 чистых портов, CommandBus, SemanticQuery, HumanActorProof (0 axum/sqlx/rusqlite/tokio)
│           ├── aifina-authz/                  # Слой 0: 8 ролей, ActivePersona, PDP, SoD, FLS, SpotlightingEncoder, FrozenPlanBounds
│           ├── aifina-store-pg/               # Слой 1: sqlx 0.9 + TenantTx (1-RTT 8-GUC + org lock) + PG 19 FORCE RLS + Outbox + cmd_receipt
│           ├── aifina-store-sqlite/           # Слой 1: rusqlite + sqlite3mc 2.7.1 (SQLite >= 3.54) + StorageSafetyGate + keystore + seal.jcs + CAS
│           ├── aifina-api/                    # Слой 1: Axum 0.8 + 9-барьерный Tower + utoipa 6 + rmcp >= 3.12.1 + WS /ws/v1/intents
│           ├── aifina-server/                 # Слой 1: Единый бинарник Cloud / On-Prem сервера + GracefulShutdown
│           ├── aifina-launcher/               # Слой 1: Единый бинарник TUF .aup (4 роли Ed25519) + Slot A / Slot B
│           ├── aifina-client-bridge/          # Слой 1: flutter_rust_bridge >= 2.13.0 (Native Desktop & Mobile ONLY)
│           ├── aifina-wasm-host/              # Слой 1: Wasmtime >= 49.0.3 / 51.x (WASI 0.2 sync, AOT .cwasm, Pooling, Fuel+Mem+Epoch)
│           ├── aifina-parser-sandbox/         # Слой 1: bwrap / sandbox-exec / Win JobObject изоляция для libxml2, calamine, .afmig
│           ├── aifina-render/                 # Слой 1: Typst 0.15.1 (PDF/A-2u/3u + lopdf XMP) + rust_xlsxwriter >= 0.105 + QR/PDF417
│           ├── aifina-xml-xsd/                # Слой 1: libxml2 <= 200 LOC + shadow uppsala >= 0.12.1 + calamine >= 0.39 + quick-xml >= 0.41
│           ├── aifina-crypto-gost/            # Слой 1: CryptoProvider (КриптоПро libcades/DSS + cryptoki >= 0.12.1 + RustCrypto + OpenSSL 3.5 CI)
│           ├── aifina-ci/                     # Слой 1: Anti-Decay CI (L01..L17, country-token ban, Reuse First, Canary EXIT 11, Zero-Skip EXIT 12)
│           ├── aifina-ctx/                    # Слой 1: Прогрессивный Rust AST-слайсер (syn) -> ast-facts.json
│           ├── aifina-cli/                    # Слой 1: CLI разработчика и ИИ (init, dev, check, test, replay, pack, publish, mcp dev)
│           ├── aifina-org/                    # Слой 2A (Core 1/9): Организации, холдинги, филиалы, учётная политика, PII Vault
│           ├── aifina-parties/                # Слой 2A (Core 2/9): Деловые партнёры (SAP BP), договоры, реквизиты, 54.1 радар
│           ├── aifina-ledger/                 # Слой 2A (Core 3/9): Universal Journal (ACDOCA), мультикнижность, субконто, красное сторно, закрытие
│           ├── aifina-tax/                    # Слой 2A (Core 4/9): Универсальный 10-табличный налоговый движок (CEL, .atcp v2, 0% странового кода)
│           ├── aifina-stock/                  # Слой 2A (Core 5/9): Количественно-партионный склад (FIFO/AVCO, резервы, остатки)
│           ├── aifina-assets/                 # Слой 2A (Core 6/9): ОС, НМА, капвложения, инвентаризация, аренда/лизинг (ФСБУ 6/14/25/26/28)
│           ├── aifina-treasury/               # Слой 2A (Core 7/9): Банки, выписки, казначейство, платёжки, календарь, прогноз ДДС
│           ├── aifina-docs/                   # Слой 2A (Core 8/9): Первичные документы, продажи, закупки, абстрактный документооборот
│           ├── aifina-analytics/              # Слой 2A (Core 9/9): СКД 2.0, SemanticQuery, PG 19 ROLLUP/CUBE + FORCE RLS, отчёты, бюджеты
│           ├── aifina-studio/                 # Слой 2B (Platform 1/5): Конструктор Управляемых форм 2.0, Module Links, cst_*, CEL, WASM hooks
│           ├── aifina-licensing/              # Слой 2B (Platform 2/5): .axlic 3-plane, квоты, слоты, grace read-only
│           ├── aifina-partners/               # Слой 2B (Platform 3/5): Кабинет бухфирмы-аутсорсера, радар 500 БД, OKLCH White-Label
│           ├── aifina-bridges/                # Слой 2B (Platform 4/5): Экосистемные мосты (Billium FinBridge, FlexCRM, AiResto, Agelto)
│           └── aifina-migration/              # Слой 2B (Platform 5/5): Импорт/сверка 1С (вкл. mig_3gate_recon.rs), Parallel Run
├── packs/                                     # Изолированные страновые пакеты (вне Core SDK!)
│   ├── ru/                                    # РФ: ru.atcp v2 + packs/ru.wasm (ЕНС, КУДиР, ст.170, ПБУ 18/02, XML КНД) + connector (КриптоПро, МЧД 003 <= 250 LOC, ТКС, ЭДО)
│   └── ae/                                    # ОАЭ: эталонный второй пакет для Golden Parity Gate чистоты aifina-tax
├── configs/                                   # Отраслевые конфигурации (.afpkg: Studio YAML + WASM hooks + optional UI)
│   ├── trade/
│   ├── marketplaces/
│   ├── payroll/
│   ├── construction/
│   └── holding/
├── apps/                                      # Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямых БД!)
│   ├── aifina-client/                         # Thin Flutter Native Desktop (Win/Mac/Linux) & Mobile (iOS/Android) — 0% Flutter Web!
│   └── aifina-web/                            # Thin React 19 / TypeScript SPA (Cloud & On-Prem Browser + FlexCRM <aifina-deal-invoices>)
├── contracts/
│   ├── openapi/aifina-v1.openapi.json         # Автогенерируется utoipa 6 из aifina-api (канонический JCS + schemaHash)
│   └── wit/                                   # Версионированные WIT-контракты (aifina:core@1.0, aifina:docs@1.0, aifina:tax@1.0)
├── tools/
│   ├── bin/aifina-gate.sh                     # Единый гейт приёмки (fast | full | --print-plan)
│   ├── ci_canary_fixtures/                    # Негативные фикстуры канарейки L01..L17 + country ban + thin UI
│   └── statutory_harness/                     # Замороженные golden-векторы (D6-2 read-only lock)
└── architecture/generated/ast-facts.json      # Детерминированный JCS индекс от aifina-ctx
```

---

## 5. Контрактные швы роста (Trigger-Gated Extensions)

Тяжёлая внешняя инфраструктура изолирована за стабильными интерфейсами с первого дня и активируется строго по измеримым эксплуатационным триггерам (см. [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md), [`specs/S03`](specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) и [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md)):

| Технология / Контур | Зафиксированный шов с Дня 1 | Измеримый триггер активации |
|---|---|---|
| **Внешний колоночный OLAP (`DuckDB` / `ClickHouse`)** | На M1 вся аналитика идёт через `SemanticQuery` + PG 19 `ROLLUP/CUBE` + `FORCE RLS` + инкрементальные `rpt_rollup` в `crates/aifina-analytics` (**0 `DuckDB` на M1**) | Фаза 3+: объём журнала одного холдинга `> 10–50 млн` строк `fin_journal_line` или `p95` многомерной ОСВ `> 1.5 с` |
| **Выделенный брокер событий (`NATS JetStream`)** | Транзакционный Outbox (`sync_outbox` / `cp_aifina_export_cursors`) + коалесценция сигналов `org.radar.signal.v1` | Входящий поток `> 500` финансовых фактов/сек от внешних касс и биллингов |
| **Песочницы сторонних вендоров `RegHub` (`WASI 0.2` / `aifina-parser-sandbox`)** | 4-рубежный `KillSwitchSnapshot` (`< 5 мс`) + DB-фенсинг `plg_module_epoch` + `Wasmtime >= 49.0.3 / 51.x` (Linux/Win/macOS) + Out-of-Process Apps 2B (Circuit Breaker) | Открытие маркетплейса `RegHub` для сторонних разработчиков (Phase 12) |
| **Прямой статус оператора ЭДО / Отчётности ФНС** | Единые порты `TaxSubmissionPort` / `EdoProviderPort` (Диадок / СБИС / Контур / Астрал) и `CryptoProvider` в `packs/ru/connector` | Достижение порога `20 000` платящих юрлиц для собственной операторской аккредитации ФНС |
| **Страновые пакеты (`AE`, `KZ`, `BY`, `UZ`, `EU`)** | 100% страно-нейтральный `crates/aifina-tax` (10 таблиц, 0 страновых токенов, проверено Golden Parity Gate `packs/ru + packs/ae` в `P4.5`) | Коммерческий выход в юрисдикцию после релиза M1 в РФ (`packs/ae` как эталонный второй пакет уже в `P4.5`) |

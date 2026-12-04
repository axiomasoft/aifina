# 01. Системная архитектура, три контура развёртывания и конвергенция стеков AiFina 2.0

> **Статус:** `Finalized Architecture (Session 2 — Locked in ADR-001..ADR-009)` — нормативная архитектура платформы, зафиксированная по итогам глубокого аудита и верификации реального кода репозиториев экосистемы Axioma.
> **Связанные документы:** мастер-реестр [`DECISIONS.md`](DECISIONS.md), кластеры [`decisions/01-platform-stack-rust-and-3-contours.md`](decisions/01-platform-stack-rust-and-3-contours.md) и [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](decisions/02-tenancy-access-licensing-and-whitelabel.md), сквозные спецификации [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md) .. [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Макро-формула платформы AiFina 2.0 («1С:Предприятие нового поколения»)

В соответствии с **ADR-001 (`C-01`)**, AiFina 2.0 проектируется не как узкая управленческая надстройка, а как полноценная AI-native учётная и налоговая платформа по формуле «1С:Предприятие», очищенной от её 25-летнего технического долга:

$$\text{AiFina Ecosystem} = \underbrace{\text{Core Engine (Метаданные + Регистры + Налоги + UI/MCP)}}_{\text{Dart erp-sdk (17 core + 8 contracts) + crates/aifina-rs}} + \underbrace{\text{Configurations (БП/УНФ + ЗУП + Торговля + Отрасли)}}_{\text{Прикладные решения без снятия с поддержки}} + \underbrace{\text{Regulatory Cloud (.atcp)}}_{\text{Замена 1С:ИТС данными}} + \underbrace{\text{Axioma Cloud Bridges}}_{\text{FlexCRM · Billium · AiResto · Vaulter}}$$

```mermaid
flowchart TB
    subgraph Clients["Единая кроссплатформенная клиентская поверхность"]
        WEB["Web App (Flutter 3.47.3 dart2wasm + skwasm, 0 dart2js)"]
        DESK["Desktop App (Linux / Windows / macOS: Standalone SQLite | On-Prem Client)"]
        MOB["Mobile App (iOS / Android: Кокпит Владельца, Скан первички, Госключ)"]
        FCRM_NAV["Слот FlexCRM aifina.nav.accounting (skwasm Multi-View)"]
        FCRM_DEAL["Слот FlexCRM aifina.deal.invoices (Web Component Shadow DOM, target <= 20 KiB / 50 мс, CI <= 25 KiB / 100 мс)"]
        EXT_MCP["Внешние и внутренние AI-агенты (Stateless MCP 2026-07-28)"]
    end

    subgraph Core["Ядро платформы AiFina (Dart ^3.13.0 + Relic ^2.0.1 + 17+8 пакетов erp-sdk)"]
        HOST["HTTP / WS / MCP Хост Relic ^2.0.1 (relic_io / relic_native, 0 Serverpod)"]
        SHELL["UI Composition Host & AXF v1 (DTCG 2025.10, AxDataGrid + TrinaGridAdapter)"]
        BUS["CommandBusImpl + IdempotencyMiddleware (cmd_receipt, RFC 8785 JCS)"]
        PDP["Unified PDP (axioma_authz, p99 = 2 мкс AOT) + Active Persona + RLS Compiler"]
        META["Движок прикладных метаданных и Трёхконтурный Ledger (Субкниги + MGMT + RSBU 94н / НУ)"]
        TAX["Битемпоральный налоговый движок (axioma_tax) + TUF-установщик (axioma_regcontent)"]
        SKD["СКД 2.0 (SemanticQuery + Fluent Query DSL + rpt_rollup)"]
        ORCH["AgenTools L3 Мост (axioma_agentools: ConfirmationService edit + ScenarioRunner)"]
        PORTS["6 гексагональных портов (packages/aifina_ports)"]
    end

    subgraph RustCore["Единый вычислительно-криптографический каркас crates/aifina-rs (Rust 1.99.1)"]
        RS_FFI["Оболочка crates/aifina-ffi (libaifina_rs via Native Assets в рабочем Isolate)"]
        RS_SIDE["Оболочка crates/aifina-sidecar (Axum 0.8 + bwrap --unshare-net --tmpfs /run)"]
        RS_CRATES["5 крейтов: aifina-render (Typst 0.15.1 + XLSX) · aifina-xml-xsd · aifina-crypto-gost · aifina-wasm-host · aifina-olap"]
    end

    subgraph Sidecars["Облачная инфраструктура и экосистема Axioma"]
        PG_TIER["Tiered PostgreSQL 19.0 (aifina_cp + Shared Pods + Dedicated DBs + Odyssey 1.3+)"]
        REGC["Regulatory Cloud (.atcp v2 и .aup Ed25519 TUF Publisher)"]
        CP["Control Plane: Global Identity H1-H4 · Tariffler · Billium · ControLLM"]
        ECO["Vaulter (CAS 402-ФЗ) · KnowKit (Docling OCR) · AgentHub · Proxyma (ГОСТ mTLS)"]
    end

    WEB & DESK & MOB & FCRM_NAV & FCRM_DEAL --> SHELL
    SHELL --> HOST
    EXT_MCP --> HOST
    HOST --> BUS & SKD & ORCH
    ORCH --> BUS & SKD
    BUS --> PDP --> META --> TAX
    META --> PORTS
    PORTS -->|"Standalone и On-Prem"| RS_FFI --> RS_CRATES
    PORTS -->|"Cloud SaaS"| RS_SIDE --> RS_CRATES
    PORTS -->|"Cloud SaaS"| ECO
    Core --> PG_TIER
    REGC -.->|"Подписанные .atcp и .aup (HTTPS / Air-Gap)"| TAX
    CP -.->|"AxiomaEntitlementEnvelope v1 (.axlic) + FinBridge"| Core
```

---

## 2. Утверждённый технологический стек и конвергенция полюсов (`ADR-001 .. ADR-008`)

Стресс-тест закрыл архитектурные развилки `DF-01`, `DF-02`, `DF-03`, `DF-11`, `DF-12`, `DF-16`, `DF-23` в пользу **Федеративного Гибрида (Опция B)**:

1. **100% учётного, финансового и налогового ядра — на `Dart ^3.13.0` (`packages/erp-sdk`):**
   - полностью сохраняются отлаженные пакеты `axioma_finance`, `axioma_tax`, `axioma_regcontent`, `axioma_authz`, `axioma_data` (`Drift 2.34.4`, `72` таблицы `SchemaTable` в `18` модулях `SchemaModule`, `809` зелёных тестов, покрытие критических пакетов `91–95.7%`), включая чистые Dart-примитивы детерминированного распределения по методу наибольших остатков **`MoneyAllocation` (`allocate_lr`)** в `axioma_utils` и кумулятивного расчёта целей **`CumulativeTargetPoster`** в `axioma_finance` (`ADR-002`, единая арифметика во всех таргетах без дублирования в Rust);
   - в состав core-пакетов `erp-sdk` вводится 17-й пакет **`axioma_agentools`** (мост уровня `L3` на `213/213` векторов `spec/v1` поверх `axioma_data` взамен прототипа `agentools_bridge`) с синхронным обновлением `expectedCorePackages = 17` в `dep_graph_check.dart` и обеих матриц прямых зависимостей в `dep_graph_check.dart` и `dep_matrix.dart` (**ADR-008**);
   - все деньги представляются строго целыми минорными единицами `int64` (`Money.amountMinor`), ставки — в `nano` (`10^9`); тихий откат веб-клиента `Flutter 3.47.3` с `dart2wasm` (`skwasm`) на `dart2js` физически заблокирован.
2. **Модульный серверный хост `Relic ^2.0.1` и сборка `dart build cli` (`ADR-001`):**
   - монолитный фреймворк `Serverpod 3/4` отвергнут из-за нарушения запрета на кодогенерацию (`D78`) и дублирования ORM/очередей;
   - сервер `apps/aifina-server` работает на чистом типизированном HTTP/WS-хосте **`Relic ^2.0.1`** (`relic_io` по умолчанию, опциональный Zig-адаптер `relic_native`) напрямую поверх `CommandBusImpl`, `axioma_authz` и `AxiomaDatabase` (`enableMigrations: false` на воркерах) и экспортирует безсессионный **Stateless Streamable HTTP MCP `2026-07-28`** (`POST /mcp/v1`);
   - ввиду использования Native Assets (`hook/build.dart` в `sqlite3` и `aifina-ffi`) серверные и CLI-бинари собираются строго командой **`dart build cli`** (`bundle/bin/` + `bundle/lib/`) вместо несовместимой `dart compile exe`.
3. **Единый вычислительно-криптографический каркас Rust `crates/aifina-rs` (`ADR-002`, `ADR-007`):**
   - в Rust вынесены исключительно системные, парсинговые, типографические, криптографические и песочные задачи (`0` дублирования плана счетов, проводок или налоговых ставок!);
   - каркас построен по стандарту `packages/agenthub`: **Rust Edition 2024, `rustc 1.99.1`, `Apache-2.0`, `unwrap_used = "deny"`, `expect_used = "deny"`** и включает **5 функциональных крейтов**:
     - `aifina-render`: встроенный библиотечный компилятор **`Typst 0.15.1`** (`PDF/A-2u`, `PDF/A-3u` с `#pdf.attach` для УПД 5.03, ГОСТ Р 56042-2014 и СБП QR, PDF417) + потоковый сессионный генератор **`ZIP64 OOXML .xlsx`** (`AifinaRsXlsxWriter`: `begin / push_batch / finish / abort`) с константной сквозной памятью Dart+Rust `O(1)` (`<= 32 MiB` RSS на `200 000+` строк, буфер писателя `<= 1.58 MiB`, форматирование отрицательных копеек через `unsigned_abs()` и защита точности IEEE-754 `<v>` на `10^15 - 1`);
     - `aifina-xml-xsd`: потоковый разбор `.xlsx/.xls/.xlsb` (`calamine =0.26.1`), `quick-xml 0.37` (`windows-1251` <-> `UTF-8`) и детерминированная офлайн XSD-валидация деклараций ФНС/СФР/ЭДО (`validateXmlXsd`; при этом расчёт контрольных соотношений `KsRuleAst` на `BigInt` целиком остаётся в Dart);
     - `aifina-crypto-gost`: ГОСТ Р 34.10-2012 / 34.11-2012, `Split CAdES Enhancement` до `CAdES-X Long Type 1`, верификация МЧД 003 (`unsafe_code = "forbid"`, а OS-вызовы `StorageSafetyGate` и `PKCS#11` изолированы в `aifina-ffi`);
     - `aifina-wasm-host`: песочница `wasmtime` (`WASI 0.2`, `16 MiB` памяти, `fuel <= 10M`, `epoch <= 15 мс`, `0` сети и ФС) для скомпилированных из Rust (`wasm32-wasip2`) расширений `Studio` и `RegHub`;
     - `aifina-olap`: векторная сверка многомиллионных ОСВ (включая миграцию из 1С) и колоночный Arrow `54.2` (`ipc, ipc_compression`) / DuckDB шов;
   - релизный профиль `crates/aifina-rs` использует **`panic = "unwind"`** с обязательным `std::panic::catch_unwind` на всех `extern "C"` границах `aifina-ffi` (статус `255`) и `CatchPanicLayer` в `aifina-sidecar`, исключая аварийное падение процесса клиента или сервера при панике внешней библиотеки;
   - доставка 5 крейтов унифицирована в **двух оболочках** с явной **3-ОС матрицей песочниц (`ADR-002` / `ADR-070`)**: **`crates/aifina-ffi`** (`libaifina_rs` через Native Assets в рабочем `Isolate` для `Standalone Desktop` и `Local Server On-Prem` без внешних демонов) и **`crates/aifina-sidecar`** (`Axum 0.8` + ядерная песочница `bwrap --unshare-net --tmpfs /run` для `Cloud SaaS` и Linux `On-Prem` рядом с `agenthub`). Класс расширений **`third_party_wasm`** (`wasmtime` `WASI 0.2`) исполняется **идентично на Linux, Windows и macOS**, тогда как **`third_party_isolated_proc`** (`bwrap`) является **строго Linux-only** (Cloud / Linux On-Prem) и на нативных Windows/macOS детерминированно блокируется в **fail-closed** (`ERR_SANDBOX_OS_UNSUPPORTED`).
4. **Протокольное выравнивание швов экосистемы (`ADR-003`, `ADR-004`):**
   - все внешние и криптографические швы (`flex-wire`, `billium_contracts`, `.axlic`, `RuntimeAuthorityToken`, `pinnedMcpTools`, `axioma_agentools`) используют строгий **`Rfc8785Jcs`** (сортировка ключей по 16-битным UTF-16 code units, запрет одиночных суррогатов, строковая передача целых за пределами `±(2^53 - 1)`), а исторические внутренние хеши `facts_hash` и `CanonicalDecisionTrace` сохраняют `CanonicalJsonUtf8V1`;
   - внутренние PK/FK остаются **26-символьными строками Crockford Base32 ULID** (`TEXT COLLATE "C"` в PG 19 / `TEXT` в SQLite без бинарного кастинга в `UUIDv7`), а внешние `UUIDv7` и `BIGINT` связываются через реестр **`ext_identity_link`** и типизированные внешние колонки.

---

## 3. Паритет трёх контуров развёртывания (`ADR-001`, `ADR-005`, `ADR-006`, `ADR-009`)

Все три контура исполняют один и тот же доменный код `erp-sdk` + `modules/*`, переключая инфраструктуру исключительно через адаптеры 6 портов `packages/aifina_ports`:

| Характеристика | Контур 1: **Standalone Desktop («Файловая 1С 2.0»)** | Контур 2: **Local Server On-Prem (Enterprise / Air-Gap Box)** | Контур 3: **Cloud SaaS РФ (`152-ФЗ`)** |
|---|---|---|---|
| **Целевой сегмент** | Микро-ИП, фриланс-бухгалтеры с локальными сейфами, 100% офлайн | Компании 2–500 чел., заводы, госсектор и закрытые контуры ИБ (Air-Gap) | Основной МСБ, селлеры, бухфирмы-аутсорсеры (`50–500` баз), холдинги, клиенты `FlexCRM` / `AiResto` |
| **Топология рантайма** | Единый процесс `Flutter Desktop` + in-process ядро + `libaifina_rs` FFI в рабочем `Isolate` | Бандл `dart build cli` (`aifina-server` на `Relic ^2.0.1` + `aifina-ffi` `.so`/`.dll`): Linux (`systemd` + `bwrap` + UDS), Windows Turnkey Installer (`InnoSetup`: `aifina_server.exe` Windows SCM Service + встроенный портативный `PostgreSQL 19.0` на изолированном порту `55432` без Docker/WSL + Win32 `JobObject` + Named Pipe / loopback) или `docker compose` | Stateless-воркеры `aifina-server` (`api` / `worker`) + `aifina-sidecar` (`Axum 0.8 + bwrap`) |
| **СУБД и пулинг** | Локальный **SQLite 3 WAL + `sqlite3mc 2.7.1` (`ChaCha20-Poly1305`)** + 3-слотовый `DEK` (`OS Keychain` / `Argon2id 64 MiB` / `Recovery Key`) + 4-шаговый барьер **`StorageSafetyGate`** против NFS/SMB/Cloud-Sync + `.aifina.lock` | Локальный **PostgreSQL 19.0** (`FORCE RLS`, Linux `/var/lib/postgresql` или Windows `%ProgramData%\AiFina\pgdata` через `initdb` / `pg_ctl register -N AiFinaPG19`) + `Odyssey` / встроенный пул; до 3–5 мест допустим SQLite WAL (`sqlite3mc 2.7.1`) | **Tiered PostgreSQL 19.0**: `aifina_cp` + **Shared Pods** (`2500–4000` орг. / `150M` строк, Partner Affinity) + **Dedicated DBs** (`aifina_acc_<hex>`, Holding Affinity) за **Yandex Odyssey 1.3+** (`transaction` + `pool_reserve_prepared_statement yes`) |
| **Резервное копирование** | Самодостаточный комплект **`.aifina-backup`** (`db.aifina` через `VACUUM INTO` + `db.aifina.keystore` с обёртками `DEK`/`DMK` + `cas/sha256/*` + `regcontent/*.atcp` + `external-receipts-ledger.jcs.json`) | `pg_basebackup` / WAL-G + манифест CAS/пакетов `.atcp` (либо `.aifina-backup` для SQLite; `Litestream v0.5` допустим только на шифрованном LUKS2-разделе Linux) | Непрерывный архив WAL в S3 РФ ЦОД + PITR со страховкой внешнего анкера `RuntimeAuthority` (`cp_runtime_authority_ledger`) |
| **Файлы (402-ФЗ) и печать** | Локальный зашифрованный `LocalVaultCasAdapter` + триггер 423 + `aifina-render` FFI | Локальный S3/MinIO или встроенный `Vaulter` + PG триггер 423 + `aifina-render` FFI | Облачный `Vaulter` (CAS + ClamAV + Legal Hold 423) + `aifina-sidecar` (`aifina-render`) |
| **AI, OCR и парсинг таблиц** | Локальный `aifina-xml-xsd` FFI + локальный декодер QR + опциональный `Ollama` / облачный API | Облачный шлюз РФ LLM ИЛИ **Air-Gapped AI Pack** (`Ollama`/`vLLM` + локальный `KnowKit` Docling + `Loqum`) | Полный контур `axioma_agentools` + `AgentHub` + `KnowKit` + `ControLLM` + `Proxyma` |
| **Обновления и законы** | Автообновление `Slot A / Slot B` (`<= 15 с` self-test) и `.atcp` по Ed25519 TUF (HTTPS или Air-Gap `.aup`/`.atcp`) | Автообновление `Slot A / Slot B` (`--migrate-and-selftest`, `/readyz <= 30 с`, автооткат БД) + `.atcp`/`.aup` | Централизованный раскат контейнеров и дистрибуция из `Regulatory Cloud` |
| **Лицензии и переезд** | Подписанный `apps/control-plane` конверт `AxiomaEntitlementEnvelope v1` (`.axlic`, `envelopeSeq`, `K-of-N = 3/5`, `Grace -> Read-Only`) + двусторонний `ModeMigration` | Офлайн-конверт `.axlic` (`envelopeSeq`, `3/5` HW fingerprint, `INV-BILL-2`) + двусторонний `ModeMigration` и 2-шаговое восстановление `FENCED_RECONCILIATION_MODE` | `apps/control-plane` (`AxlicIssuerService` поверх слотов `Tariffler` `slot='app:accounting'`) + `Billium` + 4-секундная онлайн-эвакуация `Shared Pod -> Dedicated DB` и экспорт `0 lock-in` |

### 3.1 Матрица владения книгой, автономности рабочих мест и поведения при обрыве связи

Для исключения двойного толкования ролей клиентов во всех трёх контурах действует единый закон **единственного авторитетного писателя книги (`ADR-015`)**:

| Рабочее место клиента | Владелец авторитетной Главной книги | Поведение при потере связи / сервера | Печать, файлы и электронная подпись |
|---|---|---|---|
| **Flutter Desktop (`Standalone`)** | Локальный процесс `Flutter Desktop` (`sqlite3mc 2.7.1`, `.aifina.lock`) | Полный автономный ввод, проведение, закрытие периода, отчёты СКД 2.0 и генерация XML по установленным `.atcp` v2 с явной индикацией даты последней проверки свежести правил (`Проверено <дата>`) | `aifina-ffi` вызывается локально; подпись УКЭП — через нативный `PKCS#11`; доусиление `CAdES-X Long` и отправка в ЭДО/ТКС/банк встают в локальную очередь со своими статусами |
| **Flutter Web (`dart2wasm + skwasm`) или Desktop → `On-Prem Server`** | Единственный локальный сервер организации `aifina-server` (`PostgreSQL 19.0`) | При потере внешнего интернета офис продолжает полноценно работать в ЛВС; при недоступности самого `aifina-server` клиент сохраняет несохранённый черновик формы в зашифрованном локальном хранилище и опрашивает `cmd_receipt` по `Idempotency-Key` после восстановления | Сервер формирует PDF/A и потоковый XLSX; `CAdES-BES` создаётся провайдером рабочего места (`nmcades` / `aifina-crypto-bridge` / `PKCS#11`), `CAdES-X Long` — сервером; в Air-Gap поддерживается импорт `.atcp-bundle` с носителя |
| **Flutter Web (`dart2wasm + skwasm`) или Desktop → `Cloud SaaS`** | Облачный `aifina-server` пода клиента (`Tiered PG 19.0`) | Показывает метку последнего ответа сервера; при обрыве во время проведения запрашивает итог по исходному `Idempotency-Key` при переподключении и **никогда не отображает статус `POSTED` / «Сдано» до подтверждения `200 OK` от сервера** (`PENDING_SERVER_ACK`) | Сервер генерирует файлы и отдаёт потоково через браузерный File API; подписание в Web проверяет наличие криптопровайдера на АРМ до запуска сценария |
| **Mobile Companion (`iOS / Android`, объём `M1`)** | Сервер организации или SaaS (`0` локальной Главной книги на телефоне в `M1`) | Кокпит Владельца с водяным знаком актуальности кэша (`asOf`), очередь загрузки фото/сканов первички и согласование заявок на платёж; автономный ввод учётных документов в `M1` не включается | Раздельные контуры управленческого согласования и юридически значимой подписи (`Госключ` / `NFC` токен с отдельной квалификацией по оператору) |

---

## 4. Финализированная структура монорепозитория `aifina`

```text
aifina/
├── pubspec.yaml                      # Корень Dart Pub Workspace (вкл. hooks: sqlite3: source: sqlite3mc)
├── apps/
│   ├── aifina-server/                # Серверный хост на Relic ^2.0.1 (Cloud SaaS + On-Prem dart build cli AOT)
│   ├── aifina-client/                # Единый Flutter 3.47.3 клиент (Web skwasm + Desktop Win/Linux/macOS + iOS/Android)
│   ├── control-plane/                # Control Plane PG 19 (11 таблиц aifina_cp, Partner/Holding Affinity, REPACK)
│   ├── aifina-web-embed/             # Федеративный модуль remoteEntry.js для FlexCRM (Multi-View + <aifina-deal-invoices>)
│   ├── aifina-launcher/              # Атомарный загрузчик обновлений Slot A / Slot B с откатом БД
│   ├── aifina-dev-mcp/               # Stateless Dev MCP сервер для конструктора AiFina Studio и SDK 2.0
│   ├── aifina-cli/                   # Административный и девелоперский CLI (axioma studio promote, миграции)
│   └── regcloud-publisher/           # Конвейер Law Watch Agent + HITL + издатель подписанных пакетов .atcp v2 и .aup
├── crates/
│   └── aifina-rs/                    # Единый Rust Workspace (Edition 2024, rustc 1.99.1, unwrap_used = "deny")
│       ├── Cargo.toml
│       └── crates/
│           ├── aifina-render/        # Typst 0.15.1 (PDF/A-2u, PDF/A-3u #pdf.attach, ГОСТ QR, PDF417) + O(1) XLSX (1.58 MiB)
│           ├── aifina-xml-xsd/       # calamine =0.26.1 + quick-xml 0.37 (windows-1251) + XSD-валидатор ФНС/СФР/ЭДО
│           ├── aifina-crypto-gost/   # Чистый Rust (forbid unsafe): ГОСТ Р 34.10/34.11, Split CAdES-X Long Type 1 / CAdES-A, МЧД 003
│           ├── aifina-wasm-host/     # Песочница WASI 0.2 (wasmtime: fuel <= 10M, RAM <= 16 MiB, epoch <= 15 ms) для Studio & RegHub
│           ├── aifina-olap/          # Векторная сверка многомиллионных ОСВ (1С 3-Gate) + колоночный Arrow/DuckDB шов
│           ├── aifina-ffi/           # Оболочка Native Assets (libaifina_rs) + StorageSafetyGate + PKCS#11 бридж для Desktop и On-Prem
│           └── aifina-sidecar/       # Оболочка Cloud SaaS (Axum 0.8 + bwrap --unshare-net --tmpfs /run)
├── packages/
│   ├── aifina_ports/                 # Чистые гексагональные порты (6 инфра-портов + 9-методный RustComputePort + 4 доменных порта РФ)
│   ├── aifina_rust_bridge/           # Двухрежимный Dart-адаптер RustComputePort (FFI Native Assets | HTTP Sidecar)
│   ├── aifina_seams/                 # Канонические адаптеры и конверты швов FinBridge, FlexCRM, AiResto, Agelto и биллинга MoR
│   ├── aifina_copilots/              # 5 автономных AI-агентов учёта, KnowKit R0SubstringGuard и светофор ст. 54.1 НК РФ
│   ├── aifina_mcp_catalog/           # Каталог 128 бизнес-тулов + 6 федеративных фасадов Stateless MCP 2026-07-28
│   ├── aifina_reporting/             # СКД 2.0 (SemanticQuery, инкрементальные rpt_rollup*, ОСВ, Шахматка, Cash Flow)
│   ├── aifina_grid/                  # Виртуализированный грид AxDataGrid на 100k+ строк (поверх вендорированного trina_grid)
│   ├── aifina_ui_cockpit/            # 10-секундный Кокпит Владельца (AXF 2D бюджет <= 7 разделов, глубина <= 2)
│   └── aifina_ui_workbench/          # Профессиональное рабочее место Главбуха и аутсорсера без модального ада
├── modules/                          # Базовые прикладные домены поверх 17 core + 8 contracts пакетов erp-sdk
│   ├── core-org-parties/             # Организации (core_organization), Холдинги, Контрагенты (party_party), PII Vault 152-ФЗ, ext_identity_link
│   ├── licensing-entitlements/       # Трёхплоскостные лицензии .axlic Ed25519 (3/5 HW), Tariffler и этика Grace -> Read-Only
│   ├── ledger-accounting/            # План счетов РСБУ (94н) + MGMT + Субкниги, Субконто, Проведение, Сторно, Soft/Hard Close
│   ├── bank-treasury/                # Выписки 1С/CSV/OpenAPI банков, Платёжки 58н, СБП, Эквайринг 57.03, Календарь и Прогноз разрывов
│   ├── sales-purchases-edo/          # Счета, Реализации, УПД 5.03 (5б)/УКД 5.02, ЮЗЭДО (Диадок/СБИС), УКЭП + МЧД 003, OCR, Архив 402-ФЗ
│   ├── tax-statutory-ru/             # НДС 22% (Книги покупок/продаж, 76.АВ), УСН 5/7/20М (КУДиР), ОСНО 25%, АУСН, ПСН, ЕНС, XML ФНС
│   ├── fixed-assets-lease/           # ОС, НМА, Капвложения, Инвентаризация и Аренда ППА/ОА (ФСБУ 6, 14, 26, 28, 25, БФО ФСБУ 4 v5.11)
│   ├── analytics-budgeting/          # Финансовая аналитика, Бюджеты ЦФО и консолидированный фасад SemanticQuery
│   ├── migration-1c/                 # AiFina_Extractor.epf (BSL), EnterpriseData, AI-маппер субконто, 3-гейтовая сверка ОСВ
│   ├── studio-customization/         # AiFina Studio: визуальный и AI конструктор (AxiomaIR <-> axioma_dev_sdk 2.0, cst_*, Promote plg_*)
│   ├── partner-whitelabel/           # B2B2C кабинет бухфирмы (L0..L3, cp_partner_client_radar на 500 баз, Handover, DTCG oklch)
│   ├── ecosystem-bridges/            # Оркестрация межпродуктовых мостов экосистемы Axioma (Billium, FlexCRM, AiResto, Agelto)
│   └── reghub/                       # Маркетплейс конфигураций RegHub (4-ролевой TUF, WASI 0.2 / bwrap --tmpfs /run, 4-барьерный Kill-Switch)
├── configurations/                   # Подключаемые тиражируемые конфигурации (axioma_dev_sdk 2.0 / RegHub)
│   ├── conf-trade-warehouse/         # Ордерный склад, партии FIFO/AVCO с доп. расходами (ZQC-01), Честный ЗНАК, РНПТ, ФСБУ 28/2023
│   ├── conf-marketplace-sellers/     # Селлер-учёт Wildberries, Ozon, Яндекс.Маркет (FBO 00005/FBS, отчёты комиссионера, СПП/баллы, ЕАЭС)
│   ├── conf-payroll-hr/              # Кадры и Зарплата M1 Lite + ЗУП Stage 2 (ШР GiST, вытеснение, 5-ступ. НДФЛ, МСП 15%, 6-НДФЛ/РСВ/ЕФС-1)
│   ├── conf-construction/            # Строительство ПБУ 2/2008 (46.02), КС-2/КС-3 из FlexCRM vert_construction, удержания ГУ, давальческое М-15
│   ├── conf-holding-vgo/             # Консолидация Холдинга (Elimination_Entity MGMT_ELIM, ICMR, 5 классов ВГО, 91.02.VGO_VAT, URP FIFO)
│   └── conf-resto/                   # Общепит и шов AiResto (смены 23:59:55, ТТК фудкост, инвентаризация ФСБУ 28, монитор ст. 149 НК <= 3 млрд ₽)
├── content-packs/
│   └── ru-baseline-2026/             # Исходники, шаблоны Typst, XSD-маппинги, КС и golden-корпус пакета .atcp v2 РФ
├── contracts/                        # OpenAPI 3.1, FinBridge, AxiomaEntitlementEnvelope v1, Stateless MCP 2026-07-28 схемы
└── tools/                            # pooler_tx_lint, pii_ledger_leak_gate, rls_mutation_suite, canary_lint_gate, vopr_sim, chaos_suite и конвейер ИИ-роя
```

---

## 5. Контрактные швы роста (Trigger-Gated Extensions)

Тяжёлая внешняя инфраструктура изолирована за стабильными интерфейсами с первого дня и активируется строго по измеримым эксплуатационным триггерам (см. [`specs/S01`](specs/S01-database-schema-parity-and-rls-matrix.md), [`specs/S03`](specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) и [`specs/S05`](specs/S05-formal-invariants-golden-tax-and-upstream-prs.md)):

| Технология / Контур | Зафиксированный шов с Дня 1 | Измеримый триггер активации |
|---|---|---|
| **Внешний колоночный OLAP (`DuckDB` / `ClickHouse`)** | Вся аналитика идёт через `SemanticQuery` + инкрементальные `rpt_rollup` в PG 19 / SQLite + крейт `crates/aifina-rs/crates/aifina-olap` | Объём журнала одного холдинга `> 10–50 млн` строк `fin_journal_line` или `p95` многомерной ОСВ `> 1.5 с` |
| **Выделенный брокер событий (`NATS JetStream`)** | Транзакционный Outbox (`sync_outbox` / `cp_aifina_export_cursors`) + коалесценция сигналов `org.radar.signal.v1` | Входящий поток `> 500` финансовых фактов/сек от внешних касс и биллингов |
| **Песочницы сторонних вендоров `RegHub` (`WASI 0.2` / `bwrap`)** | 4-рубежный `KillSwitchSnapshot` (`< 5 мс`) + DB-фенсинг `plg_module_epoch` + `third_party_wasm` (`aifina-wasm-host` на Linux / Windows / macOS) и Linux-only `third_party_isolated_proc` (`bwrap --unshare-net --tmpfs /run`, fail-closed на нативных Win/macOS) | Открытие маркетплейса `RegHub` для загрузки серверного кода независимых внешних разработчиков (Phase 12) |
| **Прямой статус оператора ЭДО / Отчётности ФНС** | Единые порты интеграции со спецоператорами (Диадок / СБИС / Контур / Астрал) и крейт `aifina-crypto-gost` | Достижение коммерчески оправданной базы подписчиков для собственной операторской аккредитации ФНС |
| **Страновые пакеты ЕАЭС/СНГ (`KZ`, `BY`, `UZ`)** | 100% страно-нейтральное ядро (`no_tax_literals`, `ref_jurisdiction`, `party_identifier`, IAS 21 валюты, `.atcp` по юрисдикции) | Подтверждённый коммерческий спрос после релиза базового эшелона `M1` в РФ |

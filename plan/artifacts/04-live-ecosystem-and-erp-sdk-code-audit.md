# Техническая разведка реальной экосистемы Axioma на 2 декабря 2026 года (вокруг AiFina)

> **Режим проверки:** Строго Read-Only (0 созданных/изменённых/удалённых файлов). Все выводы основаны на прямом чтении исходного кода, `git log`, `composer.json`/`pubspec.yaml`, миграций, JSON Schema и аудитов в `/home/vostrikov/projects/*`.

---

## 1. Полная инвентаризация `/home/vostrikov/projects/packages/erp-sdk`

### 1.1 Стек, версии и масштаб реального кода
`axioma_erp_sdk` — **реально написанное, протестированное и прошедшее архитектурный аудит** приватное Dart/Flutter SDK-ядро для двух продуктов: **AiFina** (Serverpod cloud / on-prem box) и **AiResto** (Shelf local Linux POS).

- **Стек и пины (`/home/vostrikov/projects/packages/erp-sdk/pubspec.yaml`, `README.md`):**
  - **Dart `^3.13.0`** · **Flutter `3.47.3`** (CI pin; локально на машине установлен Flutter `3.35.7`, поэтому `python3 tool/preflight.py` честно возвращает FAIL на Flutter-пакетах и не подменяет lockfile)
  - **`melos ^8.9.0`** (единый Dart pub workspace lockfile; отдельный lockfile у нативного плагина анализатора `tools/axioma_lints` на `analyzer 14.4.0`)
  - **СУБД и хранение:** **Drift `2.34.x` + `sqlite3` v3 + `drift_postgres`** — единый типизированный слой поверх **SQLite** и **PostgreSQL 16/17+**; кодогенераторы `Freezed`/`build_runner` осознанно исключены по **D78** (0 builders в `generate`).
  - **Инварианты:** деньги строго `int` в минорных единицах (`BigInt` при промежуточном делении FX, ноль `double`), ставки в `nano`, весь SQL строго изолирован внутри `axioma_data`, темпоральная запись только через `TemporalRepository.supersede()`, обязательная tenant-изоляция (`org_id` предикаты + составные FK + PG RLS).
- **Реестр совместимости (`/home/vostrikov/projects/packages/erp-sdk/versions.yaml`, D34):**
  `sdkVersion: "0.1.0-dev"`, `schemaVersion: 1`, `syncProtocolVersion: 1` (N-1), `pluginManifestVersion: 1` (несовместимость отключает плагин без падения хоста), `aiToolSchemaVersion: 1`, `hardwareDriverVersion: 1`, `installerVersion: 1`, `contentPackVersion: 1` (N-1).
- **Фактический объём кода:**
  - **21 отслеживаемый пакет** (`16` core в `packages/axioma_*` + `5` контрактных в `contracts/axioma_*`) + **1 локальный неотслеживаемый мост** `packages/agentools_bridge`.
  - Суммарно (включая `agentools_bridge` и сгенерированные FFI-биндинги в `axioma_fiscal`): **289 файлов `lib/` (~49 191 LOC)** и **180 тестовых файлов (~27 980 LOC)**. Без сгенерированных FFI-биндингов и `agentools_bridge` — **252 файла `lib/` (~40 400+ LOC)**, **52 межпакетных ребра в AST-графе, 0 циклов**.
  - **98 принятых ADR** (`docs/adr/ADR-013.md` … `ADR-110.md`), **21 исполненный спайк** (`spikes/`), эталонные `examples/example_plugin` и `examples/playground_app`.

### 1.2 Попакетный состав `erp-sdk` (что реально написано)

| Контур | Пакет | Объём (`lib` / `test`) | Что реально реализовано и протестировано |
|---|---|---|---|
| **Contracts (5)** | `axioma_contracts` | 29 ф. (2 191 LOC) / 5 ф. | Базовые типы (`Money`, `BusinessDate`, `Clock`, `Result`, ULID), фасеты контекста (`Authz`, `Sync` и др.), строгий semantic ABI baseline. |
| | `axioma_module_api` | 3 ф. (468 LOC) / 3 ф. | Нормативный парсер и валидатор манифестов плагинов и вкладов. |
| | `axioma_dev_runtime` | 3 ф. (878 LOC) / 2 ф. | `FakeAxiomaContext` для изолированного тестирования модулей. |
| | `axioma_cli` | 4 ф. (845 LOC) / 3 ф. | Сборка/проверка плагинов, защита от symlink/path-escape, интеграция с `dart_apitool 0.23.2`. |
| | `axioma_dev_sdk` | 1 ф. (7 LOC) / 2 ф. | Meta-BoM с точными пинами 4 контрактных пакетов для разработчиков модулей. |
| **Core & Data (4)** | `axioma_utils` | 14 ф. (1 190 LOC) / 9 ф. | Checked integer/BigInt/Decimal математика, округления (`halfUp`/`halfEven`), RFC 8785 canonical JSON, безопасный AST-вычислитель выражений. |
| | `axioma_events` | 7 ф. (319 LOC) / 4 ф. | In-process шина событий с привязкой к owner и детерминированным `unload(owner)`. |
| | `axioma_core` | 24 ф. (2 088 LOC) / 8 ф. | DI/Riverpod-контейнеры, lifecycle supervisor с обратным cleanup и drain (ADR-108), `CommandSpec`, `IdempotencyMiddleware` с fingerprint v1 (ADR-109). |
| | `axioma_data` | **67 ф. (12 117 LOC) / 36 ф. (7 399 LOC)** | Единственный владелец SQL (SQLite + PG). Разделён по ADR-110 на 4 границы: `CommandStore` (`cmd_receipt`), `WorkPersistence` (durable jobs/fencing), `ReportingPersistence` (`SemanticQuery` + rollups + covering indexes), `DeploymentPersistence` (`ModeMigration` fenced cloud↔box ETL). Включает `TemporalRepository.supersede()`, tenant RLS/predicates, отдельный `AuthorizedDataAccess` без capability escape. |
| **Finance, Tax & RegContent (3)** | `axioma_tax` | **25 ф. (4 568 LOC) / 29 ф. (4 632 LOC)** | Чистый налоговый движок (ноль захардкоженных стран/ставок), темпоральный резолвер с bounded LRU (p99 ~4.1 мс), property-тесты и побайтово идентичный golden suite на SQLite и PG. |
| | `axioma_finance` | **11 ф. (2 277 LOC) / 8 ф. (948 LOC)** | Двойная запись Главной книги (`Ledger.post`, `SimplePostRequest`, `ReverseRequest` сторно с переворотом сторон и замороженными версиями счетов, `PeriodCloseService` soft/hard close, `VatCalculator`, `BalanceProjection`, exact-date FX, D58/ADR-106 tax candidate pinning). |
| | `axioma_regcontent` | 12 ф. (2 062 LOC) / 10 ф. (1 552 LOC) | Верификатор и установщик регуляторных пакетов: 4-ролевой **Ed25519 TUF** (`root/targets/snapshot/timestamp`), pure-Dart потоковый ZIP с лимитами распаковки, dry-run + golden проверка в транзакции `supersede()`, `RegulatorySubscriptions`, anti-rollback floors. |
| **Security, Sync, Plugins, AI, UI, POS (9)** | `axioma_authz` | 13 ф. (3 152 LOC) / 12 ф. (2 391 LOC) | Deny-by-default PDP, snapshots, lowering предикатов в SQL (`PDP == RLS`). |
| | `axioma_sync` | 5 ф. (981 LOC) / 5 ф. (946 LOC) | Протокол синхронизации (батчи до 100 items / 4 MiB, acks 64 KiB, parking, fencing). |
| | `axioma_plugins` | 9 ф. (617 LOC) / 3 ф. (620 LOC) | Статически компилируемые плагины, org-scoped активация и восстановление после сбоя cleanup. |
| | `axioma_mcp` | 7 ф. (1 025 LOC) / 4 ф. (693 LOC) | `HostMcpRegistry`, единый PEP, привязка подтверждений (Tier 1/2/3) к tool/tenant/actor/hash аргументов/ревизии ресурса. |
| | `axioma_assistant` | 6 ф. (1 297 LOC) / 7 ф. (1 018 LOC) | AI-оркестратор с frozen write scope, бюджетами и durable `AssistantPendingActions` (`queueOffline`). |
| | `axioma_router` | 2 ф. (140 LOC) / 3 ф. | Семантический резолвер навигационных интентов с проверкой tenant/PDP. |
| | `axioma_ui` | 13 ф. (2 046 LOC) / 7 ф. | Компилятор **AXF v1** (YAML → `reactive_forms`), пайплайн дизайн-токенов **DTCG 2025.10**, OSS-first грид на 100k строк (`trina_grid` + `fl_chart` вместо коммерческого Syncfusion по D43). |
| | `axioma_fiscal` | 12 ф. (8 688 LOC) / 9 ф. (1 476 LOC) | Durable FSM фискализации 54-ФЗ с обязательным reconciliation до ретрая + FFI-биндинги официального ATOL SDK. |
| | `axioma_receipt` | 3 ф. (460 LOC) / 2 ф. | Очередь печати чеков/бегунков (`PrintAccepted` ≠ `PrintConfirmed`, manualRecovery при отзыве прав). |
| **Untracked Bridge** | `agentools_bridge` | 26 ф. (1 775 LOC) / 9 ф. (649 LOC) | Локальный мост/conformance-адаптер к `edufy/.private/agentools-platform`. |

### 1.3 Статус фаз, спайков, октябрьского аудита и коммитов
- **Фазы `ERP-IMPL`:** Все **9 фаз (67 items)** в рамках SDK scope полностью завершены и архивированы **28.09.2026** (финальная приёмка `P9.3`). В коммите `2057652` рабочий план выведен из git-дерева (симлинк `plans -> ~/.local/share/swissknifeman/workspaces/axioma/projects/erp-sdk/plans`).
- **Спайки (`spikes/` — 21 директория):** **Все 21 подтверждены (PASS в рамках PoC)**: `sp1_mcp_dart` (`mcp_dart 2.4.2`), `sp2_namespace` (org isolation SQLite==PG), `sp3_querybuilder` (Drift typed DSL без raw SQL), `sp4_rounding`, `sp5_reversal` (нулевой вклад сторно), `sp6_eventbus`, `sp7_riverpod_scope` (Riverpod 3 в чистом Dart), `sp8_llm_provider` (адаптеры GigaChat `api.giga.chat` и YandexGPT), `sp10_temporal`, `sp11_resolver_latency` (p99 = 4.13 мс при лимите 10 мс), `sp12_rls` (96 000 проверок `PDP == RLS`), `sp13_pdp_latency`, `sp14_grid` (принят MIT `trina_grid` + `fl_chart`, Syncfusion отклонён из-за лицензии), `sp15_tokens` (DTCG 2025.10), `sp16_i18n`, `sp17_semantic_perf` (вынесен в `tools/perf` + покрывающие индексы в `3177814`), `sp18_pdp_inject` (паритет человек/MCP в `SemanticQuery.run`), `sp19_orchestration`, `sp20_explanation` (1 000 trace-наборов и 90 инъекций без неожиданных записей), `sp27_obs_sink` (OTel-free кольцевой буфер с ULID correlationId), `sp_ui_1_axf`.
- **Октябрьский аудит и ноябрьский CI-hardening (`audits/2026-10-08/`, коммиты `c739fba`..`2d9604c`):**
  - 08.10.2026 проведён полный аудит (`17` замечаний `AUD-01..AUD-17`: 4 P1, 10 P2, 3 P3, 0 P0) и **тут же исполнен в коде** (`implementation.md`, `ADR-108`, `ADR-109`, `ADR-110`): введён атомарный `CommandStore` с тремя режимами завершения, закрыт capability escape в `AuthorizedDataAccess`, общая приватная библиотека `axioma_data` сокращена на **32.5%** (`7 522 → 5 074` LOC), ускорены scoped-чтения `regcontent` в **26–114 раз** (на 100k записей: SQLite `781 мс → 8.37 мс`, PG `953 мс → 35.76 мс`), добавлен экспорт и сравнение скомпонованной SQLite и PG схемы в CI (`47a829c`), парные замеры SP-17 (`7985dac`), а в PR #2 (`2d9604c`) закрыт canonical JSON CI.
  - **Подтверждённые тесты и покрытие (H10):** **809 PASS** на native Dart + SQLite + PostgreSQL 17.10 (плюс property и 14+14 tax golden тестов). Фактическое покрытие критических пакетов (при пороге 90%): `axioma_tax` **95.72%**, `axioma_data` **93.72%**, `axioma_receipt` **93.57%**, `axioma_finance` **92.94%**, `axioma_authz` **91.29%**, `axioma_fiscal` **91.07%**.
- **Что в `erp-sdk` НЕ готово / ждёт внешних гейтов:**
  1. **Окружение Flutter:** локально нет pinned `Flutter 3.47.3`, поэтому локальный запуск Flutter-виджетов (`axioma_ui`, `playground_app`) и CLI `dart_apitool` (H10 full) требует CI/контейнера с точным SDK.
  2. **Релизная автоматизация (`release.yaml`, `export_contracts.yaml`, `compat.yaml`):** явно помечены как `PENDING D30` (no-op до выхода первых релизов хост-продуктов).
  3. **Отложенные внешние продуктовые гейты (`docs/contracts/aifina-readiness.md`, `docs/backlog/*.md`):**
     - `D64`: реальные билды AiResto и проверка восстановления на физическом фискальном оборудовании АТОЛ (HIL).
     - `D67`: репозиторий издателя `RegHub` (пока только дизайн P2, код 0/8) и юридически выверенный production-пакет `.atcp` (`X5`).
     - `D68`: продуктовые приёмки самого хоста **AiFina** (`M3.1–M3.12`), реальный импорт 1С (`SP-24..26/30` с проверкой ОСВ и нулевым `suspense_balancing`/`suspense_unmapped`), продуктовые учения `cloud ↔ box` cutover (RPO/RTO).
     - `D70` (16h soak/restore на проде), `OQ-3` (решение владельца по шифрованию БД at-rest), `FxRevaluation` (возвращает `unsupported` без записи — отложен на `v1.1`).
  4. **Сами репозитории `/home/vostrikov/projects/aifina` и `/home/vostrikov/projects/airesto`:** содержат только проектную документацию и исследования (`first commit` + перенос планов в workspace `axioma`), **исполняемый код хостов AiFina и AiResto ещё не начат**.

---

## 2. Полная картина экосистемы Axioma на декабрь 2026 года

### 2.1 Реальное разделение технологических стеков
К декабрю 2026 экосистема Axioma кристаллизовалась в **два чётко разграниченных полюса** с типизированными мостами между ними:

1. **Основной облачный SaaS / Digital Office / EdTech полюс (`Edufy`, `FlexCRM`, будущая `FlexCMS`, облачный Management Plane `AiResto`):**
   - **PHP `8.6.0`** (вышел 19.11.2026) + **Laravel `^13.0` / `^13.44`** (25.11.2026, фиксы депрекаций PHP 8.6) + **`brick/math ^1.0`** + **Filament 5**.
   - **PostgreSQL `19.0`** (вышел 19.11.2026: нативный `DEFAULT uuidv7()`, `WAIT FOR LSN`, `REPACK CONCURRENTLY`, расширения `btree_gist`, `ltree`, `pgvector`; важная Docker-особенность PG 18/19 — volume строго `/var/lib/postgresql`, `PGDATA=/var/lib/postgresql/19/docker`).
   - **Рантайм:** синхронный **Nginx + PHP-FPM** (без `PDO::ATTR_PERSISTENT` и **без Laravel Octane / Fibers**, т.к. `tenant` v1 жёстко блокирует конкурентный вход ради poison-safety), а все долгоживущие SSE/WS потоки выносятся в **Centrifugo `>=6.9` / Laravel Reverb / Node 26 / Rust `agenthub`**.
   - **Node.js `26.13.1` LTS («Lithium» + `libatomic1`):** Vue 3.5, TipTap 3.34, Hocuspocus v4 (`vaulter-collaboration`), Univer OSS 1.5.2 (`vaulter-sheets`), OOXML CLI (`vaulter-editor-pro`).
   - **Rust Edition 2024 (`rustc 1.99.1`, Axum 0.8, `bwrap`):** сайдкар `agenthub`.
   - **Python `3.12`:** offline OCR воркер `knowkit-worker` (Docling + Tesseract EN/RU).
2. **Финансово-учётный и Offline-POS полюс (`erp-sdk` → `AiFina` + Operational Plane `AiResto`):**
   - **Dart `^3.13.0` + Flutter `3.47.3` + Drift (SQLite v3 / PostgreSQL)** + **Serverpod** (облако/коробка AiFina) / **Shelf** (локальный сервер точки AiResto).
   - **Почему два стека не конфликтуют:** `audits/2026-10-08` в `erp-sdk` прямо подтвердил, что переписывание `erp-sdk` или смена стека не обоснованы — для двухуровневого SQLite↔PG offline-first POS, кроссплатформенного desktop/web/mobile финансового клиента и строгого целочисленного GL/налогового ядра связка Dart/Flutter/Drift идеальна, а интеграция с PHP-облаком идёт по каноническим JSON/HTTP/Outbox/MCP контрактам (`billium_contracts` на Dart, `FederatedModuleContract`, `SyncQueue`).

### 2.2 Статус всех 23 пакетов в `/home/vostrikov/projects/packages/` (+ `controllm`)

| Категория | Пакеты и их реальный статус на 02.12.2026 |
|---|---|
| **Каркас и шасси** | • **`packman` (`v0.1.2`, 8 субпакетов, prod-ready):** единый хребет всех PHP-пакетов (4-уровневый DAG, `#[Api]/#[Spi]/#[Internal]`, `SchemaSet`, zero-DB `PluginGraphCompiler` с сортировкой Кана, RFC 9457, **16 статических гейтов** `bin/packman gate`).<br>• **`corex` (`2.0.x-dev`, 22 пакета + `flex/crm`):** по итогам аудита (`13_Архитектурный_Аудит_Экосистемы_Axioma.md`) **Стратегия C (9.25/10)** заморозила тяжёлые L2-модули `corex` (`access`, `tenancy`, `custom-fields`, `search`, `workflow`, `flex/crm`; в `flexcrm/composer.json` стоит `"conflict": {"axiomasoft/corex": "*"}`), перенеся только чистые L1-примитивы в новое шасси **`flex-*`** (`flex-kernel`, `flex-wire`, `flex-outbox`, `flex-runtime`, `flex-sdk`, `flex-testing`). |
| **Изоляция и права** | • **`tenant` (`1.0.x-dev`, 4 пакета):** L1 `tenant-postgres` (DB-per-tenant с маркером `public.tenant_binding` и проверкой `NOBYPASSRLS`) и `laravel-scoped`, L2 через `ExtensionRef` + `Facility`.<br>• **`azguard` (`2.0.x-dev`, 5 пакетов, 506 тест-файлов):** 7-стадийный fail-closed движок авторизации + компиляция SQL AST `Visibility::visibleTo()`. |
| **Монетизация, Биллинг и Коммерция** | • **`billium` (Pre-`v0.1.0` RC, коммит `535a5b2` от 02.12.2026):** PHP `^8.6` ONLY + Laravel 13 + **PG `>=19` ONLY**. 4 пакета (`contracts`, `core` из 8 модулей, `server` с 24 маршрутами `/billium/v1/*`, `testkit`) + **`contracts-dart`**. **151 таблица `billium_*`**, все записи в ledger строго через **20 `SECURITY DEFINER` процедур PG**, 8 групп RLS на `SET LOCAL` GUC без `tenant_id`, 22-ранговый DAG блокировок, спека `2026-12` с нативным юнитом `token`.<br>• **`billium-reconcile` — ЧТО ЭТО ТАКОЕ:** это **НЕ отдельный пакет**, а **detached git worktree** репозитория `billium` (`gitdir: .../billium/.git/worktrees/billium-reconcile`, стоит на том же HEAD `535a5b2`), созданный 02.12.2026 для криминалистической сверки (`PR #2`, `docs/audit/local-origin-reconciliation.md`) старой локальной истории (`4672f90`) со свежим PHP 8.6 / PG 19 импортом (`4eec488`). В ходе сверки 1 101 файла и 151 таблицы был найден и исправлен в `2a3f89f` реальный баг **`BC-ENV-38`** (округление commitment subtotal до расчёта эксклюзивного налога).<br>• **`tariffler` (Active WIP, 4 пакета, 29 таблиц `trf_*`):** битемпоральные тарифы (`tstzrange`+`int8range`), ортогональные слоты (`slot='plan'`, `slot='app:accounting'`), `SeatOccupancy`, `StorageGauge`, квоты и overage.<br>• **`controllm` (Spec Frozen в Edufy Phase 2, PHP `^8.6` + PG 19):** Ed25519 тарифные карты ИИ, двойная BCMath-оценка (COGS + кредиты, ноль `float`), clamping токенов, 15-состояний ledger с PG-триггером, мост в `Tariffler`.<br>• **`commerz` (`v0.1.0`, 12 пакетов, 113 таблиц `cmz_*`):** headless e-commerce и B2B-коммерция (`Catalog`, `Inventory`, `Pricing`, `Promotions`, `Sales`, 3-стадийные КП `B2bQuotes`). |
| **Цифровой офис и коммуникации** | • **`vaulter` + 4 сателлита (`vaulter-collaboration`, `vaulter-sheets`, `vaulter-editor-pro`, `vaulter-ai` — 76 таблиц `v_*`):** CAS-хранилище с шифрованием `XChaCha20-Poly1305` и ClamAV `>=1.5.5`, CRDT совместное редактирование Hocuspocus v4 (`strict_profile` для Человек+ИИ), таблицы Univer 1.5.2, DOCX review/tracked changes, безопасный Office SDK v1 (`prepare → approve → commit`).<br>• **`chatom` (RC/1.0, MIT, 5 382 теста, 36 таблиц):** корпоративный мессенджер, треды, форум, типизированные AI-узлы.<br>• **`sockit` (`0.1.x-dev`, 5 пакетов):** headless лента постов/групп/реакций.<br>• **`loqum` (`main` от 02.12.2026):** голосовой/аудио STT-шлюз с персистентными квитанциями сегментов и границей раскрытия для Chatom.<br>• **`botkit`** (PHP фреймворк чат-ботов, hardening `0.1`), **`themeon`** (`v0.1.1`, TS цветовая/токенная система со Stryker mutation testing). |
| **AI Runtime, RAG, MCP и Egress** | • **`agenthub` (`v0.1.0`, 7 Rust crates, PG 17):** пул подписок и CLI-агентов (`grok`, `codex`, `agy`, `claude`, `gemini` + OpenAI HTTP fallback с обязательным прайсингом), планировщик квот **PAMWS** (5ч/7д), изолированный `bwrap --unshare-net` парсер тяжёлых `.xlsx/.xls/.xlsb/.xml/.gge` (`calamine`) и валидатор стройсмет РФ **421/пр** на `rust_decimal`.<br>• **`agentools` (`edufy/.private/agentools-platform`, 6 PHP + 2 Dart):** внутренний AI Agent Runtime (`ToolPort`, 2-шаговый HITL `ConfirmationService`, идемпотентность, бюджеты, защита от утечек `DisclosurePolicy`; ждёт bump с Laravel 12 на 13).<br>• **`knowkit` (11 PHP + Python Docling OCR, 64 таблицы):** иммутабельный мульти-тенантный RAG (`pgvector` + FTS + R0/R1/R2 дистилляция + проверяемые цитаты + `catalog_mounts`) и **`knowkit/mcp-bridge`** — единый **Stateless PHP MCP сервер** (нормализуется под канонический стандарт **MCP `2026-07-28`** без сессий, с заголовками `Mcp-Method`/`Mcp-Name`, запретом `tenantId`/`actorId` в аргументах LLM и MRTR `input_required`).<br>• **`proxyma` (2 PHP, 32 таблицы `pxm_*`):** управляемый внешний HTTP egress (GCRA-бюджеты, circuit breakers, SSRF IP-pinning и атомарный **Joint Claim** с биллингом в одной PG TX).<br>• **`perplexity-web-mcp`** (MCP-сервер верификации внешних фактов) и **`swissknifeman` (`v0.36.0`)**. |

### 2.3 Выявленные межпакетные блокеры выравнивания (Phase 00 Alignment)
В аудитах FlexCRM и Edufy уже вскрыты и расписаны в виде чистых Upstream-PR восемь стыковочных блокеров PHP-экосистемы: (1) подъём верхней границы `"php": ">=8.4 <8.6"` до `"<8.7"` в 11 пакетах ради совместимости с `billium`/`controllm` (`^8.6`); (2) апгрейд `agentools/platform-laravel` и `knowkit/laravel` с Laravel `^12.0` на `^13.0`; (3) выравнивание под PG 19 + `Billium PR-0` (уход от хардкода `public.billium_*` через `SchemaQualifier`); (4) выравнивание `packman 0.1.2` и `brick/math ^1.0`; (5) слияние 3 worktrees в `tariffler`; (6) защита `packman.schema.auto_load_migrations = false` в 5 провайдерах (`S21`); (7) фиксация FPM + внешний SSE relay; (8) безопасный `SearchPathSpec` в `tenant` и 8-файловые фиксы UUID тенантов в сателлитах `vaulter-*`.

---

## 3. Все существующие контракты и точки интеграции с `AiFina`

За последние месяцы вокруг ещё не написанного хоста `AiFina` в соседних проектах уже выстроены **4 реальных контрактных моста**:

### 3.1 `Billium` (`packages/billium`) — шов AR Subledger → AiFina GL (`FinBridge`)
- **Архитектурная аксиома:** `Billium` — это строго субконто дебиторской задолженности (AR subledger), он **никогда** не пишет проводки Главной книги (GL) и не хранит план счетов. Счета и проводки выбирает исключительно принимающая система (`AiFina`).
- **Реальный PHP-код (`packages/core/modules/platform/src/{Contracts,Data,Internal}/Accounting/*`, док `docs/contracts/accounting-facts.md`):**
  - Интерфейсы `#[Api] AccountingMapper` (`map()`, `toFinBridge()`) и `#[Spi] AccountingConsumer` (`acknowledgeDelivery()`, `apply()`, `quarantine()`), плюс расширение `AccountingExportExtension` поверх outbox.
  - `AccountingFactMapper::toFinBridge()` **принудительно вырезает** из верхнего уровня метаданных любые поля проводок (`debitAccount`, `creditAccount`, `journalLines`), чтобы источник не мог навязать корреспонденцию счетов.
  - **5 категорий / 10 непересекающихся видов фактов (`billium.accounting.fact.v1`):**
    1. `cash_in` (`payment.captured`) — строго один факт на подтверждённый эффект провайдера (не умножается на число погашенных счетов!).
    2. `cash_out` (`refund.succeeded`) — подтверждённый возврат денег.
    3. `receivable` (`invoice.issued`, `credit_note.issued`, `write_off.recorded`) — начисления/корректировки долга со ссылкой `originalFactRef`.
    4. `noncash_allocation` (`allocation.applied`, `allocation.reversed`) — неденежное распределение платежа по обязательствам.
    5. `noncash_exposure` (`exposure.over_refund`, `exposure.over_capture`, `exposure.discrepancy`) — расхождения и переплаты возвратов (`linkedCashFactRefs`, без задвоения `cash_out`).
  - **Детерминированный `sourceFactRef` (`fact:<kind>:<32 hex>` от канонического SHA-256 экономического эффекта):** гарантирует идемпотентность в GL при любых ретраях доставки и дублях вебхуков. Неизвестные `schemaVersion` уходят в безпотерьный карантин (`QuarantinedFactRecord`).
  - **Готовый Dart-клиент (`billium/packages/contracts-dart`, `billium_contracts v0.1.0`, Dart `^3.13.0`):** шарит спеки `2026-12` и conformance-векторы с PHP, реализует RFC 8785 JCS, SHA-256 digests и `BigInt` `Money`/`MoneyMath` (ноль `double`) — готов к прямому подключению в Serverpod-бэкенд `AiFina`!
  - **Дополнительно из `Edufy` (`specs/05`):** для `Billium` уже спроектирован **PR-2** с российскими закрывающими документами (`DocumentType::Act`, `DocumentType::UniversalTransfer` — УПД, `issueClosingDocument()`).

### 3.2 `FlexCRM` (`/home/vostrikov/projects/flexcrm`) — РЕАЛЬНО НАПИСАННЫЙ код интеграции с AiFina
`FlexCRM` на 02.12.2026 активно пишется в коде (коммит `4456f1ec`, закрыты фазы `E1.4–E2.3`), и в нём **уже реализованы и покрыты тестами** три контура стыковки с `AiFina`:

1. **Экспорт фактов центрального биллинга и сверка счёта 62 (`modules/central/SaasBilling/*` + `contracts/central/aifina-accounting-fact.v1.schema.json`):**
   - Таблицы в схеме `billing` с PG RLS: `billing.cp_aifina_facts`, `billing.cp_aifina_export_cursors`, `billing.cp_aifina_reconciliation_runs`.
   - Контракты `AiFinaExportPort` (`PRIMARY_CONSUMER = 'aifina_gl_primary'`, `PUSH_CONSUMER = 'aifina_gl_push'`) и `Account62ReconciliationPort`.
   - Push-паблишер `AiFinaEventPublisher` (событие `billing.aifina.fact_emitted`, аудит `aifina_fact`) и HTTP-контроллер `AiFinaExportController`:
     - `GET /api/v1/aifina/facts` (курсорное чтение под PG advisory lock);
     - `POST /api/v1/aifina/cursors/ack` (фиксация `last_acked_seq`);
     - `GET /api/v1/aifina/reconciliation/account-62` (автоматическая сверка оборотов и сальдо счёта 62!).
2. **Федеративное встраивание AiFina как `first_party_sibling` в единый цифровой офис (`packages/sdk/src/FederatedModuleContract.php`, `PlacementSurfaceMode`, `AppPlacementDescriptor`):**
   - В SDK FlexCRM `AiFina` (бренд `iFina`, канонический slug `aifina`) зафиксирована как главный эталон **`first_party_sibling`** — отдельного out-of-process продукта со своей собственной БД!
   - Коммерческий тарифный слот в `Tariffler`: **`slot = 'app:accounting'`**.
   - Правило изоляции (`ADR-N24`, `CF-22`): `AiFina` никогда не лазит напрямую в БД тенантов CRM; взаимодействие идёт строго через UI-слоты единой оболочки (`federated_sibling_shell`: `aifina.nav.accounting`, вкладка сделки `aifina.deal.invoices` → `remoteEntry.js`), права `aifina.*`, подписанные делегированные вызовы `flex-wire`, outbox/cursor sync и федерацию удалённых MCP-тулов с пиннингом JCS SHA-256 хэшей схем (`pinnedMcpTools()`).
   - **Жёсткий AI-guardrail (`modules/ai/AgentRuntime/.../CanonicalToolRegistry.php`):** в v1 FlexCRM любые тулы с префиксом/сегментом `aifina` физически блокируются в общем реестре CRM-агентов (запрет прямых финансовых мутаций общим CRM-ботом).
3. **Кадровый табель и строительная вертикаль → AiFina:**
   - В `modules/crm/Attendance/.../attendance-tables.sql`: таблица батчей выгрузки расчёта ЗП `att_payroll_export_batches` содержит `CHECK (target_system IN ('aifina', '1c_zup_enterprisedata', '1c_zup_xlsx'))`.
   - В спеке `vert_construction` (`11_Архитектура VerticalHost и vert_construction.md`): подписанные акты КС-2 и справки КС-3 (уже рассчитанные под **ставку НДС 22% с 01.01.2026 по 425-ФЗ** в копейках `bigint`) ставятся под Legal Hold 402-ФЗ и публикуют финансовое событие в Billium / AiFina.

### 3.3 `AiResto` (`/home/vostrikov/projects/airesto/docs/03_Dev/*`) — трёхконтурная развязка и Sync-контракт
- **Ключевое архитектурное изменение (`ADR-006 Двухконтурность`):** в AiResto введён **третий контур — Management Plane на PHP** в облаке (владеет иерархией ресторанной сети, публикацией меню, сетевым RBAC и биллингом Network). Вариант «засунуть сетевое управление ресторанами внутрь AiFina» официально **отклонён** — мандат AiFina очищен и сохранён строго как «финансовый консолидатор и управленческий учёт (полный P&L с ФОТ и арендой)».
- **Сверенные контракты `AiResto ↔ AiFina` (`API_Endpoints (AiResto).md` §3, `Integrations (AiResto).md`):**
  1. **Регистрация точки:** отдельный отзываемый `deviceKey` AiFina (`Authorization: Bearer <deviceKey>` + `X-Point-Id`, не смешанный с ключом Management Plane). Для bundle-клиентов (AiResto + AiFina) включается `auto_post_sync = true` (авторазнесение выручки в журнал AiFina без ручного аппрува).
  2. **Sync-push (`POST /api/v1/sync/batch`, конверт `SyncItem` по `erp-sdk`):**
     - `payment.closed` (выручка точки + `refund_ref` self-FK на исходный платёж для возвратов по ADR-007);
     - `shift.closed` (`openingCashMinorUnits`, `totalsByMethod`, `zReportRef` — автосверка кассовой смены с проводками в AiFina);
     - `order.archived` (сырьё для аналитики чеков в `sync_inbox.payload`, проводок не создаёт; структура `items[]` помечена как pending детализация).
  3. **Catalog-pull (`GET /api/v1/catalog/delta?since=<ULID>`):** дельта-синхронизация справочников/цен с правилами LWW.
  4. **Мост в 1С (решение D5):** прямой обмен `Dart ↔ 1С` в AiResto отвергнут; вся выгрузка финансов в 1С делегирована `AiFina` (`POST /export?format=1c`).

### 3.4 `Edufy` (`/home/vostrikov/projects/edufy`)
- Монорепо из 14 Laravel-сервисов на ветке `acceptance/core-and-packs`. Прямой интеграции с `AiFina` в продуктовых модулях Edufy нет (упоминается только в `.private/agentools-platform` фикстурах и бенчмарках копеек), однако именно Edufy проработал контракты `ControLLM`, `Tariffler` PR-1..7 и `Billium` PR-0..2 (включая Акты и УПД), которые напрямую обогащают экосистему вокруг AiFina.

---

## 4. Новые возможности экосистемы и ИИ-разработки за последние 5 месяцев (июль → декабрь 2026)

По сравнению с июльским замыслом `AiFina` (`2026.07.27-AIFINA`), за август–ноябрь 2026 года у владельца появилась качественно иная инженерная реальность:

1. **Фундамент `AiFina` уже построен и верифицирован в `erp-sdk`:**
   - Вместо проектирования с чистого листа в наличии готовое Dart-ядро на ~49k строк с 809 зелёными тестами на SQLite и PG, покрытием >91–95% критических модулей, двойной записью GL, сторно, закрытием периодов, чистым темпоральным налоговым движком, Ed25519 TUF-доставкой регуляторного контента, детерминированной `cloud ↔ on-prem box` миграцией организаций (`ModeMigration`), offline-лицензированием (`it7-bootstrap/1`), компилятором форм AXF v1 и MIT-гридом `trina_grid` на 100 000 проводок.
2. **Кардинальная разгрузка скоупа `AiFina` за счёт готовых пакетов и сайдкаров Axioma:**
   - **Биллинг и монетизация самой AiFina + учёт AI-токенов:** не нужно писать внутри AiFina биллинг подписок, эквайринг, расписания списаний и тарификацию LLM — это полностью закрывают `Billium` + `Tariffler` (`slot='app:accounting'`, подписки на `RegulatorySubscriptions`) + `ControLLM`, а в саму AiFina прилетают чистые идемпотентные факты через `AccountingMapper` и готовый Dart-пакет `billium_contracts`.
   - **Тяжёлый парсинг выписок/первички и OCR без галлюцинаций:** в июле разбор кривых Excel/XLSB/XML/PDF и сканов счетов пришлось бы городить с нуля. Теперь есть готовый Rust-сайдкар **`agenthub`** с `bwrap --unshare-net` песочницей, `calamine`/`quick-xml` парсером с аудитом формул и пулом подписок LLM (PAMWS-квоты), плюс **`knowkit`** с Python `Docling + Tesseract` offline OCR, `pgvector` и проверяемыми цитатами R0/R1/R2 (идеально для справочно-правовой базы ПБУ/ФСБУ/НК РФ с нулевой толерантностью к выдумкам).
   - **Юридически значимый архив первички (402-ФЗ):** готов `Vaulter` с CAS, `XChaCha20-Poly1305` и `NodeDeletionGuard` (HTTP `423` Legal Hold на 5/50 лет).
   - **Чёткое место в цифровом офисе (`FlexCRM` + `AiResto`):** AiFina официально оформлена как федеративный `first_party_sibling` (`iFina` / `aifina`), встраиваемый в сделки CRM, принимающий расчёты счёта 62, зарплатные ведомости и кассовые смены `AiResto`, но избавленный от чужеродной CRM- и ресторанно-сетевой операционки.
   - **Актуализированные стандарты конца 2026 года:** учтена налоговая реформа РФ с **01.01.2026 (НДС 22% по 425-ФЗ + УСН 5%/7%)**, канонический **Stateless MCP `2026-07-28`** (с MRTR `input_required` и JCS-пиннингом схем) и релизы **PHP 8.6.0 / PostgreSQL 19.0**.
3. **Промышленная фабрика ИИ-разработки (`SwissKnifeMan v0.36.0` + `mAInd` + рои агентов + жёсткие гейты):**
   - Вырос провайдеро-независимый оркестратор **`swissknifeman` (`v0.36.0`, 209 скиллов)** с нативной интеграцией **Antigravity, Claude Code, Codex, Cursor и Grok**, плагином `planner`, оркестратором `conductor`, fail-closed ревью-гейтами, защитой `security.safe-dirs`, графовой памятью **`mAInd` + Serena** и аналитиком уроков `analyst`.
   - Сложился жёсткий стандарт **машинной приёмки без доверия словам ИИ**: AST-проверка ацикличности зависимостей, запрет продуктовых литералов в ядрах, автоматическое сравнение SQL-схем SQLite↔PG и fresh-install PG 19 дампов, кросс-языковые conformance-векторы (PHP/Python/Dart), контроль SHA-256 исходников во время замеров покрытия (`H10`) и криминалистическая сверка историй (`billium-reconcile`), отлавливающая копеечные граничные ошибки округления до продакшена.

---

## 5. Прямая ревизия репозитория `/home/vostrikov/projects/packages/agentools` и `erp-sdk/packages/agentools_bridge`

Дополнительная прямая вычитка самостоятельного репозитория `~/projects/packages/agentools` (помимо копии в `edufy/.private/agentools-platform`) и `erp-sdk/packages/agentools_bridge` зафиксировала ключевые факты для Сессии 2:

1. **`packages/agentools` — полноценный двуязычный (PHP + Dart) протокольный движок (`spec/v1` + `MCP 2026-07-28`):**
   - Содержит эталонный PHP SDK (`php/` + `packages/agentools-{core,postgres,laravel,model-adapter,sdk-bridge,testing}`), нативный Dart SDK (`dart/agentools` — `package:agentools/agentools.dart`, `platform_models.dart`, `agentools_testkit.dart`, без зависимостей от Flutter и `mcp_dart`) и транспортный компаньон `dart/agentools_mcp_dart` (`McpDartTransport`), а также расширения `extensions/{chatom,filament,knowledge,loqum,scheduler}`.
   - Проходит **213 / 213 векторов конформности (`0 fail`)** на обоих языках (`conformance/reports/dart-levels.md` и `php-levels.md`: `L1 = 126`, `L2 = 56`, `L3 = 31`, плюс JCS-оракул `jcs-parity.json` и отторжение 51 мутанта `p6.2-admission.md`).
   - Ключевые примитивы: `ToolPort`, 4-строчный `ToolDescriptor` (`Purpose / Call when / Required arguments / Example`, `ActionProfile` в `_meta["dev.agentools/action"]`, `DescriptorDigest` против `DescriptorDrift`), двухфазный `ConfirmationProtocol` (`Proposal`, `prepare → edit [re-prepare successor] / reject / commit` под `PermissionCommitAuthorizer`), линейный оркестратор саг `ScenarioRunner` (до 64 шагов, `when`, `input_map`, обратные `compensate` по единому `runId`), `IdempotencyCoordinator`, `EventStore`/`ActionJournal`, `SqlEventStore`/`SqlIdempotencyStore`/`SqlConfirmationTokenStore`, бюджеты `256 KiB` args / `1 MiB` result / `2 MiB` event и строго proposal-only `ModelTransport`.
2. **Состояние `erp-sdk/packages/agentools_bridge` и `examples/example_plugin` (отправная точка для `Phase 00`):**
   - `agentools_bridge` сейчас не отслеживается в Git `erp-sdk`, декларирует только `declared_level: L1` (`spec_rev: 2026-08`), пиннит устаревший `sqlite3: ^2.9.0` (конфликтующий с `sqlite3: ^3.5.0` ядра), использует отдельную `BridgeDatabase` мимо `axioma_data`, хранит `_pendingToken` в памяти `ErpToolCoordinator` и содержит остатки ресторанного сценария (`'summary': 'Create order'`, `voice_order_orchestrator.dart`).
   - Публичный DX стороннего модуля в `erp-sdk/examples/example_plugin/lib/example_plugin.dart` сейчас опирается на сырую JSON-строку `_manifest` и нетипизированный `Object? payload` без fluent-билдеров страниц/справочников/документов и без типизированного Query DSL — обе задачи вынесены в целевые исследования `plan/research/16` и `plan/research/17`.
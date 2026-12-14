# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Polyglot Platform & Interop Architect, проектировавший многоязычные корпоративные пакетные экосистемы **PHP + Rust** (с опытом **Signed HTTP/UDS Services + Thin Client Bridges**, **Spec-First Dual Implementation + Conformance Runners**, **PHP FFI / `ext-php-rs`**, **WASM Component Model / Extism из PHP**, **OpenAPI/JSON Schema/JCS codegen** и управления мульти-репо зависимостями).

Провести предельно глубокое инженерно-архитектурное исследование по теме **«Архитектура базового мета-пакета `axiomasoft/polyglot-kit` (философия, контракты, Conformance Runner) и прагматичная стратегия PHP ↔ Rust для 5 корневых пакетов (`Tariffler`, `Tenant`, `AzGuard`, `Billium`, `ControLLM`)»**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-03` и вех `W1-M1` / `W2-03` Мастер-плана, закрыв следующие развилки:
1. **`DF-10` — Индивидуальная кросс-языковая стратегия для КАЖДОГО из 5 корневых пакетов (`Billium`, `Tariffler`, `Tenant`, `AzGuard`, `ControLLM`):** для каждого пакета вынести строгий, экономически и инженерно обоснованный вердикт (без бездумного «перепишем всё на обоих языках и утонем в двойной поддержке!»), выбрав оптимальный паттерн:
   - *Паттерн 1 — Single Rust Core Service + Thin PHP Bridge* (как уже работает `billium-rust` + `bridges/billium-laravel`);
   - *Паттерн 2 — Spec-First Dual Native Implementation (PHP + Rust) + Shared Conformance Suite* (как работает наш `agentools` для PHP + Dart);
   - *Паттерн 3 — Shared Rust Library via PHP FFI (`ext-ffi`) / Native Extension (`ext-php-rs`) / WASM (`Extism` / `Wasmtime`)*;
   - *Паттерн 4 — Primary Owner в одном языке + Signed Immutable Snapshot / Event Contract в другом* (напр. `Tariffler` в PHP → подписанный `.axlic` в Rust).
2. **`DF-11` — Полная архитектура базового мета-пакета `axiomasoft/polyglot-kit`:** структура репозитория, «философия и конституция двуязычного пакета» (для людей и ИИ-агентов), единые примитивы на стыке PHP ↔ Rust (Prefixed ULID, Money `i64` string wire, RFC 8785 JCS, RFC 9457 Problem Details, Signed Wire Envelope, Outbox Event Envelope, Tenant Context), кросс-языковой Conformance Runner и правила подключения в PHP (Composer) и Rust (Cargo) без циклов и конфликтов.

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей экосистемы на **2026-12-14**.

## 1. Фактическая картина 6 живых пакетов экосистемы Axioma (`[EXISTING]`)
1. **`billium-rust` (`[EXISTING]` — 19 Rust-крейтов, 46/46 срезов + `bridges/billium-laravel`):**
   - Уже переписан с PHP на Rust. Работает как standalone Rust-сервис на PG19, а PHP-хосты вызывают его по подписанному HTTP/JSON (`EnvelopeV2Signer`, `MoneyWire`, PHP 8.4–8.6 / Laravel 13).
2. **`tariffler` (`[EXISTING]` — PHP 8.4–8.6 / Laravel 13, E7.3 RC):**
   - 37 таблиц `trf_*` на PG (`btree_gist`, `EXCLUDE USING gist`, битемпоральные `valid/known`, квоты `FiniteGrants`, `SeatOccupancy`, `StorageGauge`, `sponsorship`), выпускает подписанный снимок `TarifflerSignedSnapshotV1`.
   - Используется в PHP-порталах (`Edufy`, `FlexCRM`, будущий `AiFina Portal`), а его решения применяются в Rust (`axioma-licensing` через `.axlic`, `AiFina`, `AiResto`).
3. **`tenant` (`[EXISTING]` — PHP 8.4–8.6, `core` чистый PHP + `laravel` + `postgres` + `panels`) vs `axioma-store-pg` (`[EXISTING]` — Rust в `ERP SDK`):**
   - В PHP: `Tenant` управляет изоляцией контекста в процессе Laravel/PHP и физически создаёт/клонирует/восстанавливает выделенные БД PG19 (`tenant-postgres`).
   - В Rust (`ERP SDK`): `axioma-store-pg` управляет `TenantTx` (1-RTT 8-GUC пролог + `Paired FORCE RLS`), `OnlineOrgMover` и `RuntimeAuthority`.
4. **`azguard` (`[EXISTING]` — PHP 8.4–8.6 / Laravel 13 + Filament 5) vs `axioma-authz` (`[EXISTING]` — Rust, 6.4k LOC в `ERP SDK`):**
   - В PHP: code-first RBAC (`BackedEnum`, роли, DB grants, `azguard:explain`, tenant-aware через `Packman`).
   - В Rust: 85 abilities, 8 active personas, `SoD`, `HumanActorProof`, `is_sensitive` (`k>=3`), `ZeroTtlSnapshotCache`.
5. **`controllm` (`[EXISTING]` — PHP 8.4–8.6 / Laravel 13) vs `axioma-licensing::credit_lease` (`[EXISTING]` — Rust):**
   - В PHP: каталог моделей LLM, маршрутизация, `subscription_quota`, бюджетный журнал запросов.
   - В Rust: двухфазный `CreditLeaseToken` (`RESERVE → SETTLE | EXPIRE_RELEASE`, `UUIDv5(planId, step)`).
6. **`agentools` (`[EXISTING]` — эталон кросс-языкового пакета у нас в репо):**
   - Архитектура: `spec/v1/` (протокол + JSON Schema) → `fixtures/v1/` (golden vectors) → `php/` + `dart/` → `conformance/` (единый runner + адаптеры обоих языков).
7. **`packman` (`[EXISTING]` — PHP 8.4+, `packages/core` чистый PHP без Laravel):**
   - Фундамент PHP-пакетов (4-слойный DAG, `#[Api]`/`#[Spi]`/`#[Internal]`, `ErrorDescriptor`, `ContextScopeInterface`, `DoctorCheck`).

## 2. Незыблемые законы (L0)
1. **Единство примитивов PHP ↔ Rust:** `0 float` для денег (`i64` minor units в Rust / `int` + `BCMath` в PHP, строкой `{ "minor": "1250050", "currency": "RUB" }` на проводе), `PrefixedUlid` (монотонный 30–32 симв.), строго `RFC 8785 JCS` (440 тест-векторов), `PureEdDSA Ed25519`, `RFC 9457 Problem Details`, строго UTC `Z`.
2. **Операционный бюджет небольшой команды (Anti-Bloat):** нельзя плодить 10 лишних микросервисов на сервере 32 ГБ ОЗУ без критической необходимости, но и нельзя вручную дублировать 30 000 строк сложной транзакционной логики на двух языках, если она гарантированно начнёт расходиться!
3. **Совместимость с PHP 8.4–8.6 (как Laravel 13, так и non-Laravel `FlexCRM` PHP 8.6) и Rust Edition 2024 (`rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене).**

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Формат универсальных БД-схем и миграций (`polyglot-migrations.v1`, `ax_schema_migrations`, `SchemaFingerprint`, `FlexCRM S21`) детально исследуется в **`DR-05`**. Здесь принимаем `polyglot-migrations.v1` как модуль внутри `polyglot-kit` и фокусируемся на **кросс-языковой архитектуре бизнес-логики, контрактах, Conformance Runner и стратегии по 5 пакетам**.
- Сборка `portal-kit` поверх этих пакетов — в **`DR-14`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **конец 2026**!):
1. **PHP ↔ Rust Interop в production 2026 (реальные бенчмарки и грабли!):**
   - **Signed HTTP/2 или Unix Domain Socket (UDS) Rust Daemon + Thin PHP Client** (как `billium-rust` — латентность UDS `< 0.3–1 ms`, нулевой риск краша PHP-FPM/Octane при панике, независимое обновление, но +1 процесс и сериализация).
   - **`ext-php-rs` (нативное `.so` расширение PHP на Rust) и `ext-ffi` (C-ABI FFI из PHP 8.4–8.6):** реальное состояние совместимости с PHP 8.4/8.5/8.6, NTS vs ZTS (FrankenPHP!), утечки памяти, сложности CI/дистрибуции через Composer/PIE (PHP Installer for Extensions 2025–2026!), поведение при панике/сегфолте.
   - **WASM из PHP (`Extism` / `wasmtime-php` / FFI-обёртка):** зрелость в 2026, overhead маршалинга JSON, применимость для чистых stateless-функций (например, канонизация JCS, расчёт квот, policy evaluation) vs неспособность к прямому SQL.
2. **Эталонные Polyglot Spec-First экосистемы (2025–2026):**
   - **Cedar (AWS Rust policy engine + bindings)** / **OPA** / **SpiceDB (AuthZed)** — как делят Authorization/Policy между сервисами на разных языках.
   - **CloudEvents / Standard Webhooks / Stripe API / Protobuf vs JSON Schema 2020-12 + OpenAPI 3.1 + Golden Fixtures** — что лучше всего работает на границе PHP ↔ Rust без тяжёлого кодогенерационного ада.
   - **Мульти-репо версионирование и CI для полиглотных пакетов** (git tags, lockfiles, N-1 compatibility matrix).

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Бенчмарк 4 паттернов PHP↔Rust и индивидуальный вердикт по 5 пакетам (`DF-10`)
- Сначала сравнить 4 архитектурных паттерна (`Rust Service + PHP Bridge`, `Spec-First Dual Impl + Conformance`, `PHP FFI / ext-php-rs / PIE`, `WASM in PHP`) + `Primary Owner + Signed Snapshot` по **7 осям**: латентность p99, надёжность (изоляция паник/памяти), стоимость двойной поддержки кода, сложность деплоя/CI на PHP 8.4–8.6, работа с транзакциями БД, безопасность (`#![forbid(unsafe_code)]`), пригодность для ИИ-агентов.
- Затем вынести **строгий индивидуальный вердикт для КАЖДОГО из 5 пакетов** (с чётким ответом, нужно ли его переписывать на Rust, оставлять на PHP или разделять по границе контракта!):
  1. **`Billium`** (`billium-rust` + `billium-laravel`) — эталон Паттерна 1; какие транспортные/wire примитивы поднять в `polyglot-kit`.
  2. **`Tariffler`** (37 таблиц PG, `btree_gist`, квоты/спонсорство — сейчас PHP) — сравнить (а) оставить write-ядро в PHP-портале + универсальные SQL-миграции + Rust Read/Snapshot Verifier (`.axlic`), (б) переписать целиком в `tariffler-rust` + PHP-мост как `Billium`, (в) двойная реализация. Дать честный вердикт для Волны 1 и триггер пересмотра для Волны 2!
  3. **`Tenant`** (PHP `tenant`/`tenant-postgres` vs Rust `axioma-store-pg` `TenantTx`/`OnlineOrgMover`) — что должно быть общим на уровне спецификации и таблицы БД (`tenant_binding`, `IsolationIdentity`, wire-заголовки), а почему сами рантаймы (Laravel facilities vs Rust `sqlx`) обязаны оставаться нативными в каждом языке!
  4. **`AzGuard` vs `axioma-authz`** — нужно ли «портировать AzGuard на Rust», или закрепить общий **Portable Grant/Role/Explain Contract** + `conformance`, разделив роли (портальный RBAC = `AzGuard`, продуктовый 8-persona/SoD PDP = `axioma-authz`)?
  5. **`ControLLM`** — граница между PHP-каталогом/роутером/биллингом и Rust `CreditLeaseToken` / Air-Gap Local AI (вкл. вопрос: стоит ли переносить горячий прокси-путь стриминга LLM в Rust-сервис по пути `billium-rust` в Волне 2?).
- **Обязательный артефакт:** Сравнительная таблица паттернов PHP↔Rust + **Матрица решений по 5 пакетам** (`Пакет × Выбранный паттерн × Владелец записи БД × Общая спецификация × Что в Волне 1 × Триггер пересмотра в Волне 2`).

## Блок 2. Спецификация базового мета-пакета `axiomasoft/polyglot-kit` (`DF-11`)
- Спроектировать **базовый пакет `packages/polyglot-kit`**, который подключается во все кросс-языковые пакеты экосистемы и задаёт «единую философию двуязычных пакетов»:
  1. **Манифест пакета `polyglot.json`:** объявляет языки (`php`, `rust`), версию спецификации, пути к `spec/`, `migrations/` (формат из `DR-05`), `fixtures/`, `conformance/`, публичный API/Wire и N-1 политику совместимости.
  2. **Ядро общих примитивов (две тонкие синхронные библиотеки: `axiomasoft/polyglot-php` [чистый PHP 8.4–8.6, 0 Laravel] и `axioma-polyglot` [Rust `#![forbid(unsafe_code)]`]):**
     - `PrefixedUlid` (генерация, парсинг, валидация префиксов);
     - `MoneyWire` (`i64` / `BCMath` десятичная строка, ISO 4217 minor exponent, 0 float);
     - `CanonicalJcs` (RFC 8785, 440 тест-векторов, идентичный байтовый выход PHP === Rust!);
     - `Ed25519SignedEnvelope` (формат, `kid`, replay/deadline/nonce);
     - `ProblemDetails` (RFC 9457 с `code`, `hint`, `trace_id`);
     - `TenantContextWire` (`tenant_id`, `org_id`, `actor_id`, `policy_epoch`, `staff_epoch`).
  3. **Polyglot Conformance Runner (`polyglot-kit/conformance/`):** развитие опыта `agentools/conformance` — единый CLI, который запускает язык-нейтральные `.json` тест-векторы (JCS, Money, Error mapping, Wire signatures, Domain scenarios) против PHP-адаптера и Rust-адаптера и падает при любом расхождении!
  4. **AI-Agent Playbook внутри `polyglot-kit` (`AGENTS.md` / `SKILL.md`):** жёсткая пошаговая инструкция для ИИ-агентов, как проектировать и дорабатывать двуязычный пакет (Spec First → Fixtures → Migrations → PHP + Rust → Conformance Gate).
- **Обязательный артефакт:** Дерево директорий `packages/polyglot-kit/` + JSON Schema `polyglot.json` + таблица общих примитивов (`Примитив × PHP-тип × Rust-тип × Wire-формат × Golden-векторы`) + Mermaid `flowchart` CI-пайплайна Conformance.

## Блок 3. Упаковка, версионирование и граница Волна 1 (`W1-M1`) vs Волна 2 (`W2-03`)
- Как подключать `polyglot-kit` в 10+ репозиториев (PHP через Composer/Packman distribution repo + Rust через Cargo git rev/tag) без циклических зависимостей и поломок Docker-сборок.
- Определить **минимальный состав `polyglot-kit` в Волне 1 (`W1-M1`)** (который делается за 3–5 дней и сразу даёт реальную пользу в `W1-M2` и `W1-M3`, без переписывания всех старых пакетов!) и план постепенного внедрения в Волне 2 (`W2-03`).
- **Обязательный артефакт:** Матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2) + поэтапный порядок внедрения.

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Побайтовое расхождение RFC 8785 JCS между PHP и Rust:** строка содержит суррогатные пары UTF-16BE (эмодзи / редкие символы), символ `/`, число `-0.0` (запрещено!), большое целое `9007199254740993` (`> 2^53 - 1`) — как `polyglot-php` и `axioma-polyglot` гарантируют 100% совпадение SHA-256 подписи на всех 440 векторах.
2. **Расхождение валидации `MoneyWire` по валютам с разным scale (JPY = 0, RUB/USD = 2, BHD/KWD = 3):** как оба языка одинаково отклоняют ведущие нули (`"0100"`), научную нотацию (`"1e5"`), пробелы и переполнение `i64`.
3. **Эволюция Wire-контракта `v1 → v2` при асинхронном релизе PHP-портала и Rust-сервиса:** Rust-сервис добавил новое опциональное поле, а PHP-клиент на старой версии переподписывает или пересылает объект — правила N-1 обратной совместимости и неизвестных полей.
4. **Таймаут PHP → Rust сервиса (`billium-rust` или будущего Rust-сервиса) после того, как Rust уже зафиксировал транзакцию:** единый паттерн `Idempotency-Key` + `ReceiptRecovery` в `polyglot-kit` (чтобы не дублировать в каждом мосте).
5. **Конфликт зависимостей при установке `polyglot-php` в `FlexCRM` (PHP ~8.6, `conflict: laravel/framework`) и `AiFina Portal` (PHP 8.4–8.6, Laravel 13):** как обеспечить `0` зависимостей на `illuminate/*` в ядре `polyglot-php`.
6. **Тихий дрейф двух реализаций при Dual-Impl:** разработчик поправил edge-case в PHP-коде пакета и забыл поправить Rust — как `Conformance Runner` и `polyglot.json` блокируют PR до синхронизации.
7. **Отказ от FFI/ext-php-rs или его аварийная паника:** если в какой-то узкой точке рассматривается нативное расширение, как доказать, что риск падения воркера PHP-FPM/Octane перевешивает выигрыш в микросекундах (или наоборот).

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в двуязычной PHP+Rust пакетной экосистеме, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация PHP 8.4–8.6 (`ext-ffi`, `BCMath`, PIE), `ext-php-rs`, `Wasmtime 51` / `Extism`, RFC 8785 (440 test vectors), RFC 9457, ISO 4217, OpenAPI 3.1, JSON Schema Draft 2020-12, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить бенчмарком>]`.
3. **Точность идентификаторов:** сохранять `polyglot-kit`, `packman`, `billium-rust`, `billium-laravel`, `tariffler`, `tenant`, `tenant-postgres`, `azguard`, `axioma-authz`, `controllm`, `agentools`, `ERP SDK`, `FlexCRM` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, создающий `packages/polyglot-kit` и `ADR-PL-03`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк PHP↔Rust Interop (UDS/HTTP, FFI/ext-php-rs, WASM, Spec-First Dual-Impl, 2026)`
   - `## 2. Вердикты по развилкам DF-10 и DF-11`
   - `## 3. Индивидуальная карта 5 пакетов (`Billium`, `Tariffler`, `Tenant`, `AzGuard`, `ControLLM`)`
   - `## 4. Спецификация `axiomasoft/polyglot-kit`: примитивы, `polyglot.json` и Conformance Runner`
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`

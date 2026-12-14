# ADR-PL-03: Глобальный кросс-языковой стандарт `axiomasoft/paritone` (PHP + Rust), универсальный двуязычный `Tariffler` и слой миграций БД

> **Статус:** `ACCEPTED` (Синтез `DR-05 + DR-06`, прямое требование владельца по двуязычному `Tariffler` и прослойке, арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-09`, `DF-10`, `DF-11`, `C-02`  
> **Связанные швы:** `DR-01 ↔ DR-06`, `DR-05 ↔ DR-14`  
> **Целевые вехи:** Слой 1 (`W1-M1`, `W1-M2`) · Слой 2 (`W2-03`)

---

## 1. Контекст и принятый вердикт

Экосистема Axioma объединяет два производственных языка — **PHP 8.4–8.6** (`portal-kit`, `packman`, `tariffler`, `tenant`, `azguard`, `controllm`, `FlexCRM` без Laravel) и **Rust Edition 2024** (`aifina`, `erp-sdk`, `billium-rust`, `agenthub`). Владелец прямо зафиксировал стратегическое требование: **`Tariffler` становится универсальным двуязычным пакетом (PHP и Rust), а для описания общих схем, миграций, контрактов и поведения для обоих языков создаётся единый базовый мета-пакет-прослойка (`axiomasoft/paritone`)**, который масштабируется на все общие пакеты экосистемы.

### Принятые решения
1. **Новый мета-пакет Слоя 0 — `packages/paritone/` (`DF-11`):**
   - **0 входящих зависимостей** от `packman`, `laravel/framework`, `illuminate/*`, `symfony/*` и продуктовых крейтов (строгий Layer-0 DAG, проверенный CI Negative Install Gate под `conflict: { laravel/framework: "*" }`).
   - **4 компонента прослойки:**
     1. **Декларативные схемы (`schemas/`):** `polyglot.schema.json`, `migrations.manifest.v1.schema.json`, `behavior.schema.json` (исполнимые сценарии поведения!).
     2. **Канонические спецификации и векторы (`spec/v1/` + `fixtures/v1/`):**
        - `identifier-registry.v1.json` (единый реестр Prefixed ULID без семантических коллизий: `ten_`, `org_`, `acc_`, `pac_`, `inst_`, `usr_`, `lse_`, `thr_`, `dom_`, `op_` и т.д. — закрывает `P0-01`!);
        - 6 базовых примитивов: `PrefixedUlid`, `WireMoney` (`{"minor":"1250050","currency":"RUB"}`, `iso4217-active.json`), `CanonicalJcs` (RFC 8785 + strict admission; правило `spec/v1` — ASCII-ключи в системных схемах + UTF-16BE канарейка для произвольных данных), `Ed25519SignedEnvelope` (PureEdDSA `verify_strict()` + C2SP/Wycheproof векторы), `ProblemDetails` (RFC 9457), `TenantContextWire` (**с профилями GUC**: `axioma.*` для AiFina/ERP SDK, `billium.*` для Billium — без ломки существующих БД!);
        - `fixtures/v1/{wire,behavior,replay,compatibility}/` — **3 независимых уровня доказательства эквивалентности PHP ↔ Rust** (рекомендация Astra xH): **Wire parity** + **Schema parity** + **Behavior parity** (с детерминированными часами, генератором ID и порядком команд — никаких ложных срабатываний от случайных таймстемпов!).
     3. **Статический раннер `paritone-conformance` (Rust CLI):** запускает долгоживущие NDJSON stdio-адаптеры PHP и Rust, проверяет 3-way diff `PHP === Golden === Rust` (SHA-256 + `error_code` + нормализованное состояние/события) + Hygiene Gate + Negative Install Gate.
     4. **Универсальный слой миграций `paritone-migrations.v1` (`DF-09`, `C-02`):** канонический версионированный SQL (`migrations/pg19/*.sql`, опционально `migrations/sqlite354/*.sql`) + `migrations/manifest.json` + единая таблица истории `ax_schema_migrations` + 2 идентичных раннера: **`axioma/paritone-migrate-php`** (чистый PHP 8.4–8.6 + `Pdo\Pgsql`, **0 Laravel, только PG19 — PHP никогда не трогает зашифрованный `SQLite3MC`!**) и **`axioma-paritone-migrate`** (Rust: `sqlx 0.9` PG19 + `rusqlite 0.43` SQLite3MC с соблюдением single `links = "sqlite3"` owner). Существующие IR-компиляторы (`axioma-schema-gen`, `packman-schema`) работают как upstream-генераторы, выпускающие `paritone-migrations.v1`.

2. **Ключевые инженерные исправления `paritone-migrations.v1` от консилиума (Astra xH + Opus 5.5):**
   - **PK `ax_schema_migrations` включает `schema_namespace`:** `PRIMARY KEY (schema_namespace, package_name, dialect, version)` (различает 2 установки одного пакета в разных схемах одной БД) + явный числовой/лексикографический порядок версий.
   - **Единая SQL-функция `ax_schema_fingerprint(p_schema text, p_prefixes text[])`:** выполняется внутри PG19 обоими раннерами (`PHP == Rust` по построению!) и использует **`pg_get_functiondef(pr.oid)`** вместо `pg_proc.prosrc` (иначе SQL-standard функции `Tariffler` с `RETURN` в `prosqlbody` давали бы пустое тело!), плюс владельцы, ACL, views и версии расширений.
   - **Непересекающийся реестр `owned_prefixes`:** regex `^[a-z][a-z0-9_]*_$` + правило «ни один префикс не является префиксом другого» + запрет системных `pg_`, `ax_`, `sql_`.
   - **Миграции строго по прямому DSN** в обход пулера (в W1 быстрая fail-closed проверка `SHOW pool_mode` / отсутствие роли `ax_migrator` в пулере + сессионный `pg_advisory_lock(hashtextextended('ax_mig:' || $ns || ':' || $pkg, 0))`).
   - **Арбитраж `billium-rust` (исправление ошибочной гипотезы — проверка Astra xH на живом `migration.rs:23-246`!):** все 43 файла `billium-rust/migrations/**/*.sql` **уже** мапятся раннером на 43 уникальные runtime-версии `1..43` (0 коллизий!), а `__SCHEMA__` используется в `GRANT USAGE` и `SET search_path` функций. **Запрещено дробить `billium-rust` на 9 подпакетов и механически удалять `__SCHEMA__.`!** В W1 вводится режим **`legacy_adopt` / параметризованной схемы**: 43 SQL-файла сохраняются 1-в-1, `manifest.json` генерируется из таблицы `migration.rs` (храня отдельно `template_sha256` и `rendered_sha256`), история импортируется из `_billium_platform_migrations`.
   - **Безопасная дедупликация Layer 0 (`axioma-core` ↔ `axioma-paritone`, арбитраж Opus 5.5 + Astra xH):**
     - **В Волне 1 (`W1-M1`):** **НЕ плодим второй тип `MoneyWire` рядом с живым `WireMoney`!** `axioma-paritone-adapter` тестирует напрямую существующие `axioma-core` (`PrefixedUlid`, `WireMoney`, JCS) и `axioma-licensing` против векторов `paritone/fixtures/v1/`.
     - **В Волне 2 (`W2-03`):** после заморозки golden-хэшей всех сохранённых конвертов извлекаем общие типы в `axioma-paritone` с опциональными Cargo-фичами `sqlx`/`rusqlite` **внутри** `axioma-paritone` (чтобы не нарушить Rust orphan rule; в `aifina-ports` фичи выключены!).

3. **Универсальный двуязычный `Tariffler` (PHP + Rust) и остальные 4 пакета (`DF-10`):**
   - **Модель владения (арбитраж консилиума):** **Dual Native с Single Active Writer на уровне конкретного агрегата/таблицы и деплоя** (`owner_runtime: "php" | "rust"` в манифесте + PG `GRANT INSERT/UPDATE` ровно для одной роли БД + `ax_writer_epoch` для контролируемой передачи владения в W2). **Без** написания универсального JSON/YAML-интерпретатора бизнес-логики в W1!
   - **Как устроен двуязычный `packages/tariffler/`:**
     - **Единый каркас `paritone`:** `paritone.json` + `migrations/pg19/*.sql` (37 живых таблиц `trf_*` с сохранением `valid tstzrange`, `known int8range`, `EXCLUDE USING gist`, `trf_reservations`, `trf_seat_allocations`, `PendingReconciliation`; удаление `loadMigrationsFrom()` для совместимости с `FlexCRM S21`!) + `spec/v1/` (схемы планов/ревизий/квот/`TarifflerSignedSnapshotV1`) + **`spec/v1/behavior/`** (поведенческие сценарии резерва, реплея, истечения, смены назначения — проверяются на PHP и Rust уже в W1!).
     - **Слой 1 (Волна 1):** `php/` владеет записью каталога/планов/назначений/снимков (`trf_*` в Cloud Portal); `rust/` (`axioma-tariffler` / `axioma-licensing`) реализует Read SDK + `.axlic` verifier + поведенческие проверки квот/резервов. `trf_seat_allocations` (коммерческое право) и `lic_seat_leases` (краткосрочная runtime-аренда) чётко разведены по смыслу. `UUID → Prefixed ULID` в `Tariffler` выполняется с таблицей соответствия (учитывая live `DispatchReservation.php:65`).
     - **Слой 2 (Волна 2 `W2-03`):** полноценный **Rust Write SDK** для автономных Rust-инсталляций (без PHP-портала) и нагрузок `>500 write ops/s`, подтверждённый поведенческим PG19 conformance suite (`PHP normalized state == Rust normalized state`), с переключением `owner_runtime` через `ax_writer_epoch`.
   - **Вердикты по 4 остальным пакетам (`DF-10`):**
     - **`Billium`:** Паттерн 1 (Rust daemon + thin PHP bridge; `billium-rust` в W1 в режиме `legacy_adopt`; в W2 выделение pure-PHP `billium-client-php` для FlexCRM без Laravel и UDS `curl_share_init_persistent`).
     - **`Tenant`:** Паттерн 2 для контракта (`TenantContextWire` + профили GUC) + нативные рантаймы с разделением владения (`tenant-postgres` создание/клонирование БД vs Rust `OnlineOrgMover` через `tenant_binding.binding_version`).
     - **`AzGuard`:** Split Planes (`azguard` PHP PAP для порталов vs `axioma-authz` Rust единый PDP для продуктов + `PortableGrantContract`/`PortableExplainContract`).
     - **`ControLLM`:** W1 Паттерн 4+2 (`CreditLeaseToken`, `LlmRoutingCatalogV1`, общий автомат `HELD → DISPATCHING → SETTLED | PARTIALLY_SETTLED | PENDING_RECONCILIATION`), W2 Паттерн 1 `controllm-proxy-rust` (из-за PHP 8.6 ZTS wall-clock `max_execution_time` на >20 SSE-стримах).

### Отвергнутые альтернативы
- *`ext-php-rs` / `ext-ffi` / WASM-in-PHP (Extism/FrankenWASM)* — 24-ячеечная матрица ABI, SIGSEGV всей пачки потоков FrankenPHP ZTS, нарушение `#![forbid(unsafe_code)]`, стагнация PHP SDK.
- *Atlas / Liquibase / Flyway / Sqitch-runtime* — проприетарные лицензии MSA/FSL, JVM, отсутствие PG19 `FORCE RLS` и SQLite3MC.
- *Два одновременно активных writer одного агрегата в одной БД* — тихий дрейф бизнес-инвариантов.
- *Разбиение `billium-rust` на 9 пакетов и механическое удаление `__SCHEMA__.`* — ломает живую историю и пересекает `owned_prefixes`.
- *Самописный JSON/YAML-интерпретатор бизнес-логики поверх PHP и Rust* — создание хрупкого DSL вместо простых контрактов и conformance-сценариев.

---

## 2. Фиксированные контракты

```mermaid
flowchart TB
    PK["packages/paritone (Layer 0: 0 Laravel, forbid unsafe)"]
    PK -->|"schemas + spec/v1 + fixtures/v1"| TRF["packages/tariffler (Dual-Lang PHP + Rust)"]
    PK -->|"paritone-migrations.v1 + ax_schema_fingerprint()"| MIG["ax_schema_migrations (PG19 + SQLite3MC)"]
    PK -->|"paritone-conformance (Wire + Schema + Behavior)"| CI["3-Way Gate: PHP == Golden == Rust"]
    TRF -->|"php/ (W1 Write: trf_*)"| PORTAL["portal-kit / FlexCRM S21"]
    TRF -->|"rust/ (W1 Read/Verify -> W2 Write)"| CORE["aifina-licensing / erp-sdk"]
    PK -->|"legacy_adopt (43 SQL intact)"| BIL["billium-rust"]
```

- **`ax_schema_migrations` PK:** `PRIMARY KEY (schema_namespace, package_name, dialect, version)` + поля `sha256` (шаблон), `rendered_sha256` (после подстановки схемы), `state ('applying'|'applied'|'failed')`, `applied_by_runtime ('php'|'rust')`, `adoption_source ('executed'|'baseline_laravel'|'baseline_sqlx'|'baseline_packman'|'legacy_adopt')`, `min_reader_version`, `min_writer_version`.
- **Поведенческий вектор `spec/v1/behavior/*.json`:** фиксирует `clock`, `id_seed`, `initialState`, `commands[]`, `expectedResults[]`, `expectedNormalizedState`, `expectedEvents[]`, `expectedErrorCodes[]` — прогоняется на PHP и Rust адаптерах в `paritone-conformance`.
- **Политика криптографии Ed25519 (PHP ↔ Rust):** в Rust строго `VerifyingKey::verify_strict()`, публичный API `billium-rust` отдаёт только `[u8; 32]`/`[u8; 64]` (снимает конфликт `ed25519-dalek 2.1 vs 3.0`); в PHP перед `ext-sodium` проверяются длина, каноничность `S < L` и блоклист small-order точек; в `fixtures/v1/envelope/` включены векторы C2SP CCTV + Wycheproof EdDSA.

---

## 3. Критичные edge cases (детерминированные решения)
1. **Гонка старта PHP и Rust на PG19:** прямой коннект (`ax_migrator`), `pg_try_advisory_lock`, чтение `ax_schema_migrations` строго после лока; проигравший видит `applied` с тем же `sha256` → NoOp.
2. **Пустые PHP-массивы (`[]` vs `{}`) и дубли ключей JCS:** в PHP обязателен `JsonObject`; strict байтовый сканер дублей ключей и `-0.0` (`fdiv(1.0, $v) === -INF`) до десериализации; верификация подписи строго по сырым байтам до маппинга в DTO (N-1 совместимость).
3. **Зашифрованный `SQLite3MC` из PHP:** `PDO_SQLITE` не знает `PRAGMA key` → PHP-раннер работает **только** с PG19, все SQLite3MC-миграции исполняет Rust `axioma-paritone-migrate` (`rusqlite 0.43`).
4. **Несовпадение `baseline` с живой БД:** переход в `RECONCILIATION_REQUIRED` (0 молчаливых перезаписей).
5. **Разрешение зависимостей в FlexCRM (`conflict: { laravel/framework: "*" }`):** `paritone-php` и `paritone-migrate-php` не содержат `illuminate/*` в транзитивном `composer.lock` (блокирующий CI Negative Install Gate).

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M1`, `W1-M2`) | Слой 2 — Волна 2 (`W2-03`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| `packages/paritone`: `paritone.json`, `identifier-registry.v1`, ~120 ключевых векторов на 6 примитивов + `errors.json` + Wycheproof/C2SP Ed25519; `paritone-php` + Rust conformance-адаптер поверх живых `axioma-core`/`axioma-licensing` | Расширение до 665+ векторов, ночной `proptest` фаззинг (10k входов), физическое выделение `axioma-paritone` с фичами `sqlx`/`rusqlite`, 7-й примитив `OutboxEventEnvelope`, `IdempotencyRecoveryClient`, `paritone-laravel`, UDS `curl_share_init_persistent` | Единые схемы `spec/v1/`, `Verify Raw Bytes` до DTO, `Idempotency-Key` + двойная подпись `v2=` |
| `paritone-migrations.v1` для **PG19** (транзакционные + однокомандные `CONCURRENTLY` + `ax_schema_fingerprint()` SQL + `baseline` + direct-DSN проверка), перевод `Tariffler` (37 таблиц, удаление `loadMigrationsFrom()`, behavioral fixtures W1), `billium-rust` в режиме `legacy_adopt`, `packman-schema` мост | Универсальный SQLite 12-step runner, полный `non_tx_split` SQL-лексер, блокирующие кастомные правила `squawk-syntax`, полная реорганизация миграций `billium-rust`, конвертация `azguard`/`tenant`/`controllm`, `REPACK (CONCURRENTLY)` | `dialects[]`, `owner_runtime`, `min_reader_version`/`min_writer_version`, `schema_namespace` в PK |
| `Tariffler` PHP Write Owner (`trf_*`) + Rust Read/Verify SDK + W1 поведенческие сценарии (резерв, реплей, истечение, смена плана) | Полноценный **Rust Write SDK / Quota Lease Engine** для `Tariffler`, `ax_writer_epoch` передача владения, `billium-client-php` (0 Laravel), `controllm-proxy-rust` (SSE >20), `axioma-authz` UDS PDP для порталов | `owner_runtime` + `GRANT`, `spec/v1/behavior/`, разводка `trf_seat_allocations` vs `lic_seat_leases` |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **`ax_schema_fingerprint()` на реальной PG19 схеме `tariffler` (37 таблиц):** подтвердить включение `prosqlbody` (`trf_ref_key`), `EXCLUDE USING gist`, ACL и время `< 2 с` (`W1-M1`).
2. **Кросс-тест `libsodium` (PHP 8.4–8.6) ↔ `ed25519-dalek 3.0` (`aifina`) ↔ `2.1` (`billium-rust`) на C2SP/Wycheproof:** 100% совпадение accept/reject (`W1-M1`).
3. **Замер `PHP 8.6 ZTS` `max_execution_time` и UDS `curl_share_init_persistent` (`W2-03`):** перед выносом `controllm-proxy-rust` и `billium-client-php`.

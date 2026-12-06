# Спецификация V2.05 — Dual-DB (`PG 19 FORCE RLS === SQLite 3.54.1 / sqlite3mc 2.7.1`), Offline Sync, СКД 2.0 и VOPR 10k Chaos

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез Deep Research `#23`, `#28`, `#29`; обязательна для `P1.6`, `P2.1..P2.3`, `P7.1`, `P7.2`, `P12.5`).
> **Иерархия:** Подчиняется [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md), [`v2/01`](./01-rust-erp-sdk-structure-naming-and-pins.md) и [`ddl/00`](../ddl/00-conventions-types-triggers-and-rls-templates.md).
> **Запрещённые технологии (жёстко отброшены):** `SeaORM`, `ElectricSQL`, `PowerSync` (требует `REPLICATION BYPASSRLS`), `Rocicorp Zero`, `LiveStore`, `DuckDB` на M1, `chrono` (`RUSTSEC-2026-0543`), `serde_jcs 0.1`.

---

## 1. Единый стек шифрованного SQLite (`sqlite3mc 2.7.1` + SQLite `3.54.1`) и `crates/aifina-libsqlite3-sys`

### 1.1. Зафиксированные пины версий и устранение CVE (`RUSTSEC-2026-0459`, `RUSTSEC-2026-0502`)

1. **Единственный основной шифровальный стек (`default`):**
   - `rusqlite = "=0.43.0"` (`default-features = false`, features: `["functions", "vtab", "backup", "blob", "limits", "modern_sqlite"]` — **БЕЗ `bundled` и БЕЗ `bundled-sqlcipher`**).
   - `[patch.crates-io] libsqlite3-sys = { path = "crates/aifina-libsqlite3-sys" }` (в `crates/aifina-libsqlite3-sys/Cargo.toml` обязательно задаётся `[package] name = "libsqlite3-sys"`, `version = "0.40.0"`, `links = "sqlite3"` — единственный владелец символа `sqlite3` во всём графе Cargo, `0` конфликтов линковки; вызовы Cargo используют `-p libsqlite3-sys`).
   - `sqlite3mc-src = "=207.1.0"` (**SQLite3MultipleCiphers 2.7.1** + **SQLite 3.54.1**, лицензия MIT, встроенный **ChaCha20-Poly1305** с `32 B/page` резервом, **0 OpenSSL** на всех 5 ОС). Поддерживается полностью офлайновая сборка через `AIFINA_SQLITE3MC_VENDOR_DIR` + обязательная сверка SHA-256 амальгамы в `build.rs`.
   - Предсгенерированные биндинги `bindgen_3_54_1.rs` хранятся в `crates/aifina-libsqlite3-sys/src/` (сборка не требует `libclang` на целевых машинах).
2. **Резервный бэкенд (`fallback-sqlcipher`, выключен по умолчанию):**
   - `sqlcipher-src = "=421.0.0"` (SQLCipher `4.21.0` + SQLite `3.54.1` + LibTomCrypt `1.18.2`, 0 OpenSSL) подключается **ТОЛЬКО** при наступлении одного из двух объективных триггеров: (а) корпоративный контракт клиента жёстко требует NIST AES-256-CBC+HMAC-SHA512 вместо ChaCha20-Poly1305; или (б) целевой тулчейн конкретной ОС блокирует компиляцию C-амальгамы `sqlite3mc` на шаге `P1.6` POC.

### 1.2. Обязательные C-флаги `build.rs` и платформенные инварианты

`crates/aifina-libsqlite3-sys/build.rs` обязан передавать `cc::Build` строго следующий набор флагов:

| Флаг компиляции | Назначение и закрываемая уязвимость |
| --- | --- |
| `SQLITE_DQS=0` | Запрет двойных кавычек для строковых литералов (паритет с PG 19). |
| `SQLITE_TEMP_STORE=3` | Временные таблицы строго в RAM (не утекают открытым текстом на диск). |
| `SQLITE_USE_URI=1`, `SQLITE_DEFAULT_FOREIGN_KEYS=1` | Поддержка URI и обязательный `FOREIGN KEY` на каждом соединении. |
| `SQLITE_OMIT_LOAD_EXTENSION=1`, `SQLITE_OMIT_SHARED_CACHE=1` | Запрет динамической загрузки `.so`/`.dll` и legacy shared cache. |
| `SQLITE_SECURE_DELETE=1` | Принудительное зануление удалённых страниц (защита от форензики). |
| `CODEC_TYPE=CODEC_TYPE_CHACHA20`, `SQLITE3MC_USE_OS_RNG=1`, `SQLITE3MC_SECURE_MEMORY=1`, `SQLITE3MC_OMIT_AES_HARDWARE_SUPPORT=1`, `HAVE_CIPHER_RC4=0` | Детерминированный ChaCha20-Poly1305, ОС-генератор, запрет RC4 и стабильный кросс-архитектурный билд. |
| `SQLITE_ENABLE_FTS5`, `SQLITE_ENABLE_RTREE`, `SQLITE_ENABLE_MATH_FUNCTIONS` | Поиск, пространственные/аналитические функции (`JSON1` встроен с 3.38 и НЕ появляется в `PRAGMA compile_options` → проверяется в CI через `SELECT json_valid('{"ok":true}', 8)`!). |
| **iOS:** `HAVE_GETHOSTUUID=0` + запрет хранения в App Group Container | Прохождение App Store Review и защита от краша `RUNNINGBOARD 0xdead10cc`. |
| **Android (API 35+):** `-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384` + `android:allowBackup="false"` | Обязательное 16 КБ выравнивание ELF-сегментов Google Play (с 01.02.2027) и запрет облачного бэкапа БД. |

### 1.3. Правила открытия соединения (`rusqlite 0.43` + `sqlite3mc` + WAL)

1. **Закрытие бага `rusqlite >= 0.41` (#1923/#1924):** вызов `conn.pragma_update(None, "key", ...)` **ЗАПРЕЩЁН** (падает из-за несовместимости с `pragma_pragma_list`). 32-байтный мастер-ключ передаётся строго в виде сырого ключа `raw:hex:<64_lowercase_hex>` напрямую через `libsqlite3_sys::sqlite3_key_v2(conn.handle(), std::ptr::null(), key_bytes.as_ptr().cast(), key_bytes.len() as c_int)` сразу после `Connection::open_with_flags`, до первого `SELECT`. Параметры кодека (`PRAGMA cipher='chacha20'; PRAGMA legacy=0;`) выполняются через `conn.execute_batch(...)`.
2. **Обязательный пролог каждого соединения (`aifina-store-sqlite`):**
   ```sql
   PRAGMA foreign_keys = ON;
   PRAGMA journal_mode = WAL;
   PRAGMA synchronous = NORMAL;          -- FULL при строгом профиле защиты от потери питания
   PRAGMA busy_timeout = 5000;
   PRAGMA secure_delete = ON;
   PRAGMA temp_store = MEMORY;
   PRAGMA cache_size = -64000;           -- -16000 на Mobile (iOS/Android)
   ```
3. **Запрет `BEGIN DEFERRED` для записи:** все пишущие транзакции `LocalImmediateTx` открываются строго через `BEGIN IMMEDIATE` (апгрейд `DEFERRED` до записи немедленно возвращает `SQLITE_BUSY` в обход `busy_timeout`).
4. **Запрет хранения ключей на диске:** буфер мастер-ключа оборачивается в `zeroize::Zeroizing<[u8; 32]>` и очищается сразу после `sqlite3_key_v2`.

---

## 2. Кроссплатформенный `OsSecretStorePort` (`SLOT_1_OS_VAULT`) и жизненный цикл WAL

### 2.1. Матрица `OsSecretStorePort` на 5 целевых ОС

Порт `OsSecretStorePort` (объявлен в `crates/aifina-ports`, реализован в `crates/aifina-store-sqlite` / `crates/aifina-client-bridge`) хранит 32-байтный KEK для разблокировки слота `SLOT_1_OS_VAULT` файла `.aifina.keystore`:

| ОС | Зафиксированный Rust-стек | Механизм и флаги безопасности | Откат при недоступности |
| --- | --- | --- | --- |
| **Windows 10/11** | `windows-sys` (`CryptProtectData` / `CryptUnprotectData`) — **единственный основной** (без `windows-native-keyring-store` и 1 МБ зависимости `regex`) | DPAPI `Scope::User`, `CRYPTPROTECT_UI_FORBIDDEN`, доп. энтропия `"aifina.slot1.v2"`, атомарная запись в `%LOCALAPPDATA%\AiFina\vault\slot1.dpapi` (нет лимита 2 560 байт CredMan). Доступ сериализуется мьютексом. | `OsVaultUnreadable` (напр. после сброса пароля AD) → вход через `SLOT_2_PASSPHRASE` (Argon2id) и перепривязка `SLOT_1`. |
| **macOS 12+** | `apple-native-keyring-store = "1.0.3"` (`features = ["protected", "keychain"]`) + `security-framework = "3.7.0"` | `protected::Store` (Data Protection Keychain, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`) для подписанного бандла с provisioning profile; `keychain::Store` с неизменным **Designated Requirement** для Developer ID вне App Store. | При `-34018` в неподписанной dev-сборке → локальный `keychain::Store`; в проде неизменный Team ID/DR между релизами. |
| **Linux (Astra SE 1.7/1.8, РЕД ОС 7.3/8, Headless)** | Tier 1: `oo7 = { version = "0.7.0", default-features = false, features = ["tokio", "native_crypto"] }` · Tier 2: `linux-keyutils-keyring-store = "1.0.0"` | `oo7::Keyring::new()` с таймаутом `1500 ms` (XDG Secret Portal в sandbox / D-Bus `org.freedesktop.secrets` на хосте). | При отсутствии D-Bus/gnome-keyring (Astra Fly DE, headless): возврат `OsVaultUnavailable` → разблокировка через `SLOT_2_PASSPHRASE` + опциональный RAM-кэш в ядерном `keyutils` на время смены (**запрещено** делать `keyutils` единственным постоянным носителем KEK). |
| **iOS 15+** | Прямой `security-framework = "3.7.0"` (`SecItem*`) | `kSecClassGenericPassword`, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` (запрет iCloud/бэкапов). Локальный нерезервируемый маркер в `Application Support` очищает старый `SLOT_1` после переустановки приложения. | Для `HumanActorProof`: Secure Enclave ECDSA P-256 (`kSecAttrTokenIDSecureEnclave`, `SecAccessControlCreateWithFlags(.biometryCurrentSet, .privateKeyUsage)`). |
| **Android API 29+** | `android-native-keyring-store = "1.0.0"` + `ndk-context = "=0.1.1"` + `jni = "=0.21.1"` | `SLOT_1`: Android Keystore (`AES/GCM/NoPadding`, `setUnlockedDeviceRequired(true)`). Обязательный вызов `initializeNdkContext(applicationContext)` в `MainActivity.onCreate()` до первого обращения из Rust. | Для `HumanActorProof`: нативный Kotlin/JNI `BiometricPrompt.CryptoObject(Signature)` (ECDSA P-256 в **StrongBox** с откатом на **TEE**, `AUTH_BIOMETRIC_STRONG`, `setInvalidatedByBiometricEnrollment(true)`). **Запрет `local_auth` bool!** |

### 2.2. Детерминированный протокол сброса WAL при закрытии и сворачивании

1. **Desktop (`ShutdownMode::FullTerminate`):**
   - `windowManager.setPreventClose(true)` (`window_manager ^0.7.2`) + `AppLifecycleListener(onExitRequested: ...)`.
   - `shutdown_graceful(timeout_ms: 2500)` в Rust: (1) выставить `SHUTTING_DOWN` (новые команды → `503`); (2) отменить корневой `CancellationToken` (завершает фоновые воркеры и закрывает `StreamSink<IntentEvent>`); (3) принудительно закрыть все читающие сессии (`GridSession`/`FormSession`), удерживающие MVCC reader end-marks; (4) на пишущем соединении выполнить `PRAGMA wal_checkpoint(TRUNCATE)` с проверкой `(busy == 0 && log == checkpointed)` и `PRAGMA optimize`; (5) закрыть пул и вызвать `tokio_rt.shutdown_timeout(Duration::from_millis(1500))`.
   - На стороне Dart вызвать строго пару `await windowManager.setPreventClose(false); await windowManager.close();` (**`windowManager.destroy()` ЗАПРЕЩЁН** из-за `0xC0000005` в `flutter_windows.dll`).
2. **Mobile (`ShutdownMode::MobileBackgroundCheckpoint` / `suspend_storage`):**
   - **iOS:** в `AppLifecycleListener.onHidden` открыть `UIApplication.shared.beginBackgroundTask("aifina_wal_suspend")` → вызвать `suspend_storage()` (сбросить курсоры + `PRAGMA wal_checkpoint(TRUNCATE)` + **закрыть все файловые дескрипторы SQLite**, гарантируя `open_sqlite_connections == 0` для защиты от `RUNNINGBOARD 0xdead10cc`) → закрыть background task; в `onResume` вызвать `resume_storage()`.
   - **Android:** вызвать `suspend_storage()` в `AppLifecycleListener.onPause` (на Android `onExitRequested` не приходит).

---

## 3. Single-Source Schema Compiler (`aifina-schema-gen`) и Dual-DB Repository Pattern

1. **Единственный источник истины по схеме (`crates/aifina-schema-gen`):**
   - Таблицы, колонки, `CHECK`, `UNIQUE`, индексы, `fin_entry_seal` и парные политики `FORCE RLS` описываются декларативно на Rust в `crates/aifina-schema-gen` (0 ORM вроде SeaORM).
   - Генератор детерминированно компилирует два набора миграций: `migrations/pg/*.sql` (PostgreSQL 19) и `migrations/sqlite/*.sql` (SQLite 3.54 `STRICT`), проверяемые в CI гейтом `git diff --exit-code migrations/`.
   - **Строгое соответствие [`ddl/00`](../ddl/00-conventions-types-triggers-and-rls-templates.md):**
     - Идентификаторы: `PrefixedUlid` (`TEXT COLLATE "C"` в PG 19, `TEXT COLLATE BINARY` в SQLite); даты: `BusinessDate` (`TEXT COLLATE "C"`, `YYYY-MM-DD`); деньги: `BIGINT` / `INTEGER` (`i64` minor units); подписанные JCS-поля: `TEXT COLLATE "C"`.
     - В PG 19: владелец таблиц `aifina_owner`, прикладные роли `axioma_app` и `axioma_ledger_guard` (`NOBYPASSRLS`), 8-GUC пролог `axioma.{org_id,user_id,book_ids,dept_scope,role_mask,sensitivity_clearance,policy_epoch,purpose_code}`, установка RLS строго через `axioma.install_paired_force_rls(...)`.
     - В SQLite 3.54: паритетные триггеры `T01..T14`, `fin_entry_seal` + `DEFERRABLE INITIALLY DEFERRED` FK (SQLite не поддерживает `DEFERRABLE` constraint-триггеры!).
2. **Слой доступа (`aifina-store-pg` + `aifina-store-sqlite`):**
   - Репозитории реализуют доменные трейты из `crates/aifina-ports` поверх `UnitOfWork` (`TenantTx` для PG 19 через `sqlx = "0.9"` **БЕЗ фичи `chrono`**, `LocalImmediateTx` для SQLite через `rusqlite = "=0.43.0"`).
   - Горячие пути (`ledger`, `tax`, `stock`, `docs`) — типизированный параметризованный SQL; динамические фильтры и чанкование `t07_safe_chunk_rows(cols)` (`<= 500` строк / `<= 16_000` параметров) строятся через **`sea-query = "1.0.2"`**.
   - **Защита `sqlx 0.9` cancellation race (#4423):** `PgPoolOptions::before_acquire` закрывает соединение при обнаружении незавершённого состояния/грязного буфера; на стороне **Yandex Odyssey 1.3+** обязательно `maintain_params = no`, `pool_smart_discard = yes`, `pool_reserve_prepared_statement = yes`.

---

## 4. Бухгалтерски-безопасный Offline-First Sync и Online ModeMigration (`<= 4 s`)

### 4.1. Протокол «Command Outbox + Monotonic Delta-Pull» (`<= 400 LOC`)

| Механизм | Точный контракт |
| --- | --- |
| **Запись оффлайн (Mobile / Desktop)** | Локальная мутация в `aifina-store-sqlite` пишется атомарно в бизнес-таблицы и `sync_outbox (cmd_id, org_id, idempotency_key, command_type, payload_jcs, expected_version, status)`. |
| **Матрица допустимости в `Cloud-Offline`** | **Разрешено оффлайн:** черновики `DRAFT` (без присвоения фискального номера), фото/сканы первички в CAS, запросы справочников, чтение кэшированной ОСВ. **ЗАПРЕЩЕНО в `Cloud-Offline` (`409`):** присвоение фискального `sys_doc_sequence`, `POSTED` / `fin_entry_seal`, `REVERSE`, `CLOSE_PERIOD`. В `Standalone` проведение разрешено **только** при наличии валидного подписанного `LocalAuthorityAnchor` (`seal.jcs` + `writer_epoch`). |
| **Приём команд на сервере (PG 19 T14)** | `INSERT INTO cmd_receipt (org_id, idempotency_key, payload_sha256, status, result_json) VALUES (...) ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING ..., (OLD.idempotency_key IS NULL) AS is_new;` — 100% идемпотентность без дублей проводок; другой `payload_sha256` возвращает `409 Conflict`. |
| **Пер-тенантный монотонный Delta-Pull** | Финальный шаг каждого `TenantTx` атомарно инкрементирует пер-тенантный счётчик `sys_tenant_sync_seq` (`UPDATE sys_tenant_sync_seq SET last_seq = last_seq + 1 WHERE org_id = $1 RETURNING last_seq`) — полностью исключает cross-tenant head-of-line blocking глобального `pg_snapshot_xmin`. Клиент тянет дельты по композитному курсору `(server_commit_seq, id)` (`LIMIT 500`). |
| **Докачка бинарных артефактов (CAS)** | Загрузка: `HEAD /v1/cas/uploads/{upload_id}` + `PATCH` чанками по `1 MiB` с заголовками `Upload-Offset`, `X-Chunk-Blake3` и data-first `fsync`. Выдача: `GET /v1/cas/{blob_id}` с `Range` / `If-Range` (`HTTP 206` / `416`, **`axum-range = "1.0.0"`**). |

### 4.2. Online ModeMigration (`Standalone ↔ Cloud`, cutover `<= 4 s`, `0 ms` read pause)

1. **Двухфазная Merkle-сверка по бакетам ULID-префикса:** каждая строка сериализуется в RFC 8785 JCS (`serde_json_canonicalizer = "=0.4.1"`, **все `i64` строго как десятичные ASCII-строки**, чтобы значения `> 2^53` не теряли биты) и хэшируется `BLAKE3` по бакетам префикса ULID.
2. **Фаза 1 (Online Snapshot + Iterative Catch-Up):** снимок (`VACUUM INTO` в SQLite / `COPY` под `REPEATABLE READ READ ONLY` в PG 19) → перелив на целевой узел → итеративная догонка дельт по `server_commit_seq` до хвоста `<= 500` строк (чтение не прерывается — `0 ms` read pause).
3. **Фаза 2 (Write Freeze `<= 3 800 ms`):** взятие `pg_advisory_xact_lock` с `statement_timeout = '3500ms'` (жёсткий авто-откат на `3800ms`) → перенос последнего хвоста → сверка `BLAKE3` изменённых бакетов → инкремент `placement_epoch + 1` → атомарная замена подписанного Ed25519 `seal.jcs` (номинальный простой записи `~700–1000 ms`).

---

## 5. СКД 2.0 на PostgreSQL 19 (`0 DuckDB` на M1) и потоковый экспорт `O(1)` RAM

### 5.1. Инкрементальные бакеты (`16 stripes`), Covering-индексы и паритет `ROLLUP/CUBE`

1. **16-полосные шардированные бакеты (`rpt_*`, типы строго по `DDL 00`):**
   - `rpt_account_month_bucket (org_id TEXT COLLATE "C", book_id TEXT COLLATE "C", period_month TEXT COLLATE "C", account_id TEXT COLLATE "C", currency_code TEXT COLLATE "C", dept_id TEXT COLLATE "C", stripe SMALLINT CHECK (stripe BETWEEN 0 AND 15), debit_minor BIGINT, credit_minor BIGINT, line_count BIGINT)`
   - `rpt_chess_month_bucket` (шахматка `account_id × corr_account_id`) и `rpt_contributor_month_bucket` (уникальные `contributor_id` для 2-leg чувствительности счёта `70`).
   - `stripe = abs(hashtext(entry_id)) % 16` снимает блокировочную конкуренцию по горячим счетам (`51`, `60`, `62`, `68`, `90`). Все upsert выполняются в детерминированном `ORDER BY` PK для исключения дедлоков (`40P01`). Массовый импорт `> 10 000` строк пишет в `rpt_bucket_delta` и сворачивается фоново.
2. **Covering-индексы и `InitPlan` для `FORCE RLS`:**
   - Каждый индекс на аналитических таблицах начинается с `org_id` и использует `INCLUDE (debit_minor, credit_minor, is_sensitive)` для `Index Only Scan`.
   - Все RLS-политики оборачивают GUC-геттеры в `(SELECT axioma.current_org_id())`, а сами функции объявлены `STABLE PARALLEL SAFE` — планировщик PG 19 гарантированно поднимает их в однократный `InitPlan`.
   - Поиск подстроки по назначению платежа идёт по генерируемой колонке `memo_lower TEXT GENERATED ALWAYS AS (lower(memo)) STORED` с индексом `text_pattern_ops`.
3. **PG 19.0 `WAIT FOR LSN` workaround и `REPACK` guard:**
   - **Баг PG 19.0 (8 KiB WAL page-boundary, исправлен в 19.1):** функция `axioma.wal_insert_end_lsn()` нормализует LSN после записи; на сервере задаются `wal_writer_delay = '10ms'`, `wal_writer_flush_after = 0`.
   - Выделенный RO-пул `standby_ro_pool` выполняет `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '150ms', NO_THROW)` строго как top-level команду ДО `BEGIN`; при статусе != `'success'` запрос прозрачно переключается на `primary_pool`.
   - `REPACK (CONCURRENTLY)` в PG 19 **запрещено** запускать на родительских партиционированных таблицах (только по дочерним партициям) и с учётом отсутствия MVCC-видимости для долгих старых снапшотов.
4. **Паритет `ROLLUP/CUBE` в SQLite 3.54:** `SemanticQuery` понижает группировки `ROLLUP`/`CUBE` в SQLite в единый запрос `WITH leaf AS MATERIALIZED (...) SELECT ..., 0 AS grp_mask FROM leaf GROUP BY ... UNION ALL SELECT ..., 1 AS grp_mask ...` с идентичным битовым полем `grp_mask`.
5. **Fan-Out Guard и `QueryCostGuard`:**
   - Межтабличные объединения (`doc_header` + `doc_line` + `cst_lines` + `fin_journal_line`) компилируются строго через раздельные пред-агрегирующие CTE (`f_header`, `f_doc_lines`, `f_cst_lines`, `f_ledger`) с последующим `LEFT JOIN` по ключам группировки (исключает декартово умножение сумм).
   - `QueryCostGuard` перед запуском пользовательского отчёта Studio выполняет `EXPLAIN (FORMAT JSON)` под ограниченной ролью `aifina_analytics_ro` с 8 GUC и жёстко отклоняет: (a) `Total Cost > max_cost` или `Plan Rows > max_rows` (перенаправляет в асинхронный экспорт); (b) `Seq Scan` по защищённым крупным таблицам при `plan_rows > 10_000`; (c) любой коррелированный `SubPlan` или построчный `Filter` с `axioma.current_org_id()` вместо `InitPlan`/`Index Cond`.
6. **Двухногая защита чувствительных данных (`is_sensitive`, ФОТ / счёт `70`):**
   - Правило `k >= 3` уникальных `contributor_id` **И** доля лидера `<= 50%` вычисляется по уникальным субъектам за весь период отчёта (никогда по числу строк!).
   - Для `ROLLUP`/`CUBE` постпроцессор выполняет минимальное комплементарное подавление второй ячейки в группе, полностью закрывая атаку вычитанием из итога (**Residual Disclosure**).

### 5.2. Потоковый экспорт `200k+` строк в XLSX (`< 32 MiB` RAM) и PDF/A (`Typst 0.15.1`)

1. **Двухфазная развязка от пула БД:** (Фаза 1) выделенный `export_ro_pool` (`REPEATABLE READ READ ONLY`) стримит строки через `sqlx::fetch` в ограниченный канал `mpsc::channel(256)` → `spawn_blocking` пишет в `rust_xlsxwriter = "0.105.0"` (`features = ["constant_memory", "zmij"]`, **0 `chrono`**); сразу после исчерпания курсора соединение БД освобождается (`COMMIT` + `drop`); (Фаза 2) артефакт регистрируется в `FileCustodyPort` с потоковым `BLAKE3` и отдаётся через Axum с `HTTP 206 Partial Content` чанками по `64 KiB` (`axum-range = "1.0.0"`).
2. **Инварианты `rust_xlsxwriter 0.105.0`:**
   - `workbook.set_tempdir(scratch_disk_dir)` проверяется через `statfs` на Linux (`f_type != TMPFS_MAGIC` `0x01021994` — запрет `tmpfs`!).
   - `workbook.add_worksheet_with_constant_memory()?` (возвращает `Result` в `>= 0.105`), `set_zip_compression_level(3)`, потоковый `workbook.save_to_writer(&mut pipe)?` (не требует `Seek` благодаря `zip 9.0`).
   - **Барьер точности Excel (`10^15 - 1 = 999_999_999_999_999`):** суммы `|minor| <= 999_999_999_999_999` пишутся числом `(minor as f64) / 100.0` с форматом `#,##0.00` (исключительно на финальной границе отображения XLSX); свыше `10^15 - 1` и 20-значные номера счетов — строкой с `Format::set_quote_prefix()`.
   - **Защита от формульных инъекций:** строки, начинающиеся (после пробелов) с `=`, `+`, `-`, `@`, `\t`, `\r`, `\n`, очищаются от недопустимых XML 1.0 управляющих символов и пишутся через `write_string_with_format(..., quote_prefix_fmt)` с префиксом `'`.
3. **Архивный PDF/A через `Typst 0.15.1` (`typst-pdf = "=0.15.1"`):**
   - Поддерживает комбинированные стандарты: `PdfStandards::new(&[PdfStandard::A_2u, PdfStandard::Ua_1])` (или `A_2a + Ua_1`) для печатных форм и `PdfStandard::A_3u` для вложения XML ФНС/ФСБУ 4/2023.
   - Ограничители RAM: лимит `<= 5 000` строк на интерактивный PDF/A (свыше → авто-редирект в потоковый XLSX), для многостраничных карточек — нарезка на тома по `1 500` строк с принудительным вызовом **`comemo::evict(0)`** после каждого тома, семафор `Semaphore::new(2)` на параллельные компиляции и вшитые кириллические шрифты (`ignore_system_fonts`).

---

## 6. Детерминированный VOPR 10k Chaos (`aifina-vopr` + `aifina-chaos`) и Mutation Gate (`cargo-mutants`)

### 6.1. Архитектура DST (`<= 1 500 LOC`) и 6 правил детерминизма

1. Однопоточный детерминированный симулятор в `crates/aifina-vopr` + `crates/aifina-chaos` как чистая функция от `(u64_seed, git_commit_sha)`:
   - Запрет системных часов (`SimClock` с управляемым `skew_ms` `±30_000 ms`).
   - Единый `ChaCha8Rng` с 3 изолированными потоками (`set_stream(0)` — нагрузка, `1` — планировщик, `2` — инъектор отказов; включение логов не сдвигает ГСЧ).
   - Очередь событий `BinaryHeap<Reverse<ScheduledEvent>>` с tie-breaker `seq: u64`; полный запрет `HashMap`/`HashSet` (только `BTreeMap`/`BTreeSet`).
   - **Токен воспроизведения `vopr1:<16-hex-seed>:<steps>`** печатается в `stderr` ДО нулевого шага (`AIFINA_VOPR_SEED=vopr1:... cargo test`).
   - **Swarm Testing (`SwarmWeights`):** на каждом прогоне активируется случайное подмножество из `3..=12` отказов с весами `1..=100`.
   - Разделение **Safety Oracles** (проверяются на каждом из 10 000 шагов) и **Liveness Heal Window** (отказы отключаются, проверяется полная доводка `TX1 -> TX2` и совпадение `rpt_*`).

### 6.2. Каноническая матрица DST-инжекторов отказов `DST-F01..DST-F15` (`aifina-vopr`) и 9 оракулов `INV-01..INV-09`

> **Разделение пространств имён с `aifina-chaos` (`P12.5`):** `DST-F01..DST-F15` — это **15 детерминированных классов отказов** внутри однопоточного симулятора `aifina-vopr`, тогда как `F01..F15` (см. `S05.04 §4` и `P12.5 §3 Шаг 2`) — **15 end-to-end интеграционных хаос-сценариев** на реальных процессах ОС (`aifina-chaos`). Оба контура обязательны в `P12.5`.

| Код DST | Инъецируемый отказ в `aifina-vopr` | Ожидаемая реакция и оракулы |
| --- | --- | --- |
| `DST-F01` | Обрыв PG соединения mid-`COMMIT` / потеря ACK | Повтор с тем же `Idempotency-Key` → исходный `entry_id`, `0` дублей (`INV-01`, `INV-04`, `INV-07`). |
| `DST-F02` | `SQLSTATE 40001` / `40P01` (serialization / deadlock) | Детерминированный retry с упорядоченным захватом бакетов (`INV-01`, `INV-08`). |
| `DST-F03` | Шторм `SQLITE_BUSY` / `SQLITE_LOCKED` в Standalone | Ограниченный retry по `busy_timeout` либо чистый откат без частичной записи (`INV-01`). |
| `DST-F04` | Переполнение диска `ENOSPC` / `EIO` (WAL / CAS / XLSX) | Атомарный откат транзакции, удаление `.part` staging-артефакта (`INV-01`, `INV-09`). |
| `DST-F05` | Скачок часов `SimClock` `±30 s` между `TX1` и `TX2` | Fencing-токены и монотонный HLC не зависят от wall-clock; `0` дублей нумерации и пробитий закрытого периода (`INV-04`, `INV-06`). |
| `DST-F06` | Порча ровно 1 байта (инверсия бита) в CAS или бэкапе | Сверка `BLAKE3` / `SHA-256` жёстко отклоняет чтение (`CasIntegrityError`, `INV-09`). |
| `DST-F07` | OOM или исчерпание `fuel` (`Trap::OutOfFuel`) в WASM | Локализованный trap песочницы, `0` паник хоста, `ROLLBACK TO SAVEPOINT` (`INV-01`). |
| `DST-F08` | Подстановка устаревшего клона `seal.jcs` (replay) | Монотонный `seal_epoch` отвергает откат и переводит узел в защитный RO-режим (`INV-09`). |
| `DST-F09` | Падение воркера строго после `TX1` до `TX2` | Outbox-восстановитель в `heal window` идемпотентно завершает `TX2` ровно 1 раз (`INV-08`). |
| `DST-F10` | Лаг стендбая / таймаут `WAIT FOR LSN` (вкл. 8 KiB границу PG 19.0) | `NO_THROW` → `'timeout'` + прозрачный fallback на primary (`INV-08`). |
| `DST-F11` | Повторное использование «грязного» соединения Odyssey после `ABORT` | `FORCE RLS` возвращает `0` строк без 8-GUC пролога (`INV-03`). |
| `DST-F12` | Истечение `lease_token` у «зомби-воркера» | Подъём `fencing_epoch` новым владельцем блокирует запись опоздавшего воркера (`INV-04`). |
| `DST-F13` | Гонка смены `policy_epoch` при чтении `ROLLUP` счёта `70` | `RESTRICTIVE` RLS отсекает устаревшую эпоху (`403 StalePolicyEpoch`, `INV-03`). |
| `DST-F14` | Активация `KillSwitch` посреди пакета операций | Незакоммиченные мутации откатываются атомарно; баланс зафиксированных книг сохраняется (`INV-01`, `INV-06`). |
| `DST-F15` | Обрыв записи `Slot B` (torn write / truncation) до `fsync` | Несовпадение подписи/хэша TUF оставляет активным `Slot A` (`INV-09`). |

**9 инвариантов `INV-01..INV-09`:** `INV-01` глобальный баланс `Σ Dt == Σ Kt` в `i128` по `(org_id, book_id, currency)`; `INV-02` баланс каждой проводки; `INV-03` `0` пробитий `FORCE RLS` и `is_sensitive` (`k >= 3` & `<= 50%` с комплементарным подавлением); `INV-04` `0` дублей нумерации документов; `INV-05` `0` потерянных копеек и баланс НДС `76.АВ` (зачёт `<=` начисление); `INV-06` иммутабельность дайджеста закрытого периода; `INV-07` однократность `Idempotency-Key` + `409` при мутации пейлоада; `INV-08` тождественность `rpt_*` бакетов `fin_journal_line` после `heal window`; `INV-09` целостность CAS / `seal.jcs` / `Slot A/B`.

### 6.3. Mutation Testing Gate (`cargo-mutants >= 27.1`)

- Конфиг хранится в `.config/mutants.toml` (плюс симлинк `.cargo/mutants.toml -> ../.config/mutants.toml`); во всех командах CI явно передаётся `--config .config/mutants.toml` (особенность `cargo-mutants 27.1`).
- В `Cargo.workspace.toml` добавляется `[profile.mutants]` (`inherits = "test"`, `debug = "none"`, `incremental = false`), сборка ускоряется через `cargo-nextest`, линкер `mold` и `TMPDIR=/dev/shm`.
- **PR-гейт:** `cargo mutants --config .config/mutants.toml --in-diff origin/main`.
- **Nightly-гейт:** 8 параллельных шардов (`--shard K/8 --baseline=skip`) со слиянием `outcomes.json` и обязательным порогом **Mutation Score `>= 90%`** на критических крейтах `aifina-core`, `aifina-ledger`, `aifina-tax`, `aifina-authz`.

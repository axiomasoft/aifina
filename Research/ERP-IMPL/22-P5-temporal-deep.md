---
type: research
plan: ERP-IMPL
item: P8.3
consumers: [P5.3, P2.10]
verified: 2026-07-27
canon:
  - "05-Projects/03-Packages/AxiomaErpSdk/plans/erp/01_Data_Model_and_Tax_Engine.md §3.2, §3.8, §9.1 I3/I4, §9.2"
  - "05-Projects/03-Packages/AxiomaErpSdk/plans/erp/briefs/SP-10-temporal.md (Л-1..Л-12, О-1..О-11)"
inputs:
  - "findings/BP-P2-temporal.md (блюпринт — эталон сигнатур)"
  - "findings/RAG-P2-sp10-drift-temporal.md (диалект-механика)"
  - "findings/RAG-P8-stack-recheck.md (пины drift ^2.34.2 / sqlite3 ^3.5.0)"
sources:
  - "https://raw.githubusercontent.com/simolus3/drift/develop/drift/lib/src/runtime/query_builder/statements/select/custom_select.dart (проверено 2026-07-27)"
  - "https://raw.githubusercontent.com/simolus3/drift/develop/drift/lib/src/runtime/api/connection_user.dart (проверено 2026-07-27)"
  - "https://raw.githubusercontent.com/simolus3/drift/develop/extras/drift_postgres/lib/src/pg_database.dart (проверено 2026-07-27)"
  - "https://pub.dev/documentation/postgres/latest/postgres/Sql-class.html (проверено 2026-07-27)"
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/22-P5-temporal-deep.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/22-P5-temporal-deep.md"
archive_git_blob: 69d1ae9a95c96b6f704d2b63392f3d29eb431b38
---

# 22-P5-temporal-deep — спецификация темпорального слоя `axioma_data` (норматив для P5.3)

> **Статус.** Frontier-проход P8.3 поверх `findings/BP-P2-temporal.md` (эталон сигнатур) и
> `briefs/SP-10-temporal.md`. Дизайн-канон (`01 §3.2/§3.8`, D2) НЕ пересматривается — доведён
> уровень кодовой спецификации: полные Failure-ветви, конкурентность, формальные свойства,
> ловушки. Дельты к блюпринту — конечным списком §8 (Δ1–Δ7). Исполнителю P5.3 решений
> принимать не нужно: спорные места разрешены здесь либо явно помечены держателем.

---

## 0. Вердикт по `[UNVERIFIED]` Р-6 — плейсхолдеры `?` на drift_postgres

**ВЕРДИКТ (разрешён проверкой исходников, 2026-07-27): конвертации `?`→`$n` НЕТ — PG-ветка
raw-SQL обязана писать `$1, $2` явно.**

Доказательство — три звена цепочки, детерминированные первоисточники (не синтез):

1. **drift core** передаёт строку custom-запроса в executor ДОСЛОВНО, без переписывания:
   `CustomSelectStatement._executeRaw` → `e.runSelect(query, mappedArgs)` (query — исходная
   строка; `runtime/query_builder/statements/select/custom_select.dart`); тот же паттерн в
   `_customWrite` для `customStatement`/`customUpdate` (`runtime/api/connection_user.dart`).
2. **drift_postgres** исполняет полученную строку конструктором `Sql(statement, types: ...)`
   во всех путях (`runSelect`/`runCustom`/`runInsert`/`runUpdate`/`runBatched`,
   `extras/drift_postgres/lib/src/pg_database.dart`). `Sql.indexed(...)` (который умеет
   десугарить позиционные плейсхолдеры) НЕ используется нигде.
3. **postgres v3**: дефолтный `Sql()` отправляет SQL «without any modification» — серверу PG,
   который понимает только `$n`. Литеральный `?` доедет до сервера и даст syntax error (42601).

Следствия для P5.3 (нормативно):

- советующий лок пишется `SELECT pg_advisory_xact_lock($1, $2)` — только в PG-ветке
  (`dialect/`), в SQLite-ветке advisory-лока нет вовсе, поэтому `$n`-синтаксис в
  кросс-диалектный код не протекает;
- смоук из О-2 (`BP §7.2`) СОХРАНЯЕТСЯ как страховка пина: он дешёвый и поймает изменение
  поведения при будущем бампе `drift_postgres` (проверка велась по ветке develop при
  released 1.3.1 — расхождение маловероятно, но смоук делает пин самопроверяемым);
- сгенерированных drift'ом запросов вердикт не касается: их SQL drift пишет сам с верными
  плейсхолдерами диалекта; речь ТОЛЬКО про `customSelect`/`customStatement`-строки.

---

## 1. Публичный контракт и sealed-ошибки (финальные сигнатуры)

### 1.1 Интерфейс — канон `01 §3.8` дословно, заморожен

```dart
abstract interface class TemporalRepository<T extends TemporalRow> {
  /// Append новой версии: в ОДНОЙ транзакции (BEGIN IMMEDIATE на SQLite):
  /// 1) перечитать активные версии ключа, проверить non-overlap;
  /// 2) проставить superseded_by_id замещаемым версиям (если замещение);
  /// 3) вставить новую строку (recorded_at = clock.now()).
  Future<T> supersede(T newVersion, {List<String> supersedes});

  /// Срез: активные версии на дату (+ опционально as-of knowledge).
  Future<List<T>> asOf(DateTime validAt, {DateTime? knowledgeAt});
}
```

Правила транскрипции (НЕ правки API): `supersedes` в реализации получает дефолт
`= const []`; `currentSlice`/третий метод НЕ существует (Р-4: «текущий срез» = `asOf` без
`knowledgeAt` + частичный индекс); per-key выборка — внутренний `asOfKey(...)` реализации,
в баррел НЕ экспортируется.

```dart
abstract interface class TemporalRow {
  String get id;               // ULID (uuid v7-сортируемость)
  String get validFrom;        // ISO 'YYYY-MM-DD'
  String? get validTo;         // NULL = открыт; семантика [from, to)
  int get recordedAt;          // UTC epoch МИКРОсекунды
  String? get supersededById;
  int? get supersededAt;       // µs UTC; та же транзакция, что supersededById
}
```

### 1.2 Классификация ошибок — два этажа, граница нормативна

**Этаж 1 — ошибки КОНТРАКТА вызова (`ArgumentError`, вне sealed-иерархии).** Признак бага
вызывающего кода, не доменного конфликта; бросаются ДО открытия транзакции (fail-fast без
локов); прецедент — P8.2 Δ2 (`ArgumentError` вместо assert в `divRounded`):

| Условие | Ошибка |
|:---|:---|
| `validFrom`/`validTo` не матчит `^\d{4}-\d{2}-\d{2}$` или календарно невалидна (2026-02-30) | `ArgumentError` — лексикографика == хронология держится ТОЛЬКО на строгом формате |
| пустая часть бизнес-ключа (`ruleKey == ''` и т.п.) | `ArgumentError` |
| дубликаты в `supersedes` | `ArgumentError` (иначе второй UPDATE guard даст ложный `ConcurrentSupersede`, ловушка Т-9) |
| `newVersion.supersededById != null` или `supersededAt != null` | `ArgumentError` — новая версия рождается активной |

**Этаж 2 — доменные ошибки (`sealed TemporalWriteError`), транскрипция BP §4.1 без изменений
состава + правило маппинга Δ5:**

```dart
sealed class TemporalWriteError implements Exception {
  const TemporalWriteError(this.message);
  final String message;
  @override
  String toString() => '$runtimeType: $message';
}

final class SupersedeTargetNotActive extends TemporalWriteError { ... }
final class InvalidInterval          extends TemporalWriteError { ... }
final class OverlapViolation         extends TemporalWriteError { ... }
final class ConcurrentSupersede      extends TemporalWriteError { ... }
```

- `InvalidInterval` — `validFrom >= validTo` при non-NULL `validTo` (пустой/вырожденный
  интервал). Формат дат сюда НЕ входит (этаж 1).
- `OverlapViolation` — ошибка КОНТЕНТА (`01 §3.2/§3.4`, Л-9): пересечение НЕ «чинится»
  автоматически — репозиторий не знает, какой из интервалов прав (подрезать чужой = молча
  переписать чужое правило; это решение человека/контент-пакета, не write-path'а). **Δ5:**
  PG `exclusion_violation` (SQLSTATE 23P01) на темпоральной таблице транслируется в
  `OverlapViolation` с приложенным cause — страховка и прикладная проверка дают вызывающему
  ОДИН тип ошибки; сырой `PgException` наружу = дефект.
- `ConcurrentSupersede` — guard шага 6 (`affected != 1`). Под замком шага 1 недостижим
  (см. §3.3) — это tripwire нарушенной сериализации, НЕ штатная ветка; выстрел = баг
  замка, расследовать, не ретраить молча.

Инфраструктурные исключения (SQLITE_BUSY и пр.) — НЕ доменные, наружу проходят как есть;
их контракт — §3.4 (retry).

---

## 2. Алгоритм `supersede` по шагам — оба диалекта, точки отказа

Одна транзакция; различия диалектов ТОЛЬКО в шагах 1–2 (изоляция — §6).

| Шаг | SQLite | PostgreSQL | Точка отказа → исход |
|:--|:--|:--|:--|
| 0. Pre-txn валидация (чистая): формат дат, ключ, дубликаты `supersedes`, чистота `newVersion` | одинаково | одинаково | `ArgumentError` — транзакция НЕ открывалась, состояние не тронуто |
| 1. Открыть транзакцию | `transaction()` drift ≥ 2.34 == `BEGIN IMMEDIATE`: write-lock взят сразу (Р-1); `customStatement('BEGIN IMMEDIATE')` ЗАПРЕЩЁН | `BEGIN` (обычный) | SQLite: `SQLITE_BUSY(5)` после `busy_timeout` → ретраится ВЕСЬ вызов (§3.4) |
| 2. Захват ключа | — (write-lock уже взят, шаг 1) | `SELECT pg_advisory_xact_lock($1, $2)` — плейсхолдеры `$n` (вердикт §0), ключ — §3.2; ПЕРВЫЙ стейтмент транзакции, до любых чтений | PG: ожидание без таймаута; deadlock невозможен (§3.3) |
| 3. Re-read: `active := SELECT … WHERE <key> AND superseded_by_id IS NULL` | одинаково | одинаково | под замком не устареет до COMMIT |
| 4. Валидации: (a) `supersedes ⊆ active.id`; (b) интервал непуст; (c) non-overlap против `active \ supersedes` (Л-8), правило `a.from < coalesce(b.to, +∞) ∧ b.from < coalesce(a.to, +∞)`; `+∞` — только in-memory сентинел сравнения, в БД `9999-12-31` ЗАПРЕЩЁН (`01 §10.6`) | одинаково | одинаково | (a) `SupersedeTargetNotActive`; (b) `InvalidInterval`; (c) `OverlapViolation` → ROLLBACK, состояние БД не изменилось |
| 5. `recordedAt := max(clock.now().toUtc().microsecondsSinceEpoch, max(active.recorded_at) + 1)` — I4, защита от NTP-скачка и одинакового тика (Л-4); `clock` инжектируется, `DateTime.now()` запрещён | одинаково | одинаково | — |
| 6. `INSERT` новой строки: `id = ULID v7`, `superseded_by_id/superseded_at = NULL` | одинаково | одинаково (сгенерированный drift'ом SQL — плейсхолдеры его забота) | PG: 23P01 от EXCLUDE-страховки → `OverlapViolation` (Δ5) → ROLLBACK; штатно недостижим — прикладная проверка шага 4 уже отсекла |
| 7. Для каждого `sid ∈ supersedes`: `UPDATE … SET superseded_by_id = :newId, superseded_at = :recordedAt WHERE id = :sid AND superseded_by_id IS NULL`; `affected != 1` → `ConcurrentSupersede` → ROLLBACK. `valid_to` замещаемой НЕ трогается (чистый append; carve-out UPDATE `valid_to` — эксперимент mini-report SP-10, дефолт — append) | одинаково | одинаково | tripwire, см. §1.2 |
| 8. Re-select вставленной строки → return; COMMIT (PG: advisory-лок снимается сам) | одинаково | одинаково | — |

Порядок шагов — норматив; в частности замок (шаг 1–2) СТРОГО до re-read (шаг 3): перенос
лока ниже возвращает гонку lost-update (ловушка Т-8).

### 2.1 Сценарий «закрытие интервала» и атомарная пара (Δ6)

Смена правила «X действует до D, с D действует Y» — ДВА вызова `supersede` по одному ключу:

1. `supersede(X' , supersedes: [X])`, где `X'` — копия X с `valid_to = D` (закрытие —
   это тоже append новой версии со скорректированным интервалом, НЕ UPDATE живой строки);
2. `supersede(Y)`, где `Y.valid_from = D` (стык впритык `[from,to)` — НЕ overlap).

**Норматив атомарности (Δ6): оба вызова исполняются внутри ОДНОЙ внешней drift-транзакции
вызывающего** (`db.transaction(() async { await repo.supersede(X'…); await repo.supersede(Y…); })`).
Вложенные `transaction()` drift присоединяются к внешней; advisory-лок PG по одному ключу
реентерабелен в рамках транзакции. Без внешней транзакции между COMMIT'ами существует окно,
в котором `asOf(d ≥ D)` не видит ни X, ни Y — «дыра знания»; свойство S11 (§7) делает это
окно тестируемым. `TemporalRepository` batch-метода НЕ получает (API заморожен) —
атомарность пары ответственность вызывающего, композируемость через вложенную транзакцию
обязан гарантировать репозиторий (тест на вложенный вызов — часть P5.3).

Ретро-поправка — один вызов: новая версия с прошлым `valid_from`, свежим `recorded_at`,
`supersedes: [oldId]`; совпадающий интервал НЕ overlap (шаг 4c исключает `supersedes`).

---

## 3. Конкурентность

### 3.1 SQLite — `BEGIN IMMEDIATE` + `busy_timeout`

- drift ≥ 2.34.0 открывает КАЖДЫЙ `transaction()` как `BEGIN IMMEDIATE` (пин волны
  `drift ^2.34.2`, P8.1) — write-lock берётся на входе, read→write upgrade-гонки нет.
- Harness обязан ставить `PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;
  PRAGMA foreign_keys = ON;` — `busy_timeout` работает именно ПОТОМУ, что лок берётся
  на `BEGIN`: второй писатель ЖДЁТ до 5 с, не падает мгновенно.
- Профили деплоя (`01 §7.1`) гарантируют одного писателя по построению; слой всё равно
  обязан быть корректен при нарушении допущения (тест S9) — деградация до ожидания/ошибки,
  никогда до overlap.

### 3.2 PostgreSQL — xact-scoped advisory lock

- ТОЛЬКО `pg_advisory_xact_lock` (session-scoped `pg_advisory_lock` при обрыве соединения
  из пула повисает — Л-2); снимается на COMMIT/ROLLBACK сам, безопасен при
  PgBouncer transaction pooling.
- **Ключ лока (Δ2, generic-обобщение Р-3):** 2-int форма
  `(fnv1a32(tableName), fnv1a32(keyParts.join('\x1F')))` — hash КЛИЕНТСКИЙ (FNV-1a 32,
  `toSigned(32)` — pg int4 signed; серверный `hashtext()` невоспроизводим в Dart).
  Первый int пространство-разделяет таблицы, второй хэширует составной бизнес-ключ
  (для `tax_rule` это `(rule_key, jurisdiction_id)` — семантика Р-3 сохранена).
  Коллизия любого из хэшей = более грубая сериализация; корректность не страдает, фиксируем
  как норму.
- Таймаут на лок НЕ ставится (v1): транзакция supersede короткая (мс), очередь по ключу
  мелкая; `lock_timeout` добавлять только по факту метрик (Pending Work exec'а, не сейчас).

### 3.3 Отсутствие deadlock — по построению

Транзакция supersede берёт РОВНО ОДИН advisory-лок, ПЕРВЫМ стейтментом, до любых строчных
локов; строки одного бизнес-ключа обновляются только под его замком. Два конкурирующих
supersede либо не пересекаются по ключу (независимы), либо сериализуются одним замком —
циклического ожидания не существует. Нарушить это может только код, берущий второй
advisory-лок внутри транзакции — запрещено нормативно.

### 3.4 Retry-контракт (SQLITE_BUSY / BUSY_SNAPSHOT)

- **Ретраится ВЕСЬ вызов `supersede()`** (транзакция целиком), никогда — отдельный стейтмент
  внутри неё: re-read шага 3 при повторе отсечёт проигравшего
  (`SupersedeTargetNotActive`/`OverlapViolation` — уже ДОМЕННЫЙ исход, не ретраить).
- Ретраябельные коды: `SQLITE_BUSY` (5) — истёк `busy_timeout`; `SQLITE_BUSY_SNAPSHOT`
  (517) — WAL-снапшот устарел. С `BEGIN IMMEDIATE` с первого стейтмента 517 в write-path
  почти исключён, но код обязан считать его ретраябельным (может прилететь из смешанных
  read/write сценариев соединения).
- Пин `sqlite3 ^3.5.0` (P8.1) обязателен: до 3.4.0 statement-cache после BUSY_SNAPSHOT
  перманентно клинил соединение (wedged connection, drift #3830) — ретрай на клине
  бесполезен, это чинится только пином.
- Доменные `TemporalWriteError` и `ArgumentError` НЕ ретраятся никогда.
- Ретрай живёт у ВЫЗЫВАЮЩЕГО (контракт BP сохранён): политика (попытки/джиттер) —
  свойство профиля деплоя, не слоя. P5.3 кладёт внутренний хелпер
  `retryOnBusy<T>(Future<T> Function() action, {int maxAttempts = 3})` в
  `temporal/` (jitter 10–50 мс), баррел его НЕ экспортирует (не расширение публичного API).
- PG-ветке retry-обвязка не нужна: ожидание на advisory-локе штатно блокирующее.

---

## 4. `asOf` — семантика и предикаты (диалект-идентичные)

SQL-текст предикатов ОДИНАКОВ на обоих диалектах (даты — TEXT ISO, лексикографика;
`recorded_at`/`superseded_at` — INTEGER µs): диалектной ветки в `asOf` НЕТ вовсе.

- **Текущее знание** (`knowledgeAt == null`): `superseded_by_id IS NULL AND valid_from <= :d
  AND (valid_to IS NULL OR :d < valid_to)`. Предикат «текущести» — БУКВАЛЬНО
  `superseded_by_id IS NULL` (не `= NULL`, не COALESCE), иначе частичный индекс `*_current`
  не возьмётся планировщиком (О-8).
- **As-of-knowledge**: `recorded_at <= :K AND (superseded_at IS NULL OR superseded_at > :K)
  AND <валидность как выше>`; `K = knowledgeAt.toUtc().microsecondsSinceEpoch`.
- **Дата-параметр (`validAt`) — норматив:** читаются ТОЛЬКО компоненты Y-M-D переданного
  `DateTime` КАК ЕСТЬ (`toIso8601String().substring(0, 10)`); `toUtc()` к `validAt` НЕ
  применяется — конверсия зоны сдвинула бы календарную дату (ловушка Т-2). `knowledgeAt`,
  напротив, — instant, конвертируется в UTC µs обязательно. Зафиксировать в dartdoc:
  рекомендованная форма вызова — date-only `DateTime(y, m, d)`.
- **Детерминизм по построению (Δ4):** результат сортируется `ORDER BY <key-колонки>,
  valid_from, id` — два вызова на неизменном состоянии обязаны быть побайтно идентичны
  (свойство S4); порядок, зависящий от плана запроса, — дефект.
- `asOf(v, knowledgeAt: K→∞) == asOf(v)` — эквивалентность двух форм (S6).
- Внутренний `asOfKey(keyParts, validAt, {knowledgeAt})` — те же предикаты + фильтр ключа;
  нужен резолверу (P6.1) и EXPLAIN-тестам; НЕ публичный API.

---

## 5. Страховка non-overlap

Три слоя, зоны ответственности не смешиваются:

1. **Прикладной (оба диалекта, ЕДИНСТВЕННЫЙ на SQLite):** шаг 4c транзакции supersede.
   На SQLite декларативного эквивалента EXCLUDE не существует — одна линия защиты
   осознанно (ADR-015, `01 §7.2` п.5); О-9d фиксирует это тестом, а дисциплину
   «писать только через supersede» держат `@Temporal` + линт `no_temporal_update` (SP-9)
   + PG-роли.
2. **PG-страховка (декларативная):** `btree_gist` + generated `daterange` STORED
   (`daterange(valid_from::date, valid_to::date, '[)')`, NULL → открытый конец) +
   **частичный** `EXCLUDE USING gist (<key-колонки> WITH =, validity WITH &&)
   WHERE (superseded_by_id IS NULL)`. Raw-SQL миграции отдельным слоем (Migrator drift —
   SQLite-specific, Л-11); DDL-шаблон — `BP §5` (миграции 002/004), для доменных таблиц
   P6/P7 воспроизводится per-таблица.
   - НЕ UNIQUE и НЕ `WITHOUT OVERLAPS` (Р-5/Р-8): канон допускает НЕСКОЛЬКО активных
     версий с непересекающимися интервалами, а `UNIQUE … WITHOUT OVERLAPS` (PG18)
     не бывает частичным — ловил бы замещённые ретро-версии с совпадающим интервалом
     (ложные падения V-RETRO). Замена EXCLUDE на UNIQUE запрещена нормативно.
3. **Роли (PG):** `REVOKE UPDATE, DELETE` на темпоральных таблицах для роли приложения +
   `GRANT UPDATE (valid_to, superseded_by_id, superseded_at)` — carve-out §3.8 (Л-12:
   проверять под ролью, НЕ владельцем таблицы — иначе страховка «проверена» вхолостую).

Индексы (оба диалекта, DDL идентичен): `*_key_valid (<key>, valid_from)` и частичный
`*_current (<key>) WHERE superseded_by_id IS NULL` — НЕ UNIQUE (Р-5).

---

## 6. Карта диалект-различий — ЕДИНСТВЕННОЕ место ветвления

Всё различающееся изолируется в `db/dialect/` (P5.2) хуком; `DriftTemporalRepository`
диалект НЕ проверяет сам — зовёт хук:

```dart
/// Реализуется в db/dialect/ (P5.2). Темпоральному слою диалект не виден.
abstract interface class TemporalDialectHooks {
  /// Захват сериализации ключа. SQLite: no-op (BEGIN IMMEDIATE уже взял write-lock).
  /// PG: SELECT pg_advisory_xact_lock($1, $2) — Δ2-ключ, $n-плейсхолдеры (вердикт §0).
  Future<void> acquireKeyLock(String tableName, List<String> keyParts);

  /// Маппинг инфраструктурных ошибок стража: PG 23P01 → OverlapViolation (Δ5); иначе null.
  TemporalWriteError? mapGuardError(Object dbError, String tableName);
}
```

| Различие | SQLite | PG | Где живёт |
|:--|:--|:--|:--|
| Старт транзакции | `BEGIN IMMEDIATE` (drift ≥2.34 сам) | обычный `BEGIN` | drift, кода нет |
| Сериализация ключа | write-lock БД целиком | advisory-лок по ключу | `dialect/` (`acquireKeyLock`) |
| Плейсхолдеры raw-SQL | `?` | `$n` (вердикт §0) | только внутри PG-ветки `dialect/` |
| Декларативный страж non-overlap | нет (одна линия защиты) | частичный EXCLUDE | raw-SQL миграции PG-профиля |
| Маппинг ошибки стража | — | 23P01 → `OverlapViolation` | `dialect/` (`mapGuardError`) |
| ext-JSON индекс | generated VIRTUAL + индекс | expression-индекс `#>>` | per-dialect миграции (скоуп P5.4) |
| EXPLAIN-проверка | `EXPLAIN QUERY PLAN` содержит имя индекса | `EXPLAIN (FORMAT JSON)` + `ANALYZE` + `SET LOCAL enable_seqscan=off` | тест-харнесс |

Предикаты asOf, типы колонок, порядок шагов supersede, sealed-ошибки — диалект-инвариантны
по построению; появление `if (dialect)` вне `db/dialect/` — дефект (линт P5.2).

---

## 7. Формальные свойства (stateful, kiri_check) — обязательный контур P5.3

Генератор операций (общий для S1–S8): последовательности 50–200 операций `supersede` над
3–5 `rule_key` × 2–3 `jurisdiction_id`; интервалы случайные `[from,to)` и open-ended,
ретро (`from` в прошлом), стыки впритык (`a.to == b.from` — НЕ overlap), `supersedes` ⊆
активных эталонной модели (плюс заведомо невалидные операции для Failure-ветвей); сид
фиксируется и логируется (CI-детерминизм, `01 §9.2`). Часы — ТОЛЬКО инжектированный
скриптованный `Clock` (иначе S10-паритет невозможен — ловушка Т-3). Модель — эталонная
in-memory реализация той же семантики (`active \ supersedes`, Л-8). `[UNVERIFIED]` точные
имена stateful-API kiri_check 1.3.1 (`Behavior`/`Command`, параметры seed/trials) — сверить
с dartdoc перед кодингом (Р-7); держатель — exec P5.3/P2.10.

| # | Свойство | Формулировка |
|:--|:--|:--|
| S1 | Non-overlap (I3, блокирующий) | для всех сгенерированных последовательностей ops, после КАЖДОЙ операции: для всех ключей k и пар активных версий a ≠ b ключа k: ¬(a.from < coalesce(b.to,∞) ∧ b.from < coalesce(a.to,∞)) |
| S2 | Атомарность отказа | для всех ops: операция, завершившаяся `TemporalWriteError`/`ArgumentError`, не меняет наблюдаемое состояние (полный снапшот таблицы до == после) |
| S3 | Соответствие модели | для всех ops: после каждой операции множество строк БД == состояние эталонной in-memory модели |
| S4 | Детерминизм asOf | для всех состояний s и validAt: два вызова `asOf` подряд → побайтно идентичные списки (Δ4-сортировка) |
| S5 | Однозначность среза | для всех validAt и ключей k: |asOf(validAt) ∩ k| ≤ 1 (следствие S1 + `[from,to)`) |
| S6 | Эквивалентность форм | для всех validAt: `asOf(v, knowledgeAt: K*) == asOf(v)`, где K* > max(recorded_at) состояния |
| S6' | Неизменяемость прошлого знания | для всех операций op и пар (v, K) с K < момента op: `asOf(v, knowledgeAt: K)` до op == после op (append-only: новое знание не переписывает старое) |
| S7 | Монотонность recorded_at (I4) | для всех цепочек по `superseded_by_id`: recorded_at строго возрастает вдоль цепочки; включая сценарий замороженного fake-clock (два supersede в один тик — правило `max(now, prev+1µs)`) |
| S7' | Консистентность денормализации | для всех строк r с `superseded_by_id != NULL`: `r.superseded_at == recorded_at(строки r.superseded_by_id)` (Δ7) |
| S8 | Ацикличность (I4) | для всех строк: обход по `superseded_by_id` терминируется за ≤ N шагов (N = число строк) на строке с `superseded_by_id IS NULL` |
| S9 | Конкурентный supersede (детерминированный сценарий, не PBT) | 2 соединения, конфликтующие supersede одного ключа: ровно один победитель; проигравший получает `TemporalWriteError` (штатно `SupersedeTargetNotActive`/`OverlapViolation`); S1 держится; SQLite: без SQLITE_BUSY-паник сквозь retry-контракт §3.4; PG: N=50 конфликтных пар без deadlock/lost update + смоук `$1,$2` (§0) |
| S10 | Диалект-паритет | для всех зафиксированных сидов: одна последовательность ops на SQLite и PG → канонический дамп (сортировка `(key, recorded_at)`, `toCanonicalString`, канонизированный JSON) → sha256 совпадает бит-в-бит; расхождение — находка-блокер, «нормализовать» дампы под совпадение запрещено |
| S11 | Пара закрытия без дыры (Δ6) | для всех атомарных пар закрытия (X'→`to=D`, Y→`from=D`) внутри одной внешней транзакции: после COMMIT для всех d ∈ [X.from, горизонт]: ровно одна активная версия ключа покрывает d (стык без дыры и без overlap); вне транзакции пары — окно дыры существует by design и НЕ является дефектом слоя |

Golden-векторы (`BP §7.3`, brief §8): V-BOUNDARY, V-RETRO, V-NDS-2026, V-B1, V-CLOSE —
один раннер на обоих диалектах; переезжают в regression-suite D7 без переписывания.

---

## 8. Дельты к блюпринту (конечный список; канон НЕ тронут)

| Δ | Что | Почему |
|:--|:--|:--|
| Δ1 | Вердикт Р-6 РАЗРЕШЁН (§0): конвертации `?`→`$n` нет, PG-ветка raw-SQL пишет `$1, $2`; смоук О-2 сохраняется как страховка пина | Проверка исходников drift/drift_postgres/postgres 2026-07-27 — fallback-ветка BP становится единственной нормой |
| Δ2 | Advisory-ключ generic-слоя: `(fnv1a32(tableName), fnv1a32(keyParts.join('\x1F')))` вместо пары `(fnv1a32(rule_key), fnv1a32(jurisdiction_id))` | BP писал PoC для одной таблицы; generic-реализация D7 обслуживает произвольные бизнес-ключи (`(param_key, year)`, `set_key`, …); 2-int форма и семантика коллизий Р-3 сохранены |
| Δ3 | Pre-txn валидация контракта вызова → `ArgumentError` (формат дат strict-ISO + календарь, пустой ключ, дубликаты `supersedes`, «грязная» новая версия) | Лексикографика дат == хронология только на строгом формате; дубликаты ломают guard шага 7 ложным `ConcurrentSupersede`; прецедент P8.2 Δ2 |
| Δ4 | Детерминированный `ORDER BY (<key>, valid_from, id)` результатов `asOf`/`asOfKey` | Свойство S4 недоказуемо при порядке «как отдал планировщик»; паритет-дамп и golden-раннер получают стабильный порядок бесплатно |
| Δ5 | PG 23P01 (exclusion_violation) на темпоральной таблице → `OverlapViolation` (cause прилагается) через `mapGuardError` | Единый тип ошибки для вызывающего независимо от того, какой слой поймал; сырой `PgException` наружу — дефект |
| Δ6 | Норматив атомарной пары закрытия: оба `supersede` в одной внешней drift-транзакции; репозиторий обязан быть композируемым (вложенный `transaction()` присоединяется) | Между отдельными COMMIT'ами пары существует «дыра знания» для `asOf(d ≥ D)`; API batch-метода не получает (заморожен) — атомарность отдаётся вызывающему явно, S11 делает контракт тестируемым |
| Δ7 | Инвариант S7': `superseded_at` замещённой == `recorded_at` заместителя — проверяемое свойство | Денормализация as-of-knowledge (brief §3) без этого инварианта тихо расходится с осью recorded_at |

Расхождений блюпринта с каноном `01 §3.2/§3.8` не найдено (сверено построчно: сигнатуры,
конвенции колонок, запреты UPDATE/DELETE, non-overlap-ключ, NULL-семантика).

---

## 9. Ловушки реализации (что исполнитель сделает не так — и чем это ловится)

| Т | Ловушка | Механизм отлова |
|:--|:--|:--|
| Т-1 | `?`-плейсхолдеры в PG-ветке raw-SQL (advisory lock, EXPLAIN-запросы) — PG syntax error 42601 | Смоук в S9/О-2 первым тестом PG-харнесса; вердикт §0 в dartdoc PG-ветки |
| Т-2 | `validAt.toUtc()` перед вырезанием даты — календарная дата сдвигается для зон восточнее UTC (полночь МСК → вчера UTC) | Unit-тест: `asOf(DateTime(2026,1,1))` == `asOf(DateTime(2026,1,1,0,30))` в TZ=Europe/Moscow; норматив §4 |
| Т-3 | Паритет-дамп с живыми часами — `recorded_at` различается между прогонами/движками, sha256 не совпадает никогда (флак вместо сигнала) | S10 обязан инжектировать скриптованный `Clock`; harness без fake-clock — красный код-ревью |
| Т-4 | UNIQUE на частичный индекс `*_current` или `UNIQUE … WITHOUT OVERLAPS` вместо частичного EXCLUDE | Golden V-BOUNDARY (несколько активных версий) и V-RETRO (замещённая с тем же интервалом) падают; норматив §5 |
| Т-5 | `valid_to` в предикате через `= NULL`/COALESCE или `IS NULL` не первым дизъюнктом — строки с открытым концом выпадают, частичный индекс не берётся | S1/S5 на open-ended интервалах; EXPLAIN-тест О-8 (план обязан содержать `*_current`) |
| Т-6 | drift `dateTime()` для `recorded_at`/`superseded_at` — секундная гранулярность, I4 и паритет ломаются | S7 с fake-clock (два supersede в один тик); тип колонки INTEGER µs — норматив §1.1 |
| Т-7 | Retry отдельного стейтмента вместо всего вызова — частично применённая транзакция или задвоенный INSERT | Норматив §3.4; S9 после инъекции BUSY (тест с занятым соединением) проверяет целостность |
| Т-8 | Advisory-лок взят ПОСЛЕ re-read (или не первым стейтментом) — окно lost-update возвращается | S9 на PG (50 конфликтных пар): проигравший обязан видеть замещённый target |
| Т-9 | Дубликат id в `supersedes` — второй UPDATE guard срабатывает `affected != 1` → ложный `ConcurrentSupersede` | Δ3-валидация (ArgumentError до транзакции); негативный unit-тест |
| Т-10 | `pg_advisory_lock` (session) вместо `pg_advisory_xact_lock` — лок висит после обрыва соединения из пула | Код-ревью по grep `pg_advisory_lock(`; S9-тест с killed-соединением (опционально) |
| Т-11 | Пара закрытия без внешней транзакции в вызывающем коде — «дыра знания» между COMMIT'ами | S11 + golden V-CLOSE; dartdoc `supersede` обязан описывать Δ6-норматив |
| Т-12 | `fnv1a32` без `toSigned(32)` — значения > 2^31 не влезают в pg int4, ошибка биндинга | Unit-тест hash'а на строке с высоким битом (эталонные векторы FNV-1a) |
| Т-13 | Сырой `PgException` 23P01 наружу вместо `OverlapViolation` — вызывающие ловят разные типы на разных диалектах | Негативный PG-тест: raw-INSERT пересечения через репозиторий-обход → ожидается именно `OverlapViolation` (О-9a + Δ5) |
| Т-14 | `ORDER BY id` для временной семантики — ULID сортируем по генерации, при ретро порядок id ≠ порядок валидности (Л-10) | Код-ревью + S4 (сортировка Δ4 нормативна); ретро-векторы в генераторе S1 |

---

## 10. Открытые остатки (держатели названы)

- `[UNVERIFIED]` точные имена stateful-API `kiri_check` 1.3.1 (Behavior/Command, seed/trials)
  — сверить с dartdoc перед кодингом; держатель exec P5.3/P2.10 (Р-7).
- Вариант 6b (carve-out `UPDATE valid_to` при закрытии) — эксперимент mini-report SP-10
  (P2.10), дефолт — чистый append (§2 шаг 7); если эксперимент перевернёт дефолт — новый D#.
- `lock_timeout` для advisory-лока — не вводится в v1 (§3.2); пересмотр только по метрикам
  эксплуатации.
- Generic-параметризация Drift-реализации (форма адаптера таблица/companion) — окончательная
  подпись по выводам mini-report SP-10 (`BP §8`); контракт `TemporalDialectHooks` (§6) при
  этом не меняется.

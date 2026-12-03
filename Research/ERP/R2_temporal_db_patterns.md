---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/R2_temporal_db_patterns.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/R2_temporal_db_patterns.md"
archive_git_blob: 967201481a35b68748663e487a4a0abbfd0983cb
---

# R2 — Паттерны темпоральных БД и rule-engine-as-data для налоговых правил

> Исследование для дизайн-программы Axioma (AxiomaErpSdk / AiFina / AiResto).
> Дата: 2026-07-07. Контекст: Dart everywhere, Drift ORM поверх SQLite (AiResto, on-premise) и PostgreSQL (AiFina cloud, Serverpod), двойная запись, append-only JournalEntry, Money = int minor units. Цель — «идеальная БД»: расширяемая, с темпоральной моделью налогового законодательства (правила «с даты по дату» + «зоны актуальности» регион/муниципалитет), без legacy-костылей 1С.

---

## 1. SQL:2011 temporal tables: что реально доступно

### 1.1 Состояние стандарта и движков

SQL:2011 определяет четыре темпоральных блока: application-time period tables (`PERIOD FOR` + автосплит строк при UPDATE/DELETE), темпоральные PK/FK (`WITHOUT OVERLAPS`), system-versioned tables (`PERIOD FOR SYSTEM_TIME` + `WITH SYSTEM VERSIONING`, запросы `AS OF SYSTEM TIME`) и битемпоральные таблицы (комбинация).

| Возможность | PostgreSQL 17 | PostgreSQL 18 | SQLite (2025) |
|:---|:---|:---|:---|
| Range-типы (`daterange`, `tstzrange`) + exclusion constraints | ✅ (давно) | ✅ | ❌ (нет range-типов) |
| Темпоральный PK/UNIQUE `WITHOUT OVERLAPS` | ❌ | ✅ **нативно** (range + btree_gist) | ❌ |
| Темпоральный FK с `PERIOD` (валид-время referential integrity) | ❌ | ✅ **нативно** | ❌ |
| `PERIOD FOR` c автосплитом строк (application-time) | ❌ | ❌ | ❌ |
| System-versioned tables (`WITH SYSTEM VERSIONING`, `AS OF`) | ❌ | ❌ | ❌ |
| Битемпоральные таблицы из коробки | ❌ | ❌ | ❌ |

Источник: PostgreSQL wiki Temporal Extensions, Wikipedia SQL:2011. Итог: **PG 18 даёт нативные constraint'ы валид-времени (WITHOUT OVERLAPS, темпоральные FK), но НЕ system versioning**. История транзакций — только триггеры/расширения.

### 1.2 Расширения PostgreSQL

| Расширение | Что даёт | Статус | Пригодность для Axioma |
|:---|:---|:---|:---|
| `periods` | PERIOD-типы + SYSTEM VERSIONING по семантике SQL:2011/2023; uni/bi/tri-temporal; time-sliced запросы | Самое близкое к стандарту | ❌ C-extension, недоступен на managed-облаках и бесполезен для SQLite-паритета |
| `temporal_tables` (+ PL/pgSQL rewrite) | System-time через триггеры + history-таблица | C-версия в maintenance mode; PL/pgSQL-порт для RDS/Cloud SQL | ⚠️ Паттерн полезен, само расширение — нет |
| `pg_bitemporal` | Valid + transaction time | Нишевое, документация скудная (слайды) | ❌ |

### 1.3 SQLite

Нативной темпоральной поддержки нет и не планируется (changelog до 2026 — ничего). Всё делается конвенциями схемы:
- `valid_from`/`valid_to` колонки + фильтры `WHERE valid_from <= :t AND (:t < valid_to OR valid_to IS NULL)`;
- history-таблицы через триггеры `AFTER INSERT/UPDATE/DELETE`;
- битемпоральность — две пары колонок (`valid_from/valid_to`, `sys_from/sys_to`), append-only дисциплина через триггеры;
- non-overlap **нельзя** выразить constraint'ом (нет exclusion constraints) — проверять на уровне приложения/триггера.

Источники: sqlite.org/changes, ohnekontur.de (temporal tables in SQLite).

### 1.4 Что реализуемо поверх Drift (Dart)

Drift — SQLite-first; PostgreSQL через `drift_postgres` (стабильная линия **1.3.x** — API «unlikely to break» по официальным докам, но слой моложе SQLite-пути: покрытие PG-операторов частичное, для миграций рекомендованы внешние инструменты / `enableMigrations: false`; известны трения с multi-module + `.drift`-файлами). *(Исправлено при верификации V2 2026-07-07: ранее ошибочно значился «alpha» — это статус старой 0.1.0.)* Следствия:

1. **Темпоральность — только на уровне схемы приложения**, не движка. Колонки `valid_from`/`valid_to` (+ при битемпоральности `recorded_at`/`superseded_at`) как обычные Drift-колонки — работает идентично на обоих бэкендах.
2. **Триггеры** — не первоклассный API Drift, но полностью доступны как raw SQL в миграциях (`customStatement` / `.drift`). Придётся держать **два набора DDL** (SQLite / PG) для history-триггеров, если они вообще нужны.
3. **Нельзя опираться** на PG-специфику (range-типы, exclusion, WITHOUT OVERLAPS из PG18) в общем пути — SQLite-паритет = lowest common denominator. PG-constraint'ы можно добавлять как *дополнительную* страховку в PG-миграциях (defense in depth), но инвариант non-overlap обязан проверяться в Dart-слое (repository/domain), чтобы SQLite-инсталляции были так же защищены.
4. **Рекомендация**: не триггеры, а **append-only дисциплина в repository-слое SDK** — вся запись темпоральных таблиц идёт через один Dart API (`TemporalRepository.supersede(...)`), который в одной транзакции закрывает старую версию и вставляет новую. Это (а) одинаково на обоих движках, (б) тестируемо, (в) согласуется с уже принятым решением «плагины только через AxiomaContext». Триггеры оставить как опциональный страховочный слой на PG.

Источники: drift.simonbinder.eu (platforms/postgres, setup, tables), pub.dev/drift_postgres.

---

## 2. Bitemporal vs effective dating: когда что

### 2.1 Термины

- **Valid time** — когда факт истинен в реальном мире («НДС 20% с 2019-01-01»).
- **Transaction time (system/record time)** — когда факт стал известен системе (когда строка записана/заменена).
- **Effective dating** = только valid time (`valid_from`/`valid_to`) — паттерн Fowler **Effectivity**.
- **Bitemporal** (Snodgrass) = обе оси; отвечает и «что было верно на дату D», и «что система *считала* верным на дату D по состоянию знаний на дату K».

Fowler-спектр: **Audit Log** (лог изменений, дёшево, но плохо для запросов «на дату») → **Temporal Property/Object** (значение как функция времени) → **Effectivity** (интервалы действия) → **Bitemporal** (Effectivity + transaction time). Источники: martinfowler.com/eaaDev/TemporalProperty.html, лекция Fowler по bitemporal history.

### 2.2 Критерии выбора

| Достаточно effective dating (valid_from/valid_to + audit log), если | Нужна битемпоральность, если |
|:---|:---|
| Вопрос всегда «какая ставка была верна на дату D» с позиции *текущего* знания | Нужно «что система знала на момент подачи декларации» (as-of по обеим осям) |
| Ретроактивные изменения редки и оформляются отдельными корректировочными проводками | Законодательство регулярно меняет ставки/классификации **задним числом** |
| Аудитора устраивает финальная effective-timeline + неизменяемые документы | Аудитор/ФНС может спросить: «покажите расчёт по данным, существовавшим на дату X» |
| Система — reporting-слой поверх другого system of record | Система — **system of record**, используемый в спорах/проверках |

### 2.3 Вердикт для Axioma

**Ключевое наблюдение: у Axioma битемпоральность уже наполовину есть бесплатно.** Append-only JournalEntry + сторно-only = transaction time на уровне *фактов*: проводки никогда не переписываются, посчитанный налог зафиксирован в документе навсегда. Поэтому:

- **Транзакционные данные (проводки, чеки, документы)**: НЕ нужна отдельная битемпоральная механика — append-only журнал + snapshot применённых правил в документе покрывают transaction time. Это ровно паттерн Odoo (см. §3): «история сохраняется неизменяемостью документа».
- **Налоговые правила (TaxRule)**: **лёгкая битемпоральность** — effective dating (`valid_from`/`valid_to`) как основная ось + append-only версии правил (`recorded_at`, `superseded_by_id`) вместо UPDATE. Ретроактивная поправка = новая версия строки с тем же valid-интервалом и более поздним `recorded_at`. Это ~4 колонки и нулевая инфраструктура, но полностью отвечает на «что система знала при расчёте» и «что стало известно позже».
- **Справочники (COA, категории, ставки-константы)**: effective dating (SCD2-стиль, см. §5); полная битемпоральность не нужна.

Обоснование: РФ-специфика — ретроактивные разъяснения Минфина/ФНС и региональные законы «задним числом» случаются, значит след «as recorded» нужен; но тяжёлые Snodgrass-запросы sequenced/nonsequenced по двум осям — нет. [UNVERIFIED: частотность ретроактивных изменений ставок в РФ — оценка, не измерена.]

---

## 3. Как реальные системы моделируют налоговые правила

| Система | Модель правила | Темпоральность | Регионы/зоны | Формулы |
|:---|:---|:---|:---|:---|
| **SAP** (condition technique) | Полностью **данные**: tax procedure (схема шагов расчёта) → condition types → access sequences (стратегия поиска от специфичного ключа к общему) → condition tables (ключ = страна/код/завод/материал/…) → condition records (ставка + validity) | Condition records имеют `valid_from/valid_to` (флаг «validity periods» на таблице); движок берёт запись по дате документа | Jurisdiction codes (TAXUSJ/TAXUSX), ключевые поля condition table | Процедура = декларативная схема (шаг, база, account key); TAXINN — чисто data-driven; TAXINJ — гибрид с формулами (считается legacy) |
| **Odoo** (account.tax) | Запись `account.tax`: `amount_type` (percent / fixed / division / group), `children_tax_ids`, repartition lines (распределение по счетам), `include_base_amount` для каскадов | **НЕТ validity dates!** Смена ставки = новая tax-запись, старая архивируется (`active=false`); история сохраняется неизменяемостью проведённых документов | Fiscal positions: auto_apply по country/country_group/state/ZIP → подмена налога и счёта (с 18.3 маппинг перенесён на сами налоги) | Ограниченный enum типов расчёта; сложные случаи — локализационные Python-модули |
| **Avalara / Vertex** | «Content-driven engine»: stateless движок + гигантская контент-БД (юрисдикции-полигоны, ставки, taxability matrix продукт×юрисдикция, sourcing rules, пороги) | Всё содержимое версионировано **effective dates**; движок всегда резолвит «current as of transaction date», обновления контента непрерывные (Avalara) или пакетные (Vertex on-prem) | Rooftop-геокодирование → стек перекрывающихся юрисдикций (state/county/city/district) через полигоны | Правило = структурированная сущность (условия + формула rate/basis/caps/tiers), НЕ код; Vertex «Text-to-Tax-Rule Agents» — NLP→структурированное правило |
| **Tryton** | Нормализованный домен: Tax (fixed/percentage, compounding, children, **date range прямо на налоге**), Tax Group, Tax Rule (подстановка налога по критериям, строки правил тоже с start/end датами), Tax Code (иерархия для отчётности) | Даты — часть определения налога и матчинга правила | Через критерии Tax Rule | Enum типов + подстановки; формул нет |
| **ERPNext** | Шаблоны: Sales/Purchase Taxes and Charges Template (строки налогов документа), Item Tax Template (переопределение по товару/группе), Tax Category (роутинг-ключ), Tax Rule (селектор шаблона по клиенту/категории/штату/validity) | Item Tax Template имеет `valid_from`; резолюция по posting date, fallback на запись без даты | Tax Rule по state/стране | Enum типов строки (rate/actual/on previous row) |
| **1С** (анти-референс + образец) | **Периодические регистры сведений**: ключ = «Период + измерения (СубъектРФ, ОКТМО/муниципалитет, вид налога, режим, категория плательщика)», ресурсы = ставка/лимит/льгота | Каждое изменение = новая строка с датой начала; выборка «СрезПоследних(дата, отбор)» = max(period) ≤ D | **Прямо в ключе регистра**: измерения СубъектРФ + ОКТМО — региональные ставки УСН, муниципальный торговый сбор | Логика расчёта — в коде конфигурации; регистр хранит только параметры |

**Выводы из обзора:**
1. **Никто из лидеров не хранит формулы как произвольный код в БД.** Доминирующий паттерн — «правило = строка параметров в таблице с типизированным ключом-контекстом и validity», а схема расчёта — декларативная последовательность шагов (SAP procedure) или enum типов (Odoo/Tryton).
2. **Access sequence SAP** (поиск от самого специфичного ключа к общему: регион+категория+товар → регион+категория → регион → страна) — золотой паттерн для «зон актуальности» Axioma. 1С решает то же измерениями регистра, но без явного fallback-каскада.
3. **Odoo-паттерн неизменяемости документа** (посчитанный налог живёт в строках документа, а не пересчитывается из мастер-данных) обязателен — Axioma его уже имеет через append-only journal.
4. Модель Avalara «контент как данные с effective dates + stateless чистый движок» — прямой прообраз для канала обновлений налогового контента Axioma (RegHub как дистрибутор «tax content packs»).

---

## 4. Расчёт налога как чистая функция: где хранить формулы

Целевая сигнатура: `TaxResult = calc(rules_as_of(date, zone, context), facts)` — детерминированная чистая функция.

### 4.1 Сравнение носителей логики

| Носитель | Плюсы | Минусы | Аудируемость |
|:---|:---|:---|:---|
| **Dart-код (движок) + параметры в БД** — «SAP-путь» | Типизация, тесты, CI, производительность; формулы ревьюятся как код | Смена *структуры* расчёта = релиз SDK; параметры (ставки) меняются данными — этого хватает для 95% изменений НК РФ | Высокая, если движок версионирован и версия зафиксирована в расчёте (OpenFisca-подход: «law as tested code») |
| **SQL/хранимые процедуры** | Близко к данным | Нетестируемо, непереносимо SQLite↔PG, непрозрачно для аудита | Низкая |
| **CEL** (Common Expression Language) | Только выражения — нет циклов/рекурсии → гарантированная терминация и детерминизм; статическая типизация/AOT-валидация; host контролирует окружение; есть Dart-пакет `cel` (0.5.3 на pub.dev, MIT, ~133k downloads — обновлялся ~2 года назад, проверить живость перед пином) | Не «естественный язык» для бухгалтера; сложные многошаговые расчёты в один expression не влезают | Высокая: текстовое выражение версионируется, маппится 1:1 на статью НК, evaluation trace воспроизводим |
| **JSON Logic** | Чистые данные — тривиально хранить/диффать/генерить из UI; Dart-пакет `jsonlogic` 2.0.2 (малопопулярный) | Нечитаем при вложенности; нет типизации; выразительность ограничена | Средняя: нужен UI-рендер в домен-термины |
| **Lua / скриптовые (hetu_script, dart_eval)** | Полная выразительность | Sandbox сложен (лимиты инструкций, запрет clock/random/IO), статанализ слаб; детерминизм не гарантирован конструкцией | Низкая-средняя; регулятору «чужой» |

Источники: openfisca.org/doc, maltzj.com/posts/rules-engines, tomassetti.me/financial-accounting-dsl, medium ClearTax DSL, pub.dev (cel, jsonlogic, hetu_script, dart_eval).

### 4.2 Паттерны аудируемости (обязательные независимо от носителя)

1. **Immutable rule versions + effective dating**: правило никогда не мутирует; новая версия = новая строка; расчёт выбирает `valid_from <= doc_date < valid_to` и фиксирует `rule_version_id`.
2. **Детерминированная среда**: нет clock/random/IO в правилах; фиксированная числовая семантика (Money int minor units + явные правила округления **как параметр правила** — НК РФ ст. 52: до полного рубля; НДС в счетах-фактурах — до копеек).
3. **Evaluation trace**: в документ (или связанную таблицу) пишется `rule_version_id`, снапшот входов (или hash), промежуточные величины (база, льгота, ставка), сработавшая ветка, `legal_ref` (статья НК). Это и есть «доказательство, почему налог посчитан так на дату X»: replay = достать версию правила + trace.
4. **Tests as executable law**: golden-кейсы «вход → ожидаемый налог» версионируются вместе с правилами (паттерн ClearTax/OpenFisca); при смене закона обновляются правило и тесты одним изменением.

### 4.3 Рекомендация для Axioma

**Гибрид, три слоя:**
- **Слой 1 — параметры как данные** (ставки, пороги, льготы, зоны, даты): 100% в БД, покрывает почти все изменения законодательства. Это SAP condition records / 1С-регистр.
- **Слой 2 — схемы расчёта как декларативные данные**: типизированный enum шагов (percent_of_base, fixed_per_unit, threshold_tiered, compound_on_previous, min/max cap) + последовательность шагов = «tax procedure» в JSON. Не Тьюринг-полный, валидируется схемой.
- **Слой 3 — escape hatch CEL** для условий применимости (predicate: «если ОКВЭД in [...] и доход < X») — только boolean/numeric выражения над явно переданным контекстом, через пакет `cel` или собственный мини-evaluator. НЕ для самих денежных формул на старте (YAGNI); добавить, когда enum-шагов перестанет хватать.
- Полноценные скрипты (dart_eval/hetu/Lua) — **не брать**: ломают аудируемость и tier-политику AI-контура.

Плюс: MCP-tool `explain_tax(document_id)` поверх evaluation trace — конкурентное преимущество AI-native ERP (объяснимость «почему так посчитано» — из данных, не из галлюцинаций LLM).

---

## 5. Версионирование справочников и воспроизводимость исторических отчётов

Паттерн — **SCD Type 2 + версионирование определений отчётов** (источник: Oracle OFSAA docs, практика DW):

1. **Справочники (COA, категории, налоговые группы)** — SCD2: суррогатный ключ версии (`account_version_id`), бизнес-ключ (`account_code`), `valid_from`/`valid_to`, `is_current`. Изменение = закрыть строку + вставить новую.
2. **Ключевой выбор — стемпинг при проводке**: в момент постинга JournalEntry резолвить и записывать в строку проводки **суррогатный ключ версии** счёта/категории (early binding). Исторический отчёт тогда агрегирует по замороженным ключам — быстро и воспроизводимо без as-of join'ов. Late binding (join по бизнес-ключу + дате) оставить для аналитики «а как бы выглядело по текущей структуре».
3. **Иерархии** (COA-группировки, категории) — версионированные рёбра parent-child (bridge-таблица с `valid_from`/`valid_to`); перенос счёта в другую группу = закрытие старого ребра + новое.
4. **Определения отчётов** — тоже версионированные данные: `report_def_version` (`valid_from`/`valid_to`) + строки отчёта + маппинг «счёт→строка отчёта» с validity. Регенерация отчёта за прошлый период = резолвинг report_def_version, маппингов и версий иерархии **на дату отчёта**, агрегация по замороженным ключам проводок.
5. **report_run**: каждый сформированный/поданный отчёт фиксируется (`report_run_id`, `generated_at`, `report_def_version_id`, фильтры, hash результата) — «as published» снапшот. Сравнение «как было подано» vs «как по текущим правилам» = diff двух прогонов с разными версиями.
6. Конвенция интервалов: **`valid_to` эксклюзивный, NULL = открыт** — единая по всей схеме, иначе off-by-one в as-of join'ах.

---

## 6. Extensibility: custom fields при Drift на SQLite+PostgreSQL

| Критерий | EAV | JSON/JSONB колонка | Extension-таблицы per-plugin |
|:---|:---|:---|:---|
| Портируемость SQLite↔PG | ✅ идеальная | ✅ (PG: jsonb; SQLite: text + json1) | ✅ |
| Типизация/constraints | ❌ (в приложении) | ⚠️ (в приложении/manifest) | ✅ полная |
| Запросы по многим полям | ❌ join-взрыв | ✅ PG: GIN; SQLite: expression indexes / generated columns | ✅ обычные индексы |
| Агрегации/отчёты | ❌ боль | ⚠️ по проиндексированным ключам | ✅ лучший |
| Миграции при новом поле | ✅ не нужны | ✅ не нужны (кроме новых индексов) | ❌ миграция на каждое поле |
| Drift-совместимость | ✅ | ✅ (TypeConverter / TEXT+json1 vs jsonb) | ✅ (таблицы плагина в его schema-модуле) |

**Индексируемость деталь:** PG — GIN (`jsonb_ops`/`jsonb_path_ops`) для multi-key/containment + btree expression-индексы `(payload->>'field')` + partial indexes; SQLite — **нет GIN**, только expression-индексы `json_extract(payload,'$.field')` или **generated columns** (STORED/VIRTUAL) с обычными индексами — generated columns предпочтительнее: видны Drift как колонки и читаемее.

**Рекомендация для Axioma (трёхуровневая, по образцу manifest-driven систем):**
1. **База**: одна колонка `ext` (JSON) на расширяемых сущностях. Плагин декларирует поля в **манифесте** (имя, путь, тип, indexed: bool) — регистрация только через AxiomaContext.
2. **Indexed-поля из манифеста** → SDK-генератор миграций создаёт: PG — expression/GIN индекс; SQLite — generated column + индекс. Единый Dart-API запросов, за кулисами разные SQL.
3. **Тяжёлые плагины** (свой домен: например, склад, лояльность) → собственные **extension-таблицы в неймспейсе плагина** (`plg_<name>_*`), обычные Drift-таблицы со своими миграциями (плагинная миграционная цепочка с независимой версией схемы).
4. **EAV — не использовать** как основное хранилище; допустим только для реестра метаданных полей (каталог custom fields сам по себе).

Источники: evolveum repo JSON-vs-EAV, dev.to PostgreSQL JSONB indexing, w3resource SQLite JSON.

---

## 7. Рекомендованный набор паттернов для «идеальной БД» Axioma

### 7.1 Ядро темпоральной модели налоговых правил

```text
tax_rule
  id                  -- суррогат версии (PK)
  rule_key            -- стабильный бизнес-ключ правила (lineage)
  tax_type            -- НДС / УСН / торговый сбор / НДФЛ / взносы ...
  zone_id             -- FK → tax_zone (зона актуальности)
  applicability       -- типизированные условия (категория плательщика, режим,
                      --   ОКВЭД, пороги) + опционально CEL-predicate
  procedure_ref/params-- ссылка на декларативную схему шагов + параметры
                      --   (ставка, база, округление, каскад)
  legal_ref           -- статья НК / номер регионального закона
  valid_from, valid_to        -- valid time (valid_to эксклюзивный, NULL = открыт)
  recorded_at, superseded_by  -- лёгкий transaction time (append-only версии)

tax_zone                       -- иерархия зон актуальности
  id, parent_id, kind          -- страна → субъект РФ → муниципалитет (ОКТМО)
  code                         -- ISO/ОКТМО
  valid_from, valid_to         -- зоны тоже темпоральны (муниципалитеты меняются)
```

**Резолюция правила** (SAP access sequence × 1С СрезПоследних): от самой специфичной зоны вверх по иерархии (муниципалитет → регион → страна), внутри зоны — от специфичного applicability к общему; фильтр `valid_from <= tax_date < valid_to AND superseded_by IS NULL`; детерминированный порядок (specificity score) при конкурирующих правилах.

### 7.2 Сводная таблица решений

| # | Область | Паттерн | Обоснование |
|:---|:---|:---|:---|
| 1 | Темпоральность правил | Effective dating (valid time) + append-only версии строк (лёгкий transaction time); НЕ полный Snodgrass-bitemporal | Отвечает на все аудит-вопросы при ~нулевой инфраструктуре; полный bitemporal не выразим на SQLite и избыточен при append-only журнале |
| 2 | Механика темпоральности | В **repository-слое SDK** (одна точка записи, транзакция «закрыть+вставить»), НЕ триггеры/расширения БД | Единственный путь к 100% паритету SQLite↔PG под Drift; PG18 WITHOUT OVERLAPS — опциональная страховка только в PG-миграциях |
| 3 | Транзакционные данные | Append-only JournalEntry (уже принято) + **snapshot применённого правила в документе**: rule_version_id, ставка, база, trace | Паттерн Odoo/SAP: документ самодостаточен, история не зависит от мутаций мастер-данных |
| 4 | Формулы | 3 слоя: параметры-в-БД → декларативные процедуры (enum шагов, JSON) → CEL только для predicates применимости. Никаких Тьюринг-полных скриптов | Аудируемость + детерминизм + смена ставок без релиза; образец SAP/Avalara/1С — лидеры не хранят код в БД |
| 5 | Explainability | Evaluation trace на каждый расчёт (rule_version_id, входы, промежуточные, legal_ref) + golden-тесты «закон как тест» + MCP-tool explain_tax | Прямое доказательство «почему налог = X на дату D»; синергия с AI-native позиционированием |
| 6 | Зоны актуальности | Иерархическая темпоральная `tax_zone` (страна→субъект→ОКТМО) + fallback-каскад резолюции | Покрывает региональные УСН-ставки и муниципальный торговый сбор; проверено 1С-регистрами и Avalara jurisdiction stack |
| 7 | Справочники (COA, категории) | SCD2 + **early binding**: суррогатный ключ версии стемпится в проводку при постинге | Исторические отчёты воспроизводимы простой агрегацией, без дорогих as-of join |
| 8 | Отчёты | Версионированные report_def + маппинги «счёт→строка» с validity + report_run снапшоты | Регенерация отчёта прошлого периода по правилам того периода; diff «как подано» vs «как сейчас» |
| 9 | Custom fields | JSON-колонка `ext` + manifest плагина + генерация индексов (PG: expression/GIN; SQLite: generated column + index); тяжёлые домены — таблицы `plg_*`; EAV — нет | Единственный вариант с одинаковой семантикой на двух движках, индексируемый на обоих; миграции не нужны для новых полей |
| 10 | Дистрибуция налогового контента | «Tax content packs» — версионированные пакеты данных (правила+зоны+тесты) с effective dates, доставка через RegHub | Модель Avalara: движок стабилен, закон меняется данными; monetization-канал подписки на актуальность |

### 7.3 Риски

| Риск | Митигция |
|:---|:---|
| `drift_postgres` — молодой слой (стабильный API с 1.0, но менее обкатан, чем SQLite-путь; миграции — внешним механизмом) | Изолировать backend-специфику в тонком слое SDK (`data`-модуль); интеграционные тесты обоих движков в CI с первого дня |
| Non-overlap правил не enforce'ится в SQLite | Инвариант в repository + property-тесты; в PG дополнительно WITHOUT OVERLAPS (PG18) |
| Enum-шагов процедур не хватит для экзотики НК | Заложить CEL-predicate hook заранее (слой 3), расширять enum через минорные версии SDK |
| Пакет `cel` для Dart не обновлялся ~2 года | Оценить перед пином; fallback — собственный mini-evaluator над типизированным AST (predicates просты) |
| Ретроактивные изменения закона ломают закрытые периоды | Политика: закрытый период не пересчитывается, ретро-изменение = корректировочный документ текущего периода + новая версия правила с исходным valid-интервалом (recorded_at фиксирует «узнали позже») |

---

## Источники

1. https://wiki.postgresql.org/wiki/Temporal_Extensions — обзор темпоральных расширений PG, статус нативной поддержки
2. https://en.wikipedia.org/wiki/SQL:2011 — состав темпорального стандарта
3. https://www.sqlite.org/changes.html — отсутствие темпоральных фич в SQLite
4. https://www.ohnekontur.de/2024/02/19/unlocking-time-harnessing-the-power-of-temporal-tables-in-sqlite/ — темпоральные паттерны SQLite через триггеры
5. https://en.wikipedia.org/wiki/Temporal_database — Snodgrass, valid/transaction time
6. https://martinfowler.com/eaaDev/TemporalProperty.html — Fowler: Temporal Property / Effectivity / Audit Log
7. https://www.youtube.com/watch?v=eYHzcJofnZA — Fowler о bitemporal history
8. https://help.sap.com/docs/SAP_S4HANA_ON-PREMISE/8999cee59b7c44fdb53fbbb4d703f8e6/116bd0531d8b4208e10000000a174cb4.html — SAP condition technique
9. https://learning.sap.com/courses/configuring-pricing-in-sap-s-4hana-sales/analyzing-the-determination-of-taxes — SAP tax determination
10. https://community.sap.com/t5/application-development-and-automation-discussions/posting-date-based-excise-condition-calculation-in-mm/m-p/10107097 — validity в condition records
11. https://www.odoo.com/documentation/18.0/th/developer/reference/standard_modules/account/account_fiscal_position.html — Odoo fiscal position model
12. https://www.odoo.com/documentation/14.0/applications/finance/accounting/taxation/taxes/fiscal_positions.html — Odoo fiscal positions (классика)
13. https://www.avalara.com/us/en/index.html — Avalara: auto-updated content, масштаб юрисдикций
14. https://www.vertexinc.com/resources/resource-library/text-tax-rule-agents — Vertex: правила как структурированные сущности, NLP→rule
15. https://www.avalara.com/us/en/about/why-avalara/avalara-vs-vertex.html — сравнение моделей доставки контента
16. https://docs.tryton.org/7.0/modules-account/design/tax.html — Tryton tax design (date ranges на налоге и правилах)
17. https://docs.frappe.io/erpnext/item-tax-template — ERPNext item tax template + validity
18. https://its.1c.ru/db/pubapplied/content/31/hdoc — 1С периодические регистры сведений
19. https://www.koderline.ru/expert/programming/article-srez-poslednikh-na-datu/ — 1С СрезПоследних
20. https://openfisca.org/doc/index.html — OpenFisca: rules-as-code, версии законодательства, промежуточные переменные
21. https://maltzj.com/posts/rules-engines — rule engines / business-readable DSL
22. https://tomassetti.me/financial-accounting-dsl/ — DSL для учёта/налогов
23. https://medium.com/cleartax-engineering/a-dsl-for-testing-income-tax-calculations-f3a952b05221 — ClearTax: тесты как исполняемый закон
24. https://drift.simonbinder.eu/platforms/postgres/ — Drift PostgreSQL support
25. https://pub.dev/documentation/drift_postgres/latest/drift_postgres/ — drift_postgres (stable 1.3.x; verified V2 2026-07-07)
26. https://drift.simonbinder.eu/dart_api/tables/ — Drift tables API
27. https://pub.dev/packages/drift — Drift
28. https://docs.evolveum.com/midpoint/projects/midscale/design/repo/repository-json-vs-eav/ — JSON vs EAV сравнение (midPoint)
29. https://dev.to/philip_mcclarence_2ef9475/postgresql-jsonb-indexing-gin-expression-partial-index-strategies-i11 — JSONB индексация
30. https://www.w3resource.com/sqlite/snippets/sqlite-jsonb.php — SQLite JSON возможности
31. https://docs.oracle.com/en/industries/financial-services/ofs-analytical-applications/accounting-foundation/24c/catalog/types-scds.html — SCD-типы в учётных системах
32. pub.dev: `cel` 0.5.3, `jsonlogic` 2.0.2, `hetu_script` 0.4.2, `dart_eval` 0.8.2 — Dart-evaluator'ы (статусы по данным Perplexity, перепроверить перед пином)

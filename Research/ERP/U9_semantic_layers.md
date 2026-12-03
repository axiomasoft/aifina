---
title: "U9 — State of the Art: Semantic Layers & Metric Stores 2026 (для Фазы 08 Reporting)"
project: Axioma
type: research
phase: U9
created: 2026-07-07
status: verified
perplexity_gate: LIVE (browser-auth, 2026-07-07 — 5 запросов, adversarial-пасс включён)
consumers: [05-Projects/03-Packages/AxiomaErpSdk/plans/erp/08_Reporting_Semantic_Layer.md]
tags: [axioma, research, semantic-layer, metric-store, reporting, lookml, cube, dbt, malloy, bi-in-erp, mcp-metrics]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U9_semantic_layers.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U9_semantic_layers.md"
archive_git_blob: 8406427c6e0aa0818a3fbbf5d68d05a9c35ce02d
---

# U9 — Semantic Layers & Metric Stores: state of the art 2026

> **Назначение.** Research-грунт для Фазы 08 (report-engine как семантический слой).
> Вопрос фазы: как построить **один governed-контракт определения метрик**, через который
> ходят И human-drill (04 INV-DRILL-1), И MCP-tool AI-агента (04 §7, U3) — в **offline-first**
> контуре (Drift/SQLite), а не над облачным warehouse, откуда родом весь референс-класс.
>
> **Perplexity-гейт: LIVE.** 5 запросов 2026-07-07, включая adversarial-пасс (failure modes).
> Внешние факты помечены источником; выводы «для Axioma» — мои, не из источника.

---

## 0. Executive summary (что забрать в дизайн)

1. **Семантический слой в 2026 = не «удобство для BI», а core-инфраструктура для AI.** Место,
   где метрики, размерности, права и бизнес-правила определены ОДИН раз и уважаются всеми
   потребителями (дашборды, SQL, AI-агенты, экспорт). [holistics, basedash, cube]
2. **Канон модели определений — dbt MetricFlow:** `semantic model` (entity / dimension / measure)
   → `metric` (simple / cumulative / ratio / derived). Джойны кодируются через entity-граф, не
   пишутся ad-hoc. Метрики версионируются в git, правка définition пропагируется везде. [getdbt]
3. **BI-в-ERP делится на ДВА слоя:** (a) **statutory** — GL-driven, шаблонные, compliance-схемы
   (IFRS/локальный GAAP), параметризованные, НЕ свободный запрос; (b) **ad-hoc report builder** —
   metadata-driven, «query + layout + params + security». Ad-hoc НЕ пересчитывает учётную логику —
   он читает уже посчитанные балансы statutory-слоя. [SAP/NetSuite/Odoo/Dynamics obzor]
4. **Метрика-стор для AI-агента = НЕ text-to-SQL.** Агент выбирает из сертифицированного каталога
   метрик/размерностей и вызывает `list_metrics / describe_metric / validate_query / run_query`;
   RLS/роль/тенант инжектятся семантическим слоем на **compile-time**, до исполнения. Это
   ключевой ход против галлюцинаций аналитики. Cube 2026 отгружает MCP-эндпоинты; стек внутренней
   аналитики Anthropic построен на governed-определениях + skill-файлах + validation-loops. [cube, headsupai]
5. **Мультивалюта решается в ЛЕДЖЕРЕ, не в отчёте.** Зрелые ERP хранят несколько валютных значений
   на строку (transaction / functional-accounting / reporting-group), конвертация — ОДИН раз при
   проводке; отчёт лишь выбирает нужную колонку + при необходимости доводит по policy (spot/closing/
   average). Отчёт трактует «валюту» как размерность с ролями, не как множитель. [SAP MCA, Dynamics dual-currency, SunSystems]
6. **Offline-first без warehouse:** референс-класс (dbt/Cube/LookML/Malloy) весь предполагает
   warehouse. Для embedded-desktop канон 2026 — **in-process семантический реестр** (метрики как
   декларативные метаданные → компилируемый SQL) поверх операционного стора; DuckDB как
   in-process OLAP-ускоритель поверх SQLite — опция, НЕ обязательна. [duckdb]

---

## 1. Три архитектурных паттерна семантического слоя (2026)

Источники (holistics, basedash, cube) сходятся на трёх точках спектра:

| Паттерн | Кто | Где живут семантики | Плюс | Минус |
|:--|:--|:--|:--|:--|
| **BI-native** | LookML (Looker), Power BI semantic model | внутри BI-инструмента | зрелость, governance, PDT | семантики заперты в вендоре; переиспользование только через API/embed |
| **Standalone / headless** | Cube, AtScale, Dremio, Omni | отдельный движок + API | API-first, embed, MCP, кэш/pre-agg = metric store | второй инфра-слой; риск второго source-of-truth |
| **Warehouse-native** | dbt Metrics (MetricFlow), Snowflake semantic views, Databricks Unity | в transform-пайплайне/складе | нет дубль-стора, semantics+ETL как код в CI/CD | покрывает только dbt-managed модели; всё вне dbt семантически независимо |

Тренд-2026: **semantic-first** — «напиши семантику один раз (метрики, размерности, иерархии, ACL),
отдай по API в BI, ноутбуки, LLM/агенты». Команды с этим паттерном «шипят governed AI быстрее и с
меньшим числом галлюцинаций, потому что агент запрашивает семантический эндпоинт, а не сырые
таблицы». [cube, basedash] → **прямое обоснование INV-DRILL-1 «один контракт».**

**Роли-термины (развести в дизайне):**
- **Semantic layer** — управляет бизнес-концептами (метрики/размерности/иерархии/джойны/RLS),
  транслирует семантический запрос в физический SQL.
- **Metric store** — фокус на определениях+выдаче метрик (иногда pre-computed агрегаты, иногда
  on-demand SQL); metric-центричный API (`/metrics/revenue?group_by=country&period=month`).
- **Headless BI** — semantic layer + query-engine + governance, намеренно отвязан от UI, отдаётся
  по HTTP/GraphQL/SDK любому фронту (кастомный app, Grafana, Excel, AI-агент). Cube, AtScale, Omni.

Большинство headless-BI фактически = semantic layer + metric store вместе. [holistics]

---

## 2. Канон модели определений — dbt MetricFlow (референс для rpt_*-DSL)

Источник: docs.getdbt (build-metrics-intro, dbt-sl), github/dbt-labs/metricflow, getdbt blog.

**Два объекта: semantic models и metrics.**

- **Semantic model** — бизнес-гранулярная таблица (факт/размерность), узел семантического графа.
  Содержит: **entities** (бизнес-ключи для джойнов — customer_id, tenant_id), **measures**
  (агрегируемые числовые поля: `sum(order_amount)`, `count(*)` + тип агрегации + опц. фильтр),
  **dimensions** (атрибуты для среза: временные `order_date` с гранулярностями day/week/month;
  категориальные `region`, `plan_type`).
- **Entities образуют граф** → MetricFlow планирует multi-hop джойны (events→sessions→users→
  accounts→tenants). Все, кто запрашивает метрику, идут по ОДНОМУ join-path — начало governance.
- **Metric** — логическое governed-определение KPI над measures/dimensions. Типы:
  - **simple/base** — из одной measure + агрегация + опц. фильтр (`total_revenue`).
  - **cumulative** — накопление по временнóму окну (running total, MAU rolling 30d); движок держит
    windowing-логику и сдвиг гранулярности.
  - **ratio** — деление метрики/measure на другую (conversion rate, ARPU); first-class тип, движок
    рассуждает о зависимости numerator/denominator, консистентен по гранулярностям.
  - **derived / expression** — из других метрик через выражение (`net_revenue = total_revenue -
    refunds`, `growth = (cur - prev)/prev`); движок резолвит зависимости в единый dataflow.

**Governance (ценностное ядро):** определения в version-controlled YAML рядом с трансформациями;
правка définition пропагируется ВЕЗДЕ, где метрика вызвана; access-control на метрику-запрос
комбинируется с warehouse-RBAC; метрики потребляются через SL-API/интеграции — разные BI видят
ОДНИ числа. Фичи: **exports** (запись частых metric-запросов в стор по расписанию), **caching**
(декларативный кэш результатов частых запросов). [getdbt]

> **Для Axioma:** это точная модель для rpt_*-DSL: `semantic_model(base_relation, time_dim)` +
> `metric(id, type, expression, filter, grain, format)` + `dimension(id, expr, type)` +
> `metric_dependencies`. Хранить как **контент** (не хардкод) → country-pack и модули добавляют
> метрики декларативно. Cumulative/ratio/derived — обязательные типы (иначе period-over-period и
> маржа лезут в table-calc отчёта = невоспроизводимо, см. §5 LookML-урок).

---

## 3. BI-в-ERP: statutory vs ad-hoc (два слоя, один леджер)

Источник: docs.infor (SunSystems), help.sap (MCA), learn.microsoft (Dynamics dual-currency).

**Statutory financial reports** — на GL и субледжерах, жёстко связаны с периодами/правилами
проводок/compliance-схемами (IFRS/GAAP/локальный GAAP). Это **параметризованные шаблоны** (план
счетов, правила консолидации, правила валютной трансляции), НЕ свободные запросы.

**Ad-hoc report builder** — generic metadata-driven слой, режет произвольные subject areas (GL,
AR/AP, inventory, CRM) с user-defined группировкой/фильтрами/layout. Сохранённый отчёт = «query +
layout + runtime params + security context».

**Ключевые архитектурные разделения:**
- Логика закрытия периода (переоценка, начисления, элиминации, консолидации) — в statutory, НЕ в
  ad-hoc.
- Валютная политика (functional vs reporting, average vs closing) — определена в леджере.
- Audit trail + immutability.
- Модель определения отчёта + версионирование.
- Абстракция источника (subject areas / cubes / views).
- Презентация (табл./pivot/charts) + расписание.

> **Золотое правило источника:** «ad-hoc отчёты НЕ должны переизобретать учётную логику; они
> потребляют уже обработанные балансы и measures statutory-слоя». В SAP/Dynamics ad-hoc-движки
> почти всегда читают из **views/cubes с уже посчитанными валютными суммами per ledger/currency**,
> а не пересчитывают FX ad-hoc. [help.sap, learn.microsoft]

**Консистентность двух слоёв (как ERP избегают противоречий):**
- statutory гоняет FX-переоценки/консолидации → результат в выделенные таблицы/views.
- ad-hoc читает эти views для любой «официальной» меры (GL-балансы, statutory-выручка, FX-gain/loss).
- каждая ad-hoc-мера помечена: какую currency-role использует + «statutory-safe» vs «analytical-only».
- analytical-only меры могут пересчитывать трансляцию по другим ставкам (бюджет vs факт, сценарии).

> **Для Axioma:** statutory-отчёты = **контент country-pack** (07 §2.1), НЕ конструктор.
> Конструктор (ad-hoc) читает fin_*-балансы через semantic layer, каждая метрика тегирована
> currency-role + `statutory_safe`-флагом. Разделение прямо ложится на 07 §2.1 (country pack) и
> 07 §3 (functional currency).

---

## 4. Metric store для AI-агента = governed-контракт, НЕ text-to-SQL

Источник: cube (semantic-layer-for-ai-agents-2026), headsupai (Anthropic analytics stack).

**Паттерн-2026:** «metric store для AI-агентов» = governed semantic layer, отданный **через MCP**,
НЕ raw text-to-SQL над таблицами склада. Сырой SQL даёт доступ к данным; семантический слой даёт
**стабильный смысл метрики, одобренные join-path и границы безопасности ДО исполнения**.

**Почему text-to-SQL валится в проде** (не синтаксис!):
- **семантическая нестабильность** — модель угадывает смысл метрики, берёт не ту гранулярность или
  плохой join-path и возвращает правдоподобные, но НЕВЕРНЫЕ числа. При fan-out джойнах и SCD это
  тихий, трудно-детектируемый провал.
- **governance** — синтаксически верный SQL всё равно может вернуть строки, которые пользователь
  видеть не должен. Безопаснее **compile-time governance**: tenant/role/region-ограничения
  инжектятся семантическим слоем при компиляции запроса → агент НЕ может построить ungoverned-путь.

**Контракт инструмента** (НЕ «сгенерь SQL», а «выбери governed-метрики/размерности, наложи
одобренные фильтры, исполни под policy»). Минимальный контракт:
- **Discover catalog** — list measures/dimensions/entities/descriptions + валидные комбинации.
- **Validate request** — отклонить неизвестную метрику / невалидный джойн / запрещённый фильтр /
  неоднозначный entity-scope.
- **Execute governed query** — компиляция с RLS + role-rules ДО SQL.
- **Return explanation data** — какие governed-объекты использованы (не только числа), чтобы агент
  объяснил ответ в бизнес-терминах → **auditability**.

API-форма 2026: `list_metrics`, `list_dimensions`, `describe_metric`, `validate_query`, `run_query`,
каждый вызов scoped actor-контекстом. Схема склада остаётся ЗА семантической границей — агент
никогда не получает table-level свободу (кроме tightly-sandboxed analyst-режима).

> **Для Axioma — это буквально INV-DRILL-1 «один контракт».** human-drill (04) и MCP-tool (U3)
> вызывают ОДИН семантический контракт (`describe/validate/run`), а не два кодовых пути. «Права AI
> ⊆ прав инициатора» (06/ADR-010) реализуются compile-time-инжектом PDP-предиката в SQL метрики —
> тем же, что фильтрует human-drill. Explanation-data = trace для explain (P10, Фаза 09).

---

## 5. Adversarial-пасс: почему семантические слои ПРОВАЛИВАЮТСЯ

Источник (skeptic): strategy.com (semantic debt), getdbt (semantic-layer-pitfalls — самокритика
вендора), honeydew, colrows, typedef, infinity-data. Social+web.

Тезис источника: «Слои валятся НЕ потому что идея неверна, а потому что становятся ещё одним
хрупким governance-бутылочным горлом и источником semantic debt: single-source-of-truth
превращается в миф, а metric sprawl и maintenance растут быстрее ценности».

**Failure-modes (каждый → защита в дизайне 08):**

| # | Провал (источник) | Защита в дизайне Axioma |
|:--|:--|:--|
| F-a | **Миф single-source-of-truth**: слой покрывает лишь смоделированный срез; ad-hoc SQL и локальная BI-логика плодятся → «official truth + большая теневая вселенная» | Запрет обходного пути: конструктор и MCP-tool физически НЕ имеют доступа к fin_*-таблицам мимо семантического слоя (compile-time-инжект PDP = единственный путь). «Governed core + ungoverned halo» убирается тем, что halo некуда деться. |
| F-b | **Semantic debt**: неконсистентные/недоопределённые значения; версионирование недодизайнено — «та же» метрика в разных версиях | Метрики — контент с обязательным `version` + провенанс (кто/когда); правка définition = новая версия, отчёты пинят версию метрики (воспроизводимость «report-as-of»). |
| F-c | **Access/security drift**: права навешены на таблицы/дашборды, а метрики/размерности нуждаются в role-aware policy → утечка чувствительных агрегатов | PDP-предикат на УРОВНЕ метрики (06), не на уровне отчёта; RLS из политик (06) компилируется в каждый metric-SQL. |
| F-d | **Broken lineage/explainability**: после кодирования логики в слой — трассировка «как получилось число» труднее, чем в прямом SQL | Обязательная explanation-data в контракте (§4): run_query возвращает использованные объекты + компилированный SQL в trace (P10). |
| F-e | **Manual stewardship bottleneck**: review-борды не масштабируются на тысячи метрик → команды обходят слой | Метрик у ERP-ядра — десятки, не тысячи; конструктор создаёт **derived-метрики над governed-базой**, не новые сырые. Country-pack владеет своими, ядро — своими (чёткая authority). |
| F-f | **Metric sprawl**: каждый запрос плодит вариант (`revenue_excl_refunds_marketing`) с плохой докой | Ratio/derived-типы + параметризация (фильтр как runtime-param, НЕ новая метрика). |
| F-g | **Perf/cost**: каждый запрос пересчитывает метрику из сырья → медленно/дорого | Опц. pre-aggregation / materialized rollup для hot-отчётов (декларативный кэш, как dbt exports); в offline — материализация в rollup-таблицы. |
| F-h | **«Tool on the side»**: слой позиционируется как ещё один BI-инструмент, живёт вне engineering-workflow → дрейфует от БД | Семантический слой = ЯДРО (модуль `axioma_report`), не sidecar; определения в том же репо/CI, что схема; lint консистентности метрика↔схема. |
| F-i | **LookML-урок**: authoring-burden, cumulative/time-series лезут в dashboard-level table-calc (НЕ переиспользуемы); семантики привязаны к Looker | Cumulative/ratio/derived — first-class в rpt_*-DSL (§2), НЕ в layout отчёта. |
| F-j | **MetricFlow-урок**: покрывает только dbt-managed модели; клиентская экосистема ещё мала | В Axioma семантический слой — ЕДИНСТВЕННЫЙ путь к аналитике (нет «вне dbt»); клиенты слоя (drill/MCP/export) — свои, контролируемы. |

> **«AI margin call on semantic debt»**: с LLM/агентами semantic debt становится экзистенциальным —
> «метрик-хаос (три ответа на Q3 revenue) → AI поверх уверенно неправ и трудно-аудируем». Вывод
> источника: относиться к семантике как к **executable infrastructure**, не как к конфигу BI-тула.
> Ровно поэтому 08 — отдельная несущая фаза, а не подпункт UI.

---

## 6. Offline-first без warehouse (критический для Axioma constraint)

Источник: duckdb (SIGMOD2019 demo + SQLite-extension доки, пересказ Perplexity 2026).

Весь референс-класс §1–2 предполагает **cloud warehouse**. Axioma — offline-first, стек запиннен
на **Drift/SQLite** (project_axioma-ecosystem; 00 Stack Lockfile). Канон 2026 для embedded-desktop:

- **SQLite = OLTP** (source-of-truth сущности, sync-очереди, локальные мутации, offline-state).
- **DuckDB = OLAP** (in-process, column-oriented, vectorized) — сканы/джойны/агрегации/оконки для
  отчётности; DuckDB читает SQLite напрямую через sqlite-extension как read-only views → **zero
  warehouse**, серьёзный аналитический SQL над app-данными.
- **Semantic layer — в приложении**: метрики как декларативные метаданные + compiled-SQL слой.
  Форма (из источника): `metrics(id, name, grain, expression_sql, filter_sql, format, owner,
  version)`, `dimensions(id, name, expr_sql, data_type)`, `semantic_models(id, base_relation,
  primary_time_dim, default_grouping)`, `metric_dependencies(metric_id, depends_on_metric_id)` —
  «auditability + версионирование без warehouse и без отдельного semantic-сервера».
- **Материализация** hot-агрегатов в native-таблицы, когда live-view становится медленным.

**Financial-reporting специфика (источник):** «reproducibility, period logic, performance». Заложить
рано: immutable posting snapshots / **report-as-of** семантику; fiscal-calendar таблицы (НЕ ad-hoc
date-math); signed-fact конвенцию (дебет/кредит нормализованы один раз); явные currency-таблицы +
FX-rate selection rules; предопределённые грейны (day/month/quarter/fiscal-year).

> **Развилка для дизайна (закрыть решением, не вопросом — configurability-first):** DuckDB даёт
> перф, но это **новая зависимость вне запиннутого стека** и Dart-FFI к DuckDB незрел на 2026.
> **Решение 08:** semantic layer компилирует governed-метрики → **SQL над Drift/SQLite напрямую**
> (в запиннутом стеке), с материализованными **rpt_rollup**-таблицами для hot-отчётов. DuckDB —
> **[UNVERIFIED] опц. ускоритель**, спайк-кандидат (Dart-binding зрелость + двойной стор), НЕ в
> критпути T1. Так offline-контур не тянет второй движок, а cloud-контур позже может подставить
> DuckDB/warehouse за той же семантической границей (слой абстрагирует base_relation).

---

## 7. Что U9 НЕ покрывает (честные границы)

- Конкретные бенчмарки перфа SQLite-агрегаций на реальных ERP-объёмах — [UNVERIFIED], нужен спайк
  на реальных данных (SP-кандидат).
- Зрелость DuckDB Dart-FFI 2026 — [UNVERIFIED], точечная верификация в Фазе 12/спайке.
- Готовые MCP-metric-схемы конкретных вендоров как копипаст — не брались; контракт проектируется
  под 04 §7, не заимствуется дословно.
- Синтаксис конкретного DSL (YAML dbt vs своё) — решение дизайна 08, не research.

---

## 8. Источники

1. holistics.io/blog/semantic-layers — три паттерна, роли термины.
2. basedash.com/blog/best-semantic-layer-tools-compared-2026 — сравнение инструментов 2026.
3. getorchestra.io/guides/top-10-metrics-stores — metric store в observability-смысле.
4. docs.getdbt.com/docs/build/build-metrics-intro + dbt-sl; github/dbt-labs/metricflow;
   getdbt.com/blog/open-source-metricflow-governed-metrics — модель semantic model/metric.
5. getdbt.com/blog/semantic-layer-pitfalls — самокритика (adversarial).
6. strategy.com/.../semantic-debt; infinity-data.ai/.../semantic-debt; honeydew.ai; colrows.com;
   typedef.ai/.../semantic-layer-2025 — failure-modes, semantic debt (adversarial).
7. cube.dev/articles/semantic-layer-for-ai-agents-2026 — MCP-metric-store контракт, compile-time governance.
8. headsupai.io/.../anthropic-automates-95-percent-internal-analytics — governed-defs + skill-files + validation-loops.
9. help.sap.com (MCA multi-currency), learn.microsoft.com (Dynamics reporting/accounting currency),
   docs.infor.com (SunSystems multi-currency per-transaction) — statutory vs ad-hoc, currency-roles.
10. duckdb.org (SIGMOD2019 demo + SQLite-extension) — embedded OLAP, warehouse-less analytics.

> **Adversarial-верификация выполнена:** тезис «семантический слой — благо» проверен запросом на
> failure-modes (§5); каждый провал имеет контр-меру в дизайне. Тезис «нужен warehouse» опровергнут
> §6 (embedded-путь). Тезис «AI = text-to-SQL» опровергнут §4 (governed-контракт). Гейт LIVE.

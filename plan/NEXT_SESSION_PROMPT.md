# Промпт для запуска Сессии 2 (Полная архитектурная финализация плана AiFina после Gemini Deep Research)

> Скопируйте блок ниже целиком и вставьте его в **новую сессию** сразу после того, как прогоните промпты `plan/research/01..17-*.txt` через **Gemini Deep Research** и сохраните полученные Markdown-отчёты в `plan/research/outputs/` (или перезапишете сами файлы `plan/research/01..17-*.txt`).

---

```markdown
/goal Заверши полную архитектурную и методологическую детализацию плана разработки платформы AiFina 2.0 (полноценного AI-native аналога 1С) в `/home/vostrikov/projects/aifina/plan/` на основании результатов Gemini Deep Research, сохранённых в `plan/research/` (проверь как `plan/research/outputs/`, так и `plan/research/01..17-*.txt`), доведя план до состояния 100% готовности к автономной разработке роем ИИ-агентов (по эталону `/home/vostrikov/projects/flexcrm/plan/`).

## 1. Контекст: что УЖЕ сделано в Сессии 1 (прочитай сразу, не переизобретай с нуля!)

В Сессии 1 проведён полный сквозной аудит всех архивных наработок AiFina за май–октябрь 2026 (`docs/`, `Research/AiFina`, `Research/Решения`, `Research/ERP`, `Research/ERP-IMPL`, `Research/Финансы`, архивного плана `2026.07.27-AIFINA`), а также живого кода реальной экосистемы на декабрь 2026 (`~/projects/packages/erp-sdk` ~49k LOC Dart/Flutter/Drift с 809 зелёными тестами + `agentools_bridge`, `~/projects/packages/agentools` L1–L3 на 213/213 векторов PHP↔Dart, плюс все остальные пакеты `~/projects/packages/*` и живые контракты в `~/projects/flexcrm` и `~/projects/airesto`).

Все выводы, найденные межпроектные коллизии (`C-01..C-24`), архитектурные развилки (`DF-01..DF-23`) и целевое видение уже зафиксированы в `/home/vostrikov/projects/aifina/plan/`:
1. **Корневой синтез и пред-исследовательская архитектура:**
   - `plan/README.md` — навигационный хаб каталога `plan/`.
   - `plan/00-VISION-AND-EVOLUTION-SYNTHESIS.md` — **ОБЯЗАТЕЛЬНО ПРОЧИТАТЬ ПЕРВЫМ!** Полная эволюция замысла («надстройка над 1С 5 месяцев назад» → «полноценный двуликий AI-native аналог 1С: Управленка + РСБУ + Налоги + ЭДО + AI-Конструктор + Developer SDK + Конфигурации»), реестр 24 вскрытых противоречий (`C-01..C-24`) и 12 незыблемых законов ядра.
   - `plan/01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md` — макро-формула платформы, 3 контура развёртывания (`Standalone SQLite` / `Local Server On-Prem` / `Cloud SaaS`), конвергенция `Dart erp-sdk` ↔ облачных сайдкаров и Control Plane экосистемы Axioma, эскиз монорепозитория и швы роста.
   - `plan/02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md` — 6 примитивов метаданных 1С без её травм, модель «Единый первичный документ → Субкниги + Управленческая книга + РСБУ/НУ», проведение без перепроведения (`Zero-Reposting`), налоговый движок РФ 2026+ и `Regulatory Cloud` (`.atcp` v2).
   - `plan/03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md` — трёхуровневая мультиарендность, активное переключение ролей/персон (`Owner` vs `Chief Accountant`), PII-vault 152-ФЗ, 3 плоскости лицензий Ed25519 + `Tariffler` и B2B2C кабинет бухфирмы-аутсорсера (`partner-whitelabel`).
   - `plan/04-AI-MCP-UX-AND-EXTENSIBILITY.md` — единый протокольный мотор ИИ `axiomasoft/agentools` (`L3`), 5 автономных AI-контуров, СКД 2.0 (`SemanticQuery`), двуликий UX без модального ада, **убийца Конфигуратора и псевдо-SQL 1С (`AiFina Studio` + `axioma_dev_sdk` 2.0 + типизированный Fluent Query DSL + `axioma_dev_mcp`)** и швы с `Billium` / `FlexCRM` / `AiResto` / `RegHub`.
   - `plan/05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md` — предварительный граф 13 фаз (`Phase 00..12`, эшелоны `M1..M4`) и матрица 23 открытых развилок `DF-01..DF-23`.
2. **Верифицированные первичные аудиты (`plan/artifacts/`):**
   - `plan/artifacts/01-early-docs-and-legacy-plan-audit.md`
   - `plan/artifacts/02-master-plan-v3-and-erp-research-audit.md`
   - `plan/artifacts/03-erp-impl-and-finance-boundary-audit.md`
   - `plan/artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md`
3. **Новые входные данные (главный вход Сессии 2):**
   - В `plan/research/` (индекс — `plan/research/INDEX.md`; отчёты в `plan/research/outputs/` или в `plan/research/01..17-*.txt`) лежат **17 глубоких отчётов Gemini Deep Research**, закрывающих все методологические, бухгалтерские, налоговые, конструкторские, SDK и AI/AgenTools вопросы.
   - В `/home/vostrikov/projects/flexcrm/plan/` находится эталонный образец полностью завершённого плана Сессии 2 (`DECISIONS.md`, `decisions/`, `domains/`, `specs/S01..S05`, `examples/`, `phases/phase-00..10/PX.Y-*.md`, `EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`, `AUDIT-CLOSURE-LEDGER.md`).

## 2. Железные правила работы в Сессии 2

- **Береги собственный контекст!** Обязательно используй параллельных субагентов (`research` для чтения 15 крупных отчётов Deep Research и сверки с живым кодом `~/projects/packages/erp-sdk`, `~/projects/packages/billium`, `~/projects/flexcrm`, `~/projects/airesto`; отдельных субагентов-авторов для модульных файлов `specs/`, `domains/`, `examples/` и карточек `PX.Y`; независимых read-only аудиторов на финале).
- **Сверяй каждое имя класса, пакета и таблицы с реальным кодом на диске:** никогда не выдумывай несуществующих сигнатур в `packages/erp-sdk` или `packages/billium`; если пакет требует доработки — оформляй точный продуктово-нейтральный `[UPSTREAM PR]` в `Phase 00` (0 строк `'aifina'` внутри ядра `erp-sdk` или shared-пакетов `packages/*`!).
- **Не нарушай 12 незыблемых инвариантов** из `plan/00-VISION-AND-EVOLUTION-SYNTHESIS.md` §5 (0 `float` в деньгах/ставках, 100% `append-only` проводки и аудит, `rules-as-data` в `.atcp` без хардкода налоговых констант, единый первичный факт для MGMT+RSBU+НУ, 2D-бюджет `AXF`, единый `SemanticQuery` для UI и MCP, `ai_forbidden` на исполнение платежей, защита от prompt injection во входящих накладных, 3 контура деплоя с этикой `Grace -> Read-Only`, `PDP == PG FORCE RLS`, запрет `&Вместо` monkey-patching, `executor != reviewer`).
- **Ноль воды, максимум инженерной и бухгалтерской точности:** чистый GitHub-Flavored Markdown + валидный Mermaid (кавычки вокруг меток со скобками, 0 HTML-тегов).

## 3. Пошаговый план финализации в Сессии 2

### Шаг 1. Поглощение 17 отчётов Deep Research и заморозка всех ADR (`DECISIONS.md` + `decisions/` + `domains/`)
- Прочитай параллельными субагентами все 17 отчётов в `plan/research/`.
- Закрой КАЖДУЮ из 23 развилок `DF-01..DF-23` и 24 коллизий `C-01..C-24`, зафиксировав решения в мастер-реестре **`plan/DECISIONS.md`** и тематических кластерах **`plan/decisions/01..10-*.md`** (`ADR-001..ADR-0NN`: контекст, решение, сверка с реальным кодом `erp-sdk`/`agentools`/`packages/*`, отвергнутые альтернативы, затронутые модули и фазы).
- Обнови корневые архитектурные карты `plan/01..05.md` (сняв статус `Pre-Research`) и создай детальные доменные спецификации в **`plan/domains/01..10-*.md`** (Метаданные и Трёхконтурная ГК; Налоги РФ 2026+, ФСБУ и `.atcp` v2; Банк, Казначейство и Прогноз; Первичка, ЮЗЭДО УПД 5.03, УКЭП/МЧД и Архив 402-ФЗ; СКД 2.0, UX двух персон и Миграция 1С; Мультиарендность, БухАутсорсинг White-Label и Холдинг ВГО; Торговля, FIFO Склад и Селлеры WB/Ozon; Зарплата и Кадры ЗУП; Конструктор `AiFina Studio`, `axioma_dev_sdk` 2.0 и Fluent Query DSL; AI-рантайм `AgenTools` L3, MCP и Экосистемные швы).

### Шаг 2. Сквозной 5-осевой Aspect-Slice Pass (`plan/specs/S01..S05` + подкаталоги) — СТРОГО ДО генерации карточек задач!
Создай 5 замороженных сквозных спецификаций, исключающих любые межмодульные нестыковки:
1. **`plan/specs/S01-database-schema-parity-and-rls-matrix.md` (+ `specs/ddl/`)** — полная физическая схема БД (единая Drift-модель с побайтовым паритетом SQLite 3 WAL ↔ PostgreSQL 19 DDL): все таблицы ядра, модулей и конфигураций, типы, индексы, `DEFERRABLE` балансовые и `append-only` триггеры, `EXCLUDE USING gist` темпоральные ограничения, матрица политик `axioma_authz` → `ENABLE + FORCE ROW LEVEL SECURITY` и PII-vault 152-ФЗ.
2. **`plan/specs/S02-e2e-accounting-tax-and-ecosystem-flows.md` (+ `specs/flows/`)** — пошаговые сквозные потоки с точными корреспонденциями Дт/Кт (РСБУ + MGMT + НУ): проведение и Красное сторно, зачёт авансов `60/62`, опоздавший документ и УКД в закрытом периоде, закрытие месяца/года, расчёт НДС 22% и УСН 5/7/15% КУДиР, сдача декларации и сверка ЕНС, Банк/СБП, ЭДО УПД 5.03 с УКЭП/МЧД, импорт из 1С через `.epf`, отчёт селлера WB/Ozon, расчёт ЗП/НДФЛ, а также приём фактов `Billium`, сделок `FlexCRM` и смен `AiResto`.
3. **`plan/specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md` (+ `specs/contracts/`)** — единый реестр без коллизий: REST OpenAPI 3.1 `/api/v1`, федеративный Wire/UI контракт с `FlexCRM`, приёмник `billium.accounting.fact.v1` и `AiResto` Sync, JSON Schema формата `.atcp` v2 (правила + XSD маппинги + КС ФНС) и полный каталог Stateless MCP `2026-07-28` тулов.
4. **`plan/specs/S04-access-personas-sod-and-3plane-licensing.md` (+ `specs/access/`)** — матрица `authz_ability`, системных/кастомных ролей, переключения активной персоны (`Owner` ↔ `Chief Accountant` ↔ `Accountant` ↔ `HR` ↔ `Partner Outsourcing`), правил `SoD`, защиты `is_sensitive` и 3 ортогональных плоскостей лицензирования/квот `Tariffler`.
5. **`plan/specs/S05-formal-invariants-golden-tax-and-upstream-prs.md` (+ `specs/safety/`)** — полный реестр математических и бухгалтерских инвариантов, эталонных числовых векторов ФНС («закон как тест»), точный blueprint всех `Upstream PR` в `~/projects/packages/erp-sdk` и `~/projects/packages/*` и спецификация всех статических/CI гейтов.

### Шаг 3. Эталонные артефакты и схемы (`plan/examples/`)
Создай проверенные референсные файлы в `plan/examples/` (`schemas/` для `.atcp` v2, `FinBridge`, `EntitlementSnapshot`, MCP; `migrations/` для PG 19 / Drift триггеров и RLS; `axf/` эталонные экраны Владельца и Главбуха; `onec-extractor/` спецификация и структура выгрузки `AiFina_Extractor.epf`; `golden-vectors/` контрольные расчёты копеек НДС 22%, УСН 15% FIFO, НДФЛ 5 ступеней и счёта 62).

### Шаг 4. Механические карточки задач `phase-00..12/PX.Y-<slug>.md` и Пульт Оркестратора Роя
- Для КАЖДОЙ фазы `plan/phases/phase-00..12/` создай `PHASE.md` (таблица задач, DAG, маршрутизация моделей, исполнимый bash Exit Gate с `set -euo pipefail`) и отдельные механические карточки **`PX.Y-<slug>.md`** по строгому 6-секционному контракту (`Метаданные` → `§1 Minimal Starting Reads` → `§2 Exact Locked Write Set` → `§3 Step-by-Step Mechanical Instructions` → `§4 Mandatory Property/Golden/RLS/Negative Tests` → `§5 Executable Acceptance Gate Commands` → `§6 Independent Reviewer Checklist`).
- Создай **`plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`** с полной сводной таблицей всех карточек, строгим кросс-провайдерным законом `executor != reviewer` в OS `:ro` песочнице (`bwrap`/`Docker :ro` поверх `git archive CANDIDATE_SHA`), анти-зацикливанием `MAX_REVIEW_ROUNDS=1..2`, `retrospective-tune`, профилями запуска (`--profile=m1-core` vs `--profile=full`) и готовым `/goal`-промптом супервизора.

### Шаг 5. Независимый 4-линзовый Adversarial Audit плана и закрытие замечаний
- Запусти независимого read-only субагента-аудитора для проверки всего финализированного `plan/` по 4 линзам:
  1. Полнота покрытия всех 17 отчётов Deep Research, 24 коллизий `C-01..C-24` и 23 развилок `DF-01..DF-23` (0 потерь).
  2. Математическая и методологическая непротиворечивость бухгалтерских проводок РСБУ, налогов РФ 2026+, `AxiomaIR`/Fluent Query DSL, DDL и реальных API `erp-sdk` / `agentools` / `Billium` / `FlexCRM` / `AiResto`.
  3. Ацикличность DAG всех задач `P0.1..P12.N`, непересекаемость `Write Set`, соблюдение `executor != reviewer`.
  4. Целостность всех ссылок, валидность Mermaid-диаграмм и исполнимость bash-гейтов.
- Устрани все найденные `Blocker` и `Major`, зафиксируй честный реестр закрытия в **`plan/AUDIT-CLOSURE-LEDGER.md`**, финализируй `plan/README.md` и отчитайся о полной готовности плана к старту разработки.
```

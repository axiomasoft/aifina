# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Developer Experience (DX) & AI-Native SDK Architect, проектировавший высокоэффективные платформы расширений для разработчиков и автономных ИИ-агентов вайбкодинга (**Shopify Functions/CLI**, **Convex**, **Encore**, **Cloudflare Workers**, **Supabase CLI + MCP**, **Stripe Agent Toolkit**, **Cursor / Claude Code / Codex / Antigravity Skills & MCP workflows**).

Провести предельно глубокое инженерное исследование по теме **«AI-Native и Vibe-Coding Developer Kit для доработки "AiFina Предприятие" и создания отраслевых решений (DSL, `aifina-cli`, `aifina mcp dev`, `llms-full.txt`/`SKILL.md`, быстрая локальная песочница `< 5с` и `AgentBench`)»** для экосистемы **Axioma / AiFina 2.0**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-02` (часть DX) и вех `W1-M6` / `W1-M8` Мастер-плана, закрыв развилку:
1. **`DF-08` — Полная архитектура AI/Vibe-Coding доработки «AiFina Предприятие» и создания сторонних вертикалей (напр., «Туризм», «Автосервис», «Логистика»):** как упаковать DSL, документацию для LLM (`llms.txt`, `llms-full.txt`, `SKILL.md`, `AGENTS.md`), CLI-скаффолдер (`aifina-cli`), локальный dev-MCP (`aifina mcp dev`), детерминированный валидатор (`aifina check --json` с машинными `hint`), локальную песочницу (`SQLite3MC` + `OverlaySandbox` + hot-reload) и эталонный бенчмарк `AgentBench`, чтобы **обычный программист или ИИ-агент в режиме вайбкодинга** за 1–2 часа собирал корректный, безопасный и готовый к публикации в `PubHub` модуль **без доступа к 550k LOC исходников ядра AiFina** и с уровнем успеха `>= 90%` с 1–2 итераций!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Что уже есть в коде для разработчиков (`[EXISTING]` vs `[GAP]`)
- **3-уровневая модель расширений AiFina 2.0 (`[EXISTING]`):**
  - *Уровень 1 (85–90% задач):* декларативный YAML (`*.aifina.yaml`, парсер `serde-saphyr` + `oneyaml`), `UiSchemaV2` (`12` компонентов, `31` ребро `CatalogGuard`), формулы на Zero-Float Google CEL (`cel =0.16.1`), сущности `cst_record` / `cst_module_link` (плюс корпоративные примитивы «Предприятия» из `DR-03`).
  - *Уровень 2A (бизнес-логика проведения):* WASM-хуки (`contracts/wit/aifina-docs.wit`), компилируемые из **Rust (`wasm32-wasip2`)** или **TypeScript/JS через Javy v9.1.0** (микробандлы 1–16 КБ), исполняются в `Wasmtime =51.0.1` внутри `SAVEPOINT` с лимитами `Fuel <= 10M`, `RAM <= 16 MiB`, `Epoch <= 15 ms`, `0` I/O.
  - *Уровень 2B (внешние интеграции на любом языке):* OpenAPI 3.1 + Standard Webhooks + Outbox + `Idempotency-Key` + `af_cap_` capability tokens.
  - *Уровень 2 UI (5% кастомных виджетов):* изолированный WebView/iframe по протоколу MCP Apps SEP-1865 (`af-app-bridge`).
- **Живой CLI и Dev-MCP (`crates/aifina-cli` — 1 699 LOC, `[EXISTING]`):**
  - Реализованы подкоманды: `init`, `add page|hook`, `dev`, `check [--json]`, `inspect sdk`, `test [--dual-db]`, `replay <doc_id>`, `upgrade <from> <to> --explain`, `pack`, `publish` (пока пишет только локальный `.afpkg` в `dist/`), `studio promote`, `sdk package`, `pack build`.
  - **Живой stdio-сервер `aifina mcp dev` (`crates/aifina-cli/src/{dev_mcp,tools}.rs`, `[EXISTING]`):** уже реализует **12 инструментов**: `aifina_search_docs`, `aifina_get_schema`, `aifina_inspect_sdk`, `aifina_plan_extension`, `aifina_validate_studio_yaml`, `aifina_validate_ui_schema`, `aifina_validate_wit`, `aifina_check_double_entry`, `aifina_run_tests`, `aifina_replay_hook`, `aifina_explain_error`, `aifina_generate_fixture`.
- **Критичные пробелы в живом коде (`[EXTEND]` / `[NEW/PROPOSED]`):**
  - `docs/llms.txt` (297 байт) и `docs/llms-full.txt` (848 байт) — пока **минимальные заглушки**, недостаточные для реального вайбкодинга!
  - Нет готового, выверенного **Starter Kit репозитория** (`aifina init --template=enterprise-addon`) с `AGENTS.md`, `SKILL.md`, JSON-схемами, примерами золотых расширений и локальной песочницей данных.
  - Не решено, на каком языке писать WASM-хуки вайбкодеру по умолчанию (**TypeScript/Javy** для скорости и низкой сложности vs **Rust** для максимальной строгости), и как обеспечить мгновенный `< 5с` цикл правка → проверка → визуальный предпросмотр в живом приложении AiFina.
  - `aifina publish` не подключён к API общего магазина `PubHub`.

## 2. Незыблемые законы (L0)
1. **Невозможность сломать бухгалтерию вайбкодингом:** любой сгенерированный ИИ-агентом код обязан пройти детерминированные гейты до запуска в проде: `0 float` в деньгах (`i64` minor units / строковый `Money`), `ΣДт == ΣКт` в `PostingDelta`, `0` monkey-patching ядра, `0` `ALTER TABLE` на системных таблицах, `0` обхода `Paired FORCE RLS` и `HumanActorProof`.
2. **Самодостаточность без доступа к исходникам ядра:** сторонний разработчик и его ИИ-агент **не имеют доступа** к закрытому монорепо `aifina` (550k LOC) — всё необходимое (схемы, типы, контракты `C0/C1`, примеры, локальный рантайм-симулятор) поставляется в SDK-пакете и `aifina mcp dev`.
3. **Экономия контекстного окна LLM:** `aifina mcp dev` обязан держаться в бюджете `<= 16` компактных инструментов с прогрессивным раскрытием документации (не вываливать 500 КБ мусора в один ответ инструмента!).

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Внутренняя метаданная архитектура «Предприятия» (`Catalog/Document/InfoRegister/AccumRegister`, `cst_*` vs `ent_*`, Clean Core `C0/C1/C2`) — в **`DR-03`**.
- Встроенный пользовательский ИИ-чат внутри программы (`aifina-app-mcp`) — в **`DR-12` / `DR-13`**.
- Процесс модерации, подписи и продаж в `PubHub` — в **`DR-16`** (и `packages/pubhub/plan/`).

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор лучших практик AI-First DX и Agentic Coding (2025–2026):
1. **Конвенции AI-документации 2025–2026 (`llms.txt` / `llms-full.txt`, `AGENTS.md`, Agent Skills `SKILL.md`, RFC 9727 `/.well-known/api-catalog`, JSON Schema 2020-12 для IDE/LLM):** какая структура документации реально минимизирует галлюцинации современных coding-агентов (Claude Code, Codex, Cursor, Antigravity) по данным эмпирических исследований 2025–2026 (размер чанков, золотые примеры `good vs bad`, антипаттерны, плотные таблицы вместо прозы).
2. **Платформы с лучшим AI-vibe-coding DX (Convex, Encore, Shopify Functions + Hydrogen, Supabase CLI + Local Dev + MCP, Stripe CLI/Toolkit):**
   - Почему агенты почти безошибочно пишут бэкенд/функции на Convex/Shopify Functions: строгие декларативные схемы, `check --json` с machine-actionable `fix_hint` и `doc_ref`, локальная in-memory/SQLite песочница без поднятия тяжёлого Docker, мгновенный hot-reload и `replay` реальных транзакций.
3. **TypeScript (Javy WASM) vs Rust (`wasm32-wasip2`) vs Google CEL для вайбкодинга ERP-логики:** сравнить реальный **Pass@1 / Pass@3** современных LLM, время компиляции (`< 1с` vs `15–40с`), размер бандла, типобезопасность `Money i64` (`bigint`/string wrappers в TS без `number`!) и простоту отладки.
4. **Бенчмаркинг качества SDK (`SWE-bench` / `AgentBench`-подход для внутренних SDK):** как построить компактный автоматический прогон из 12–24 эталонных задач доработки «Предприятия», который ловит ухудшение DX при каждом обновлении SDK.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Выбор языков вайбкодинга и структура `aifina-extension-starter` (`DF-08`)
- Сравнить **3 трека написания логики расширений ИИ-агентом**:
  1. **Декларативный YAML + Google CEL** (поля, справочники, формы, простые валидации, маршруты согласования — 80% задач);
  2. **TypeScript → Javy WASM (`@aifina/hook-sdk` с `Money` на `BigInt`/строках и запретом `number` через ESLint/TS-типы)** vs **Rust → `wasm32-wasip2`** (сложные алгоритмы проведения, расчёт скидок/комиссий, 15% задач);
  3. **Внешний микросервис Apps 2B (TypeScript/PHP/Python/Go + OpenAPI 3.1 + Webhooks)** (внешние API, рассылки, интеграции, 5% задач).
- Дать однозначный вердикт по **основному языку для WASM-хуков вайбкодеров** (TS/Javy vs Rust — с жёсткой защитой от `JS Number` float!) и спроектировать эталонное дерево репозитория `aifina init --template=enterprise-addon`.
- **Обязательный артефакт:** Сравнительная таблица `YAML+CEL vs TS/Javy WASM vs Rust WASM vs Apps 2B` (по Pass@1 LLM, скорости сборки, защите от float, размеру `.wasm`, порогу входа) + полное дерево файлов `aifina-extension-starter/` (включая `AGENTS.md`, `SKILL.md`, `studio/`, `hooks/`, `fixtures/`, `tests/`, `.mcp.json`).

## Блок 2. Спецификация AI-документации (`llms.txt`, `llms-full.txt`, `SKILL.md`) и аудит 12 тулов `aifina mcp dev` (`DF-08`)
- Спроектировать **многоуровневую систему документации для ИИ-агентов** (взамен текущей 848-байтной заглушки `llms-full.txt`):
  - `llms.txt` (`<= 25 КБ`): карта SDK, L0-запреты, быстрый индекс ссылок;
  - модульные тематические чанки (`docs/ai-reference/{01-dsl-entities,02-ui-schema-v2,03-enterprise-slots,04-cel-and-money,05-wasm-hooks,06-golden-examples,07-error-codes}.md`), каждый `<= 15 КБ` и индексируемый `aifina_search_docs`;
  - `SKILL.md` (готовый навык для Claude Code / Cursor / Codex / Antigravity с жёстким алгоритмом «Планируй → Проверь слоты → Сгенерируй YAML/хук → Прогони `aifina check --json` → Прогони `aifina replay` → Прогони `aifina test` → Упакуй»).
- Провести **критический аудит существующих 12 тулов `aifina mcp dev`** (`aifina_search_docs`, `aifina_get_schema`, `aifina_inspect_sdk`, `aifina_plan_extension`, `aifina_validate_studio_yaml`, `aifina_validate_ui_schema`, `aifina_validate_wit`, `aifina_check_double_entry`, `aifina_run_tests`, `aifina_replay_hook`, `aifina_explain_error`, `aifina_generate_fixture`): какие 2–4 инструмента критически усилить или добавить (в пределах лимита `<= 16`), чтобы агент видел **живую схему «AiFina Предприятие»**, умел **прогонять локальный симулятор БД на реальных данных** и **получать визуальный превью-дамп формы**?
- **Обязательный артефакт:** Спецификация структуры `docs/ai-reference/` + аудит-таблица 12 существующих + новых тулов `aifina mcp dev` (вход, выход, бюджет токенов, формат `RFC 9457 hint`).

## Блок 3. Цикл мгновенной обратной связи (`< 5 сек`), формат ошибок и сквозной сценарий «Модуль Туризм» (`DF-08`)
- Спроектировать **замкнутый локальный цикл разработки** (`aifina dev` + `aifina check --json` + `aifina replay` + `aifina pack`):
  - Как локальная песочница поднимает однофайловую предзаполненную `SQLite3MC` базу с «AiFina Базовая + Предприятие» (демо-организация, план счетов, контрагенты, документы) за `< 1с` без Docker.
  - Как работает **hot-reload в `OverlaySandbox`** (разработчик/агент сохранил `tourism.aifina.yaml` → открытый Flutter Desktop / Vue браузер через 300 ms перерисовал форму и вкладку!).
  - Эталонный формат JSON-ошибки `aifina check --json` (точный путь в файле, код `aifina.studio.*`, человеческое объяснение, `suggested_patch` и ссылка на правило — чтобы агент исправлял ошибку с 1-й попытки!).
- Пошагово расписать **сквозной сценарий создания модуля «Туристическое агентство»** поверх «AiFina Предприятие» (справочник «Туры», документ «Туристическая путёвка», привязка к счёту, расчёт агентского вознаграждения без `float`, проводка в ГК, печатная форма Typst, автотест, упаковка `.afpkg` для `PubHub`).
- **Обязательный артефакт:** Mermaid `sequenceDiagram` замкнутого цикла `Agent ↔ aifina mcp dev ↔ Sandbox ↔ UI Hot-Reload` + JSON-пример вывода `aifina check --json` + пошаговый чеклист создания демо-модуля «Туризм».

## Блок 4. `AgentBench` для SDK и граница Волна 1 vs Волна 2
- Спроектировать компактный **`AgentBench-Lite`** (6–8 задач для Волны 1 и 24 задачи для Волны 2): критерии прохождения (`Pass@1`, `0` нарушений L0, `0` падений Dual-DB, время выполнения).
- Чётко отделить **Волну 1 MVP (`W1-M6`)** от **Волны 2 (`W2-02`: визуальный no-code Studio редактор, полные многоязычные OEM-биндинги UniFFI/Kiota)**.
- **Обязательный артефакт:** Таблица задач `AgentBench` + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **ИИ-агент сгенерировал `float` в TypeScript WASM-хуке** (`const commission = total * 0.15;`) — на каком именно этапе (TS-тип, lint, Javy/Wasmtime float-opcode ban, `aifina check`) и с каким конкретным `hint` это перехватывается, чтобы агент мгновенно переписал на `RationalRate + RoundingMode::HalfUp`.
2. **Агент галлюцинировал несуществующий слот UI (`doc.invoice.sidebar`) или запрещённую вложенность (`AfCard` внутри `AfField`):** какой точный JSON-ответ возвращает `aifina_validate_ui_schema` (включая список ближайших валидных слотов / `allowedParents`).
3. **Агент написал проводку `PostingDelta` с ошибкой на 1 копейку при распределении скидки по 3 позициям:** как `aifina_check_double_entry` / `aifina replay` находит дисбаланс и подсказывает применить `MoneyAllocation` (метод Гамильтона).
4. **Бесконечный цикл или утечка памяти в WASM-хуке вайбкодера:** поведение локальной песочницы `aifina dev` и продового `Wasmtime` (`FuelExhausted` / `EpochDeadline` за `<= 15 ms`, понятный стектрейс без падения хоста).
5. **Устаревший контекст агента после обновления `AiFina Предприятие v1.0 → v1.1`:** агент пытается использовать старый `SKILL.md` из кэша — как `aifina check` и `aifina_inspect_sdk` детектируют несовпадение `sdk_schema_version` и обновляют контекст.
6. **Отладка расширения в связке с реальной обезличенной базой клиента:** у клиента на «Предприятии» расширение дало ошибку на конкретном документе — как выгрузить **обезличенный repro-снимок** (`PiiScrubber` без реальных ФИО/ИНН) и прогнать его локально через `aifina replay`!
7. **Попытка ИИ-агента сгенерировать обход прав доступа или прямой SQL в обход `CommandBus`:** как статический гейт `aifina check` + `PubHub` preflight гарантируют 100% отсечение.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** при построении AI/Vibe-Coding SDK для финансовой ERP (вкл. качество кода от неопытных вайбкодеров в `PubHub`, дрейф документации, безопасность зависимостей npm/cargo внутри расширений), с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** спецификации `llms.txt`, Model Context Protocol (2025–2026), Javy v9 / Wasmtime 51 / WIT Component Model, документация Shopify Functions CLI / Convex / Encore / Google CEL, эмпирические отчёты по agentic coding DX (2025–2026), актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить на AgentBench>]`.
3. **Точность идентификаторов:** сохранять `aifina-cli`, `aifina mcp dev`, `aifina-studio`, `UiSchemaV2`, `CatalogGuard`, `OverlaySandbox`, `PublishGatekeeper`, `PostingDelta`, `aifina-wasm-host`, `configs/enterprise`, `PubHub`, `llms.txt`, `SKILL.md` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, дорабатывающий `crates/aifina-cli`, `docs/ai-reference/`, `SKILL.md` и шаблон `aifina-extension-starter`.
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк AI-First SDK и Vibe-Coding платформ (2026)`
   - `## 2. Вердикт по развилке DF-08 (языки хуков, структура starter-kit и цикл <5с)`
   - `## 3. Спецификация AI-документации (`llms.txt`/`SKILL.md`) и аудит тулов `aifina mcp dev``
   - `## 4. Сквозной сценарий «Модуль Туризм» и дизайн `AgentBench``
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`

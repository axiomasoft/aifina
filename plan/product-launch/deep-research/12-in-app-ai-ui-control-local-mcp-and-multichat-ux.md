# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Agentic UI & Model Context Protocol (MCP) Systems Architect, проектировавший встроенных ИИ-агентов с живым, детерминированным управлением интерфейсом приложения (**Model Context Protocol 2025–2026**, **MCP Apps SEP-1865**, **AG-UI / A2UI / CopilotKit**, **Vercel AI SDK Tool UI Parts**, **Claude Desktop / Linear / Notion / Ramp Intelligence**).

Провести предельно глубокое инженерное исследование по теме **«Управление интерфейсом и функциями AiFina через Local In-App MCP (`aifina-app-mcp`): граф экранов и кнопок `UiManifestIndex`, протокол типизированных UI-директив, компактный слой `<= 18` универсальных meta-tools (закрытие живого разрыва `8/128`) и архитектура минималистичного мульти-чата»**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-06` и вехи `W1-M7` Мастер-плана, закрыв следующие развилки и коллизии:
1. **`DF-19` — Протокол детерминированного управления интерфейсом программы через Local In-App MCP:** пользователь пишет в чате внутри AiFina *«открой годовой отчёт»*, *«выведи таблицу неоплаченных счетов за 4 квартал»*, *«покажи, где настраивается НДС, и подсвети эту кнопку»*, *«создай черновик счёта для ООО Альфа на 150 000 ₽»* — агент обязан знать **буквально каждый экран, кнопку, фильтр, отчёт и установленный модуль («Предприятие» / плагины `PubHub`)** и управлять UI на Flutter и Vue 3.5! Выбрать и спроектировать архитектуру среди:
   - **Опция A (Typed UI Directive Protocol `UiDirectiveV1` поверх MCP Structured Tool Output / AG-UI + `UiManifestIndex` из `aifina-studio`)**;
   - **Опция B (DOM/Widget-tree accessibility scraping / computer-use эмуляция кликов)**;
   - **Опция C (Server-Driven UI Patch через `FormSession` + клиентский UI Action Router)**.
2. **`C-04` — Эффективное закрытие живого разрыва MCP в `crates/aifina-api` (`8/128` live handlers):** в живом коде `crates/aifina-api/src/mcp/mod.rs:300-405` уже реализованы Stateless HTTP MCP `2026-07-28` (`rmcp =3.12.1`), Progressive Tool Disclosure и каталог из `128` business + `6` federation тулов, **но реальные `tools/call` обработчики подключены только у `8` business + `2` generic + `4/6` federation тулов (остальные `120` возвращают `-32601 no execution handler registered`)!** Как вместо написания 120 однотипных ручных обёрток в Волне 1 построить **компактный универсальный слой из `<= 18` мощных типизированных инструментов** (поверх `CommandBus`, `SemanticQuery` и `UiManifestIndex`), который сразу даёт агенту контроль над 95% программы — включая новые экраны «Предприятия» и сторонних модулей `PubHub`?!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Живая инфраструктура MCP и UI в AiFina (`[EXISTING]`)
- **Ядро `crates/aifina-api/src/mcp/` (`[EXISTING]`):**
  - Протокол: Stateless HTTP MCP `2026-07-28` (`rmcp =3.12.1`, `default-features = false`, 0 `chrono`, 0 `auth`), эндпоинт `POST /mcp/v1`, `server/discover`, `Progressive Tool Disclosure`, `BoundaryFreePayloadValidator` (`tenant_id`, `org_id`, `actor_id` жёстко инъектируются из доверенной сессии — LLM никогда не передаёт их аргументами!), `x-provenance`, `JcsBudget` (`256 KiB / 1 MiB / 2 MiB`), `ClaimCheck` (`mcp://aifina/exports/...`), 2-TX HITL (`Prepare → Edit → Approve → Commit`), `ai_forbidden = true` на 9 платёжных/юридических команд (`HumanActorProof`).
  - Живые рабочие хендлеры сейчас: `aifina.query`, `aifina.payroll.summary`, 8 бизнес-тулов (`bank_post_tx_categorization`, `edo_post_primary_doc`, `edo.check_counterparty_54_1`, `skd_close_run_month_checks_36`, `skd_close_preview_month_close_osv`, `skd_close_simulate_what_if`, `skd_close.search_legal_rag_r0`, `skd_close_export_osv_xlsx`) и 4 federation-тула (`F01..F03`, `F06`).
  - Плюс в ядре уже есть **единые шлюзы для всей программы**:
    - **`CommandBus`** (100% мутаций и черновиков с `Idempotency-Key` и JSON-схемами);
    - **`SemanticQuery { describe, validate, run }`** (100% отчётов СКД 2.0, списков, ОСВ, ДДС, P&L, дебиторки);
    - **`crates/aifina-studio`** (`UiSchemaV2` всех экранов, `FormSession`, `persona.rs`, `ContributionRegistry` плагинов `DR-09`).
- **Два тонких UI-клиента (`apps/aifina-client` Flutter Native + `apps/aifina-web` Vue 3.5):**
  - В локальном Standalone Desktop MCP-оркестратор работает прямо внутри Rust (`aifina-client-bridge` ↔ `StreamSink<AiChatEvent>`); в Cloud/LAN — внутри `aifina-api` ↔ SSE/WebSocket!
  - Клиенты обязаны отображать **минималистичную панель мульти-чата в стиле Claude** (несколько независимых веток чата, привязанных к `(org_id, actor_id, active_persona)`), видимую только когда у пользователя включён ИИ-тариф.

## 2. Незыблемые законы (L0)
1. **0 галлюцинаций цифр:** все суммы и таблицы генерируются исключительно Rust-ядром (`SemanticQuery` / `aifina-tax`), приходят строковым `MoneyDto` с кликабельными `{{metric_ref:...}}` для drill-down.
2. **Жёсткое соблюдение прав (`aifina-authz` + `active_persona`):** `UiManifestIndex` и вызовы инструментов отдают агенту **только** те экраны, кнопки и поля, которые разрешены текущей роли и активной персоне (бухгалтер первички не может через ИИ открыть экран ФОТ руководства или увидеть счёт 70!).
3. **Разделение классов действий агента:**
   - *Чтение, навигация, открытие отчёта, подсветка контрола, предзаполнение несохранённой формы* → выполняются **мгновенно**;
   - *Сохранение/проведение документа, изменение справочника* → строго через **наглядную HITL-карточку подтверждения** (2-TX `Prepare → Approve → Commit`);
   - *Внешний платёж, подписание УКЭП/ЭДО/ФНС* → `ai_forbidden = true` (агент может лишь открыть готовый экран и подсветить кнопку, но нажимает и подписывает человек с `HumanActorProof`!).
4. **Защита от гонок контекста (`ActiveScreenContext`):** UI-директива, прилетевшая с задержкой после того, как пользователь сменил экран или организацию, **не имеет права** вписать данные в чужую форму!

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Оркестрация **Cloud Knowledge MCP** (облачные инструкции/справка), защита XPIA (Prompt Injection) / 152-ФЗ (0 утечки ПДн), `agenthub` OCR и переключаемый биллинг **`ControLLM` («подписка ↔ токены ↔ Air-Gap»)** детально исследуются в **`DR-13`**. Здесь 100% глубины направлено на **Local In-App UI/Business MCP (`aifina-app-mcp`), `UiManifestIndex`, UI-директивы, закрытие `8/128` и архитектуру мульти-чата**!
- Визуальные токены чата и компоненты `aifina_ui` — в **`DR-07` / `DR-08`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **конец 2026**!):
1. **MCP 2025–2026 (Structured Tool Output, Resources, Elicitation, MCP Apps SEP-1865 `ui://`):** как инструмент MCP возвращает одновременно компактный текстовый/JSON результат для LLM и структурированный UI-артефакт/директиву для клиентского рендерера без засорения контекстного окна модели.
2. **AG-UI / A2UI / CopilotKit / Vercel AI SDK UI Stream (Tool Parts):** механизмы двусторонней синхронизации состояния экрана (`ActiveScreenContext` → Agent; `Client Tool / UI Directive` → App Router + FormSession) с защитой от устаревшего контекста (epoch/nonce).
3. **Dynamic Capability Discovery vs 100+ Static Tools (Anthropic Tool Search / Progressive Disclosure 2025–2026):** эмпирические данные о деградации точности выбора инструментов при `> 25` тулах в промпте и преимущества паттерна **`discover_capabilities` + Meta-Tools (`semantic_query`, `command_dispatch`, `ui_action`)**.
4. **Claude Desktop / Linear AI / Notion AI / Ramp Intelligence (UX мульти-чата):** ветки чата, отображение tool calls («Открыл ОСВ за 2026 год», «Нашёл 12 неоплаченных счетов»), inline-таблицы в чате с кнопкой «Развернуть в `AxDataGrid`», быстрая привязка контекста открытого документа.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Архитектура `UiManifestIndex` и протокола UI-директив (`DF-19`)
- Сравнить **Опцию A** (Typed UI Directives `UiDirectiveV1` + `UiManifestIndex`), **Опцию B** (Accessibility/DOM computer-use клики) и **Опцию C** (Server-Driven UI Patches) по 6 осям: детерминизм, скорость `p99`, кроссплатформенность Flutter + Vue 3.5, автоматическая поддержка новых экранов «Предприятия»/`PubHub`, безопасность (`authz`), сложность в Волне 1.
- Спроектировать **`UiManifestIndex` (живая карта программы для агента):**
  - Как `aifina-studio` + `configs/enterprise` + установленные плагины `PubHub` **автоматически** (из метаданных `UiSchemaV2`, `ContributionRegistry` и `SemanticQuery`) строят компактный, фильтруемый по правам `aifina-authz` граф:
    - все экраны (`screenKey`, название, синонимы на русском, параметры маршрута);
    - все доступные отчёты СКД 2.0 (`reportKey`, параметры, фильтры);
    - все интерактивные кнопки/действия (`uiElementId`, связанная команда `CommandBus`, `isMutating`, `aiForbidden`);
    - контекст текущего экрана (`ActiveScreenContext`: `orgId`, `activePersona`, `screenKey`, `entityId`, `screenEpoch`, `activeFilters`, `selectedRowIds`).
- Спроектировать **полный набор типизированных UI-директив `UiDirectiveV1`**:
  1. `ui.navigate` (переход на экран/карточку с параметрами и сохранением стека возврата);
  2. `ui.open_report` (открытие отчёта СКД 2.0 с выставленными фильтрами периода/контрагента/ЦФО);
  3. `ui.apply_filter` (применение фильтра/поиска в текущем открытом `AxDataGrid`);
  4. `ui.prefill_form` (открытие нового черновика и заполнение полей через `FormSession` с визуальной подсветкой «Заполнено ИИ» — **0 авто-сохранения**);
  5. `ui.highlight_control` (подсветка конкретной кнопки/поля на экране по `uiElementId` с мягким пульсирующим ореолом и подписью «Нажмите сюда»);
  6. `ui.render_inline_table` / `ui.render_metric_cards` (компактная таблица `<= 20` строк прямо в пузырьке чата с кнопкой «Открыть все N строк в `AxDataGrid`»);
  7. `ui.request_hitl_approval` (наглядная карточка подтверждения мутации `Prepare → Approve → Commit`).
- **Обязательный артефакт:** Сравнительная таблица `A vs B vs C` + вердикт + JSON Schema `UiDirectiveV1` и `ActiveScreenContext` + Mermaid `sequenceDiagram` выполнения команды *«Выведи неоплаченные счета за Q4 и открой годовой отчёт»*.

## Блок 2. Компактный слой `<= 18` универсальных инструментов (закрытие `8/128`, `C-04`)
- Провести инженерный разбор проблемы `8/128` в `crates/aifina-api/src/mcp/mod.rs`: почему 128 статических обёрток — антипаттерн и для точности LLM, и для скорости Волны 1.
- Спроектировать **канонический набор из `14–18` инструментов `aifina-app-mcp` для Волны 1**, который покрывает 95% возможностей всей программы (включая «Предприятие» и любые будущие плагины `PubHub` без добавления новых тулов!):
  - Группа Discovery (`2` тула): `app.discover_capabilities` (поиск экранов/отчётов/команд в `UiManifestIndex` с учётом прав), `app.describe_schema` (получение точной JSON-схемы конкретной команды `CommandBus` или отчёта `SemanticQuery`).
  - Группа UI Control (`5` тулов): `ui.navigate`, `ui.open_report`, `ui.apply_filter`, `ui.prefill_form`, `ui.highlight_control`.
  - Группа Data & Analytics (`4` тула): `data.run_semantic_query` (единый шлюз к СКД 2.0 + `SafePageBuilder` + `ClaimCheck`), `data.get_entity` (чтение карточки по `PrefixedUlid`), `data.search_entities` (поиск по `search_norm`), `data.export_report` (PDF/XLSX через `ClaimCheck`).
  - Группа Safe Mutations & Copilots (`5` тулов): `doc.stage_draft` (создание безопасного черновика через `CommandBus`), `doc.propose_commit` (создание HITL-токена `Prepare` с показом проводки «до/после»), `copilot.run_month_close_checks` (36 проверок `MC-01..36`), `copilot.simulate_what_if` (RAM-симулятор CFO), `copilot.check_counterparty_54_1` (светофор).
- Показать, как этот компактный слой сосуществует с историческим каталогом `domain_128_tools.rs` и `federation_6_tools.rs` (обратная совместимость для внешних MCP-клиентов!).
- **Обязательный артефакт:** Полная спецификация `<= 18` тулов `aifina-app-mcp` (`Имя × Вход × Выход × Уровень автономии [Auto / HITL / Forbidden] × Маппинг на живой Rust-модуль`).

## Блок 3. Архитектура и модель данных минималистичного мульти-чата (Flutter + Vue 3.5) (`DF-19`)
- Спроектировать **Dual-DB схему хранения мульти-чата** (`ai_chat_thread`, `ai_chat_message`, `ai_chat_tool_call`, `ai_chat_ui_directive` — `PG19 Paired FORCE RLS` + `SQLite3MC STRICT`, строго scoped на `(org_id, actor_id, active_persona)`, с `SyncClass` и `PrefixedUlid`, без утечки чатов между пользователями!).
- Спроектировать **протокол стриминга и восстановления** (`SSE/WS` в Cloud/LAN + `StreamSink<AiChatEvent>` в FRB v2 Desktop): типизированные события (`text_delta`, `tool_status`, `ui_directive`, `hitl_card`, `usage_update`, `done`, `error`), переключение между несколькими параллельными чатами, «привязка чата к текущему документу», отмена генерации кнопкой «Стоп».
- **Обязательный артефакт:** SQL DDL таблиц мульти-чата (`PG19` + `SQLite3MC`) + JSON-контракт `AiChatEvent` + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Устаревший `screenEpoch` (Гонка UI-директивы):** пользователь спросил *«заполни этот счёт»* на экране `doc_A`, но пока модель думала 4 секунды, он переключился на `doc_B` (или на другую организацию `org_2`) — как клиент безопасно отклоняет `ui.prefill_form` с предложением «Вернуться к счёту A и применить?».
2. **Огромная выборка (`45 000` проводок за год):** пользователь пишет *«выведи все проводки за 2026 год»* — как `data.run_semantic_query` возвращает модели только агрегаты + топ-15 строк + `ClaimCheck`, а клиенту шлёт `ui.open_report` для открытия полного `AxDataGrid` (не взрывая контекст LLM!).
3. **Неоднозначность в запросе пользователя:** пользователь пишет *«создай счёт Ромашке на 100 тысяч»*, но в справочнике 3 разных ООО «Ромашка» и 2 договора — как агент детерминированно запрашивает уточнение через компактную интерактивную карточку выбора в чате, не угадывая ИНН наугад!
4. **Агент вызывает `ui.highlight_control` для кнопки, скрытой в сворачиваемой секции или на другой вкладке:** как клиент автоматически раскрывает нужную вкладку/секцию, плавно прокручивает к элементу и подсвечивает его.
5. **Пользователь сменил активную персону (`owner → chief_accountant`, `Alt+P`) посреди открытого чата:** как чат фиксирует смену персоны и перестраивает доступный набор инструментов, не смешивая права и терминологию.
6. **Установлен новый сторонний модуль «Туризм» из `PubHub`:** без перезапуска и без перепрошивки промптов агент сразу начинает видеть экран «Путёвки» и команды модуля через `UiManifestIndex` и `app.discover_capabilities`.
7. **Попытка модели выдумать сумму в текстовом ответе:** как `ZeroRawNumberValidator` / `NumberSlot` (`{{metric_ref:...}}`) гарантируют, что итоговые суммы в чате строго совпадают с Rust-отчётом до копейки.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в UI-управляемых ИИ-агентах внутри ERP (Flutter + Vue + Local MCP), с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** спецификация Model Context Protocol (`2025–2026`, Stateless/Streamable HTTP, Structured Content, MCP Apps SEP-1865), AG-UI / CopilotKit / Vercel AI SDK UI Streams, Anthropic Tool Use / Progressive Discovery best practices (2025–2026), актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить>]`.
3. **Точность идентификаторов:** сохранять `rmcp`, `/mcp/v1`, `aifina-api`, `aifina-client-bridge`, `aifina-studio`, `UiSchemaV2`, `FormSession`, `CommandBus`, `SemanticQuery`, `aifina-authz`, `HumanActorProof`, `UiManifestIndex`, `UiDirectiveV1`, `aifina-app-mcp`, `ClaimCheck`, `ZeroRawNumberValidator` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий `aifina-app-mcp`, `UiManifestIndex` и панель мульти-чата (`W1-M7`).
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк UI-управляемых ИИ-агентов, AG-UI и Progressive Tooling (2026)`
   - `## 2. Вердикты по развилке DF-19 и коллизии C-04`
   - `## 3. Спецификация `UiManifestIndex`, `UiDirectiveV1` и компактного каталога `<= 18` тулов`
   - `## 4. Архитектура мульти-чата, DDL и стриминг-протокол `AiChatEvent` (Flutter + Vue)`
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`

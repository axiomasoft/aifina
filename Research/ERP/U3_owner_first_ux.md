---
title: U3. Owner-first / progressive-disclosure — cockpit-UX современных fintech/BI как enforceable инварианты
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [erp, ux, owner-first, cockpit, progressive-disclosure, fintech, bi, phase-04, anti-1c, axioma]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U3_owner_first_ux.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U3_owner_first_ux.md"
archive_git_blob: 03205d76d0a2330ac27fa087f07e9f24076a3f5c
---

# U3. Owner-first UX: cockpit-паттерны fintech/BI → проверяемые UX-инварианты Фазы 04

> Пробинг для Фазы 04 (UI Shell & Extensible Interface). Задача: перевести P-6 (Owner-First UX) и лестницу AI-автономии Tier 0–3 из деклараций в **measurable design rules**, которые enforcement-цепочка composition engine сможет проверять машинно. Бенчмарк — современные (2025–2026) fintech-дашборды (Ramp, Brex, Mercury, Qonto, Pennylane) и BI-движки (Metabase, Looker), НЕ 1С. Каждый вывод → проектное следствие для инвентаря экранов и анти-1С инвариантов.

---

## TL;DR — ключевые выводы

1. **Домашний экран лидеров рынка — это action center, а не дашборд и тем более не меню.** Ramp в 2025 схлопнул Inbox/MyRamp в один приоритизированный Home с секциями «Ready to Approve» / «Need attention»; Mercury строит Task Feed из time-sensitive задач, которые исчезают после выполнения. Формула: экран за 5 секунд отвечает на «что подтвердить / что заблокировано / что можно закрыть в один клик». Это прямая операционализация §2.1 анти-1С («меню без конца» → action center) и P-6.
2. **«Ready vs Needs attention» split — ключевой паттерн, а не косметика.** Чистые (низкорисковые) операции отделены от исключений: batch-скорость по чистым + видимость риска по флагнутым. Это enforceable правило раскладки Action Center.
3. **Answer-first — индустриальный стандарт BI-2025 (augmented analytics / NLG).** Gartner фиксирует переход к «data stories»: сверху written takeaway (что изменилось, драйверы, confidence, next action), под ним — evidence-чарты для визуальной проверки. Ровно UX-правило P-6 «каждый отчёт открывается выводом на человеческом языке до таблиц» — но теперь это отраслевой мейнстрим, а не наша прихоть.
4. **Executive-слой = 5–7 KPI, никогда больше, каждый — с target/trend/comparison.** Общепринятый предел когнитивной нагрузки; детали уходят в drill-down. Это точное числовое правило для инвентарного экрана Home/cockpit.
5. **Drill-through «summary → underlying records» — first-class механика (Metabase «View these records», Looker semantic-layer drill).** Направление строго одностороннее: агрегат → строки → первичка. Обратной сборки от первички к выводу пользователя не заставляют. Это уже сформулировано в P-6 как инвариант «любое число drill-down до транзакции, но не наоборот» — рынок подтверждает и даёт реализационный паттерн.
6. **Semantic/metrics layer как единый источник определений метрик снижает ошибки NLQ до ~⅔ (Looker + Gen-AI).** Каждый drill-шаг трассируем к определению метрики → explainability by construction. Для Axioma это мост между report-engine (Фаза 03) и Ask-AI: и человек, и MCP-tool ходят через один семантический контракт.
7. **Command palette / «Ask AI» — универсальный вход, принимающий И навигацию, И NL-запрос, но с жёстким разделением read vs write.** Safe-read исполняется сразу; consequential-write требует structured confirmation. Это прямая UX-проекция лестницы Tier 0–3 (Tier 0/1 = сразу, Tier 2/3 = подтверждение/лимиты).
8. **Empty state = guided decision screen, не «нет данных».** Четыре типа: connect / verification / processing (с ETA) / template. Копирайт делает три работы: что отсутствует, почему важно, единственный next action. Async-операции всегда с явным ETA — контрмера §3.7 анти-1С («что-то крутится в фоне»).
9. **Onboarding-to-first-value стадирует трение, а не фронт-лоадит.** Бенчмарк time-to-first-value: <15 мин отлично, 15–60 мин хорошо, >24 ч проблема. Персона-specific activation event (владелец ≠ бухгалтер) → цель AiFina «time-to-first-report ≤ 1 день» согласована с рынком.

---

## 1. Executive cockpit: 5–7 сигналов, action center вместо меню

### 1.1. Что делают Ramp / Mercury / Brex / Qonto

Единый паттерн 2025 у всех бенчмарков: домашний экран — **приоритизированный action center**, а не аналитический дашборд и не дерево разделов.

| Продукт | Механика home | Источник |
|:---|:---|:---|
| **Ramp** | 2025-редизайн: отдельные Inbox/MyRamp схлопнуты в один Home; секции «Ready to Approve», «Need attention», раскрываемые блоки прямого действия; сплит «All» / «My Expenses» (managerial vs personal) | support.ramp.com |
| **Mercury** | Task Feed на home (web + mobile под графиком баланса): time-sensitive задачи, исчезающие после выполнения | support.mercury.com |
| **Brex** | Approval-работа маршрутизируется в admin Tasks-inbox (Tasks → Transactions / Tasks → Expenses); AI 2025 авто-апрувит in-policy spend и выносит на review только out-of-policy/подозрительные — прямой аналог «Ready vs Needs attention» | brex.com/product-announcements |
| **Qonto** | Request-review как быстрый approval-flow поверх multi-layer правил; approve from anywhere (mobile continuity) | support-fr.qonto.com |

Формула, которую агрегирует рынок: home отвечает за **≤5 секунд** на три вопроса — *что нужно подтвердить сейчас · что заблокировано/рискованно · что закрывается в один клик*. Аналитика (чарты) — под задачами, как контекст, не как первый экран.

Рекомендуемая иерархия cockpit сверху вниз (консенсус источников):
- **Sticky top strip** — 5–7 сигналов: cash / runway / month spend / overdue approvals / blocked payments.
- **Action Center** (главная колонка): очереди `Ready to approve` · `Needs attention` · `Waiting on others` · `Expiring soon`.
- **Financial context** (вторая колонка): budgets · anomalies · payment calendar · policy alerts.
- **Operational tables** (низ): reimbursements · bills · card requests · transfers.

### 1.2. Правило 5–7 KPI и когнитивная нагрузка

Executive-слой BI-дашбордов ограничивается **5–7 KPI** — общепринятый предел «at-a-glance». Каждый KPI обязан идти с **target / prior-period / trend** (число без контекста = мусор: пользователь не должен мысленно реконструировать «хорошо это или шум»). Детали — только в drill-down, не в верхнем слое. Мешать >7 чисел + слабая иерархия + метрики без контекста = резкий рост cognitive load (hellopeople.com.au).

### 1.3. Проектные следствия (инвентарь экранов + constraint-contract)

- **Инвентарь: Home/cockpit — отдельный тип экрана, НЕ навигационное меню.** В slot-registry Фазы 04 у cockpit-экрана фиксированный набор именованных слотов: `signal-strip` (cap 5–7), `action-center`, `context`, `operational`. Плагин может *вкладывать карточки* в эти слоты (extension point dashboardWidgets из Фазы 03 §3), но не может заменить cockpit деревом разделов.
- **Enforceable инвариант INV-HOME-1:** `signal-strip` принимает **не более 7** сигнальных карточек; попытка вклада 8-й — ошибка валидации манифеста (constraint-contract), а не runtime-обрезка. Это машинно-проверяемая версия «меню НИКОГДА не первый экран».
- **INV-SIGNAL-2:** каждая сигнальная карточка обязана декларировать `value + comparison` (target | prior | trend). Карточка без comparison-биндинга не проходит AXF-валидацию. Прямой перевод «число без контекста запрещено».
- **Action-center как ядровой слот:** host владеет раскладкой очередей `ready | attention | waiting | expiring`; вклад плагина — типизированная task-card с обязательными полями `{amount, requester, policy_status, budget_impact, due, primary_action}` и явной пометкой `compliant | exception`. Split ready-vs-exception — инвариант раскладки, не опция дизайнера.

---

## 2. Answer-first: вывод на человеческом языке до таблиц

### 2.1. Рынок: augmented analytics / NLG / data stories

«Answer-first» (сначала takeaway, потом evidence) — не наша придумка, а **зафиксированный Gartner тренд 2025**: natural language generation превращает дашборды в «data stories»; generative AI контекстуализирует аналитику для intelligent applications (gartner.com, devprojournal). Полезная форма NLG — не generic-суммаризация, а структура: **что изменилось · вероятные драйверы · confidence · рекомендованное действие**, ниже — чарт для визуальной верификации (сохраняет доверие, режет время чтения руководителя).

Практический пример из Qonto/Pennylane insights-слоя: anomaly-карточки как «pattern deviation detectors» переводят сырой чарт в человеческий вопрос — *«Advertising spend ×3 к среднему»*, *«60% inflows от Client A — концентрация»*, *«upcoming outflows > inflows, риск уйти ниже безопасного баланса»*. Каждая аномалия → **одно решение** (cut / renegotiate / investigate / reschedule), а не «посмотрите на кривую сами».

### 2.2. Проектные следствия

- **INV-REPORT-1 (answer-first обязателен):** любой экран типа `report` в инвентаре обязан иметь заполненный слот `narrative` (что · почему важно · что проверить) **выше** слота `data-table`/`chart`. AXF-узел отчёта без `narrative` не валиден. Прямой машинный перевод P-6-правила.
- **Anomaly-карточка — типизированный блок словаря**, не свободный текст: обязательные поля `{statement_ru, driver_refs[], confidence, suggested_action, source_entries[]}`. Это стыкует P-4 (Explainability-First: `reason`+`confidence`+`source_entries`) с UX: одна и та же типизированная сущность рендерится и в cockpit-контексте, и в отчёте.
- **Связь с command-bus (Фаза 03 §4):** `suggested_action` карточки — не текст, а ссылка на команду command-bus. «Одна аномалия → одно решение» реализуется как кнопка, диспатчащая command (единый write-path UI/MCP/автоматизаций).

---

## 3. Drill-down: summary → record → первичка (и НИКОГДА наоборот)

### 3.1. Механика Metabase и Looker

- **Metabase**: клик по бару/ячейке → меню `Filter by this value` · `Zoom in` · **`View these records`** · `Break out by…` · `X-ray`. Из агрегата открывается новая «question» — таблица строк, сформировавших точку, с автопрокинутыми фильтрами. Работает автоматически, если вопрос построен на модели с размеченными типами колонок (time/category/FK); на сыром native-SQL drill ограничен тем, что SQL уже раскрыл (metabase.com/learn).
- **Looker**: drill — emergent-свойство **semantic layer (LookML)**. Каждый drill-шаг derived из тех же определений explore → соблюдает те же фильтры, джойны и row-level security → каждый шаг трассируем к определению метрики. «Define once, use everywhere». Маршрутизация NLQ через семантический слой снижает data-ошибки Gen-AI **до ~⅔** vs ungoverned-доступ (cloud.google.com).

Ключевой архитектурный вывод: «drill to underlying records» — **не фича, прибитая к чарту, а следствие семантического слоя**. У Metabase drill-логику несёт метаданные модели + MBQL-трансляция; у Looker — LookML. Полный путь: `metric tile → aggregated chart → View these records → row-level detail`.

### 3.2. Проектные следствия

- **INV-DRILL-1 (односторонность):** drill-контракт направлен строго `aggregate → rows → source-document`. Обратного пути «от первички к выводу собери сам» в словаре блоков нет. Это машинная форма P-6-инварианта «любое число drill-down до транзакции, но не наоборот».
- **Семантический слой = мост report-engine ↔ Ask-AI.** Report-engine Фазы 03 (декларативная schema + user settings + drill-down) выступает нашим аналогом LookML: определения метрик живут в одном месте, и человеческий drill, и MCP-tool «собери отчёт» ходят через один контракт. Следствие: **drill-способность экрана — не свойство виджета, а свойство биндинга** (узел, связанный с метрикой семантического слоя, автоматически получает `View records`; узел на «сыром» выражении — нет). Это стимулирует разработчиков строить на санкционированных метриках (анти-1С: против «магии в модуле формы»).
- **Explainability by construction:** т.к. каждый drill-шаг трассируем к определению метрики, «объясни это число» для Ask-AI — не отдельная фича, а обход того же графа определений. Совпадает с P-4 `source_entries`.

---

## 4. Command palette / «Ask AI»: единый вход, read vs write разделены

### 4.1. Рынок

Сильный паттерн 2025: **один input, принимающий и команды, и natural language** — «Connect my bank», «Why do you need my ID?», «Show unpaid invoices above €5k». Результаты — единая ранжированная панель: actions · screens · help · templates · AI-suggestions, привязанные к состоянию workspace. Критично: **явное разделение safe-read и consequential-write** — read исполняется сразу, write требует structured confirmation («Create rule», «Invite accountant», «Start KYB review»), иначе AI в high-trust-среде читается как непрозрачный (userpilot, clevertap). Ментальная эволюция ассистента: на онбординге — helper для intent-capture («мониторить кэш, сверять платежи или ловить фрод?»); дальше — copilot для исследования своих данных.

### 4.2. Проектные следствия

- **Инвентарь: Ask-AI / command palette — ядровой глобальный экран-вход** (не виджет одного модуля). Публикует extension point `commands` (Фаза 03 §3): плагин регистрирует именованные команды в палитру, но host владеет ранжированием и рендером результатов.
- **INV-ASK-1 (read/write gate = проекция Tier 0–3):** палитра классифицирует каждый intent по риску до исполнения. **Tier 0/1** (read, draft) → исполнение/preview сразу. **Tier 2/3** (recommendation-to-act, auto-action) → обязательный structured-confirmation-шаг с лимитами/approval-chain. Это связывает лестницу AI-автономии (P-4) с конкретным UX-gate: уровень Tier определяет, есть ли confirmation-барьер. Enforcement — на уровне command-bus (единый write-path): команда несёт `tier`, палитра рендерит confirmation по `tier ≥ 2`.
- **Всё через command-bus:** и клик в UI, и выбор в палитре, и MCP-tool диспатчат одни и те же типизированные команды. Палитра не имеет привилегированного write-канала мимо шины — это удерживает анти-1С инвариант «нет monkey-patching, только контрактные точки».

---

## 5. Empty states, статусы, ошибки: async с ETA, язык бизнеса

### 5.1. Рынок

Blank dashboard — одна из главных точек провала активации. Замена «нет данных» на **guided decision screen**. Четыре типа empty-state (tonik, userpilot):
- **Connect**: «Подключите банк/ERP/Open Banking, чтобы увидеть первый cash-flow».
- **Verification**: «Завершите верификацию бизнеса, чтобы включить выплаты» + причина + ожидаемое время.
- **Processing**: «Анализируем транзакции; дашборд аномалий заполнится через ~2 мин» — **явный ETA снижает тревогу** async-ожидания.
- **Template**: «Начните с CFO-дашборда / reconciliation / fraud-review» — шаблоны бьют пустой холст.

Копирайт делает три работы одновременно: *что отсутствует · почему важно · единственный primary action*. Ошибки и запросы данных — **на языке бизнеса**, не платформы.

### 5.2. Проектные следствия

- **INV-EMPTY-1:** каждый экран инвентаря обязан декларировать `empty_state` одного из четырёх типов с обязательным `{what_missing, why_matters, primary_action}`. Экран без валидного empty-state не проходит инвентарную проверку. (В 1С пустой список = просто пустой список — мы это запрещаем by construction.)
- **INV-ASYNC-1 (контрмера §3.7 «что-то крутится в фоне»):** любая операция дольше порога (P-2: >200 мс → фоновая) обязана иметь видимый `status + ETA + history`. Processing-state — типизированный блок словаря, а не свободный спиннер. Машинная форма P-6-правила «тяжёлая операция всегда имеет статус+ETA».
- **INV-ERROR-1:** ошибочный узел рендерится через типизированный `business-error` блок `{message_ru, suggested_next_step}` — stack trace / код исключения в owner-контурах словарём **не представим** (нет такого блока). Это hard-инвариант «ошибка на языке бизнеса, не stack trace», а не гайдлайн-пожелание. (Ср. §2.5 анти-1С: «кириллическая ошибка конфигуратора».)

---

## 6. Onboarding-to-first-value: стадированное трение

### 6.1. Рынок

Онбординг = довести до **осмысленного результата быстро**, не feature-tour. Бенчмарк time-to-first-value: **<15 мин — отлично, 15–60 мин — хорошо, >24 ч — проблема**. Fintech структурно тяжелее (KYC/AML), поэтому трение **стадируют**, а не фронт-лоадят: лёгкий signup → goal-capture → кратчайший путь к первому полезному дашборду → контекстный trust-слой (объяснять зачем данные *перед* шагом) → отложенный тяжёлый KYC только у gated-возможностей → save-and-resume. Ключ: **один activation event на персону** — finance-ops активируется на «первая сверка завершена», founder — на «первый 13-недельный cash-view».

### 6.2. Проектные следствия

- **Персона-specific activation в инвентаре:** у Axioma две владельческие персоны (владелец МСБ / бухгалтер) → два разных «first-value» экрана и две разных onboarding-ветки. Цель AiFina «time-to-first-report ≤ 1 день» (§5 North-Star) **согласована с рыночным «good» (15–60 мин)** для узкого first-report; ≤1 день — консервативный SLA с учётом импорта данных.
- **Метрики активации как evals для UX-инвариантов:** time-to-first-connected-source, time-to-first-trusted-insight, «Ask AI success rate» (доля первых промптов → полезный ответ/действие). Эти метрики — кандидаты в eval-set (Фаза 03) для проверки, что constraint-contract не только «не даёт испортить», но и «доводит до value».

---

## 7. Сводка: P-6 + Tier 0–3 → машинно-проверяемые инварианты Фазы 04

| ID | Инвариант (measurable rule) | Источник-правило | Где enforce |
|:---|:---|:---|:---|
| **INV-HOME-1** | Home = cockpit; `signal-strip` ≤ 7 карточек; меню НИКОГДА не первый экран | P-6, §2.1 анти-1С, 5–7 KPI | constraint-contract (валидация манифеста) |
| **INV-SIGNAL-2** | Каждая сигнальная карточка обязана нести `value + comparison` | 5–7 KPI + context | AXF-валидация биндинга |
| **INV-ACTION-3** | Action-center split `ready | exception`; task-card с обязательной схемой полей | Ramp/Mercury | slot-registry раскладка |
| **INV-REPORT-1** | Отчёт открывается слотом `narrative` (что·почему·проверить) ВЫШЕ таблиц/чартов | P-6, answer-first / Gartner NLG | AXF-структура узла report |
| **INV-DRILL-1** | Drill строго `aggregate → rows → source-doc`; обратной сборки нет в словаре | P-6, Metabase/Looker | семантический слой + binding |
| **INV-ASK-1** | Command palette: read сразу; write при `tier ≥ 2` → structured confirmation | P-4 Tier 0–3, fintech palette | command-bus (tier на команде) |
| **INV-EMPTY-1** | Каждый экран декларирует `empty_state` ∈ {connect,verify,processing,template} с 3-полевым копирайтом | empty-state patterns | инвентарная проверка |
| **INV-ASYNC-1** | Операция > порога имеет видимый `status + ETA + history`; спиннер без ETA запрещён | P-6, §3.7 анти-1С | типизированный block словаря |
| **INV-ERROR-1** | Ошибка = `business-error {message_ru, next_step}`; stack trace словарём не представим | P-6, §2.5 анти-1С | конечный словарь блоков |

**Главный архитектурный вывод для composition engine:** все девять инвариантов enforce-абельны **не рантайм-проверками, а формой словаря блоков и структурой AXF-узлов**. Owner-first перестаёт быть «гайдлайном для дизайнера» и становится свойством типовой системы: экран, нарушающий P-6, физически невыразим в санкционированном словаре (нет узла «меню на home», нет блока «stack trace», нет отчёта без narrative-слота). Это ровно тезис заказчика — «рамки, в которых нельзя сделать кашу» — доведённый до машинно-проверяемого контракта и подтверждённый тем, что лидеры рынка (Ramp/Mercury/Qonto/Looker) пришли к тем же паттернам эмпирически.

---

## Источники

1. https://support.ramp.com/hc/en-us/articles/39460230633363-Homepage-FAQ — Ramp 2025 home: приоритизированный action center, Ready-to-Approve / Need-attention, All / My Expenses split
2. https://support.mercury.com/hc/en-us/articles/28769957843732-Managing-tasks-in-your-Task-Feed — Mercury Task Feed: time-sensitive задачи, исчезающие после выполнения, на web+mobile home
3. https://support-fr.qonto.com/hc/en-us/articles/23947611631761-How-to-manage-my-team-members-Expense-reimbursements-on-Qonto — Qonto approval/reimbursement flow, multi-layer правила, approve from anywhere
4. https://support-de.qonto.com/hc/en-us/articles/23949205213201-How-can-I-manage-my-cash-flow-in-Qonto — Qonto cash-flow management: available balance/inflows/outflows, anomaly-карточки, cumulative vs running
5. https://support-de.qonto.com/hc/en-us/articles/23949200986641-What-are-the-basics-for-managing-my-dashboard — Qonto dashboard basics, категории/лейблы, insights
6. https://www.metabase.com/learn/metabase-basics/querying-and-dashboards/questions/drill-through — Metabase drill-through: «View these records», модель + типы колонок, ограничения native-SQL
7. https://github.com/metabase/metabase/issues/26836 — Metabase epic «make drill-through chiller» (эволюция underlying-records drill)
8. https://github.com/metabase/metabase/issues/59005 — Metabase 2025 фикс drill по агрегатам custom-колонок (v0.55.2)
9. https://cloud.google.com/blog/products/business-intelligence/opening-up-the-looker-semantic-layer — Looker semantic layer (LookML): define once, Open SQL Interface, drill trace к определению метрики
10. https://cloud.google.com/blog/products/business-intelligence/how-lookers-semantic-layer-enhances-gen-ai-trustworthiness — маршрутизация NLQ через семантический слой снижает data-ошибки Gen-AI до ~⅔
11. https://www.tonik.com/blog/empty-state-design-activation-patterns — empty-state = guided next step (connect/verify/processing/template), 3-работы копирайт
12. https://userpilot.com/blog/fintech-onboarding/ — fintech onboarding: стадирование трения, deferred KYC, command palette, activation event на персону
13. https://clevertap.com/blog/onboarding-fintech-app-users/ — fintech onboarding friction, progressive verification
14. https://hellopeople.com.au/knowledge/kpi-dashboard-best-practices — executive dashboard: предел 5–7 KPI, KPI с target/trend, drill-down, answer-first
15. https://www.gartner.com/en/conferences/emea/data-analytics-uk/sessions/detail/3867601-Magic-Quadrant-for-Analytics-and-Business-Intelligence-Platforms — Gartner 2025: NLG превращает дашборды в data stories, augmented analytics
16. https://www.devprojournal.com/news/arria-connect-natural-language-technology-to-support-augmented-analytics-and-report-automation-making-it-possible-to-add-nlg-to-any-api-based-platform/ — NLG для augmented analytics, narrative-consumption аналитики

17. https://www.brex.com/product-announcements/grouped-expenses-for-bulk-approval — Brex Tasks-inbox для expense/payment approval, группировка по budget/merchant, bulk-approve, AI-flagged expenses
18. https://www.brex.com/product-announcements/payment-approvals-now-easier-to-find-in-app — Brex 2025: payment approvals вынесены из tabs, admin видит нужные approvals из app (task/inbox паттерн)

---

## Верификация (adversarial, 2026-07-07)

Adversarial-проверка внешних фактов о чужих системах (попытка опровергнуть, RAG-грунтинг). Итог: все нагруженные факты, на которых держатся проектные выводы, **подтверждены** первичными источниками.

| Факт | Вердикт | Примечание / источник |
|:---|:---|:---|
| Ramp 2025: home заменяет Inbox+MyRamp, секции «Ready to Approve» (чистые, без флагов) / «Need attention» (флаги/policy) | **SUPPORTED** | support.ramp.com Homepage-FAQ подтверждает дословно, включая семантику split ready/attention |
| Mercury Task Feed: time-sensitive задачи исчезают после выполнения, на web+mobile home | **SUPPORTED** | support.mercury.com; поведение документировано, не 2025-специфичный баг |
| Looker semantic layer снижает data-ошибки Gen-AI NLQ «до ~⅔» | **SUPPORTED (с оговоркой)** | cloud.google.com (May 2025): дословно «as much as two thirds». ВАЖНО: это internal testing Google, best-case верхняя граница, без опубликованной методологии/выборки — трактовать как directional, не как измеренный бенчмарк. Формулировка «до ~⅔» в тексте корректна |
| Metabase drill: «View these records» / «Filter by this value» / «Zoom in» / «X-ray»; полный drill требует model + типы колонок, на raw-SQL ограничен | **SUPPORTED** | metabase.com/learn drill-through; подтверждена и механика, и ограничение native-SQL |
| Gartner 2025: NLG превращает дашборды в «data stories», augmented analytics — core-требование, не bolt-on | **SUPPORTED** | gartner.com session + cxtoday rundown; дословная цитата «NLG will turn dashboards into data stories» |
| Qonto: multi-layer approval-workflow (requester/amount/supplier), approve from mobile, instant transfer | **SUPPORTED** | support.qonto.com; подтверждены и multi-layer правила, и mobile-continuity |
| Brex: approval-работа в Tasks-inbox, AI 2025 авто-апрув in-policy + surface out-of-policy | **SUPPORTED (URL найден)** | ранее [UNVERIFIED-URL] → теперь brex.com/product-announcements ×2; паттерн ready/attention подтверждён, флаг снят |

**Самопомеченные эвристики (не факты о продуктах, оставлены как есть):** бенчмарк time-to-first-value (<15/15–60/>24ч) и порог «5–7 KPI» — индустриальные эвристики когнитивной нагрузки (userpilot/hellopeople), не первичное измерение; используются как ориентир, не как доказанный порог. Проектные инварианты (INV-HOME-1 cap=7 и др.) опираются на них как на design-choice, что корректно — enforce'абельность не зависит от «истинности» числа.

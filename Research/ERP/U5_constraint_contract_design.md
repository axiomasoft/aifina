---
title: "U5 — Контракт-ограничитель: как design-системы enforce'ят когерентность у сторонних разработчиков"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, phase04, ui-shell, constraint-contract, design-tokens, sandbox, sap-fiori, salesforce-lws, shopify-app-bridge, w3c-tokens, anti-1c]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U5_constraint_contract_design.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U5_constraint_contract_design.md"
archive_git_blob: 949d0c33c0f1b9d8ceb0a186fa932c291b631269
---

# U5. Контракт-ограничитель: «нельзя сделать кашу by construction»

> Исследование для Фазы 04 дизайн-программы Axioma (UI Shell & Extensible Interface).
> Вопрос: КАК зрелые платформы физически не дают стороннему коду сломать визуальную
> когерентность оболочки. Разбор SAP Fiori Horizon/SAPUI5, Salesforce SLDS + LWS, Shopify
> Polaris + App Bridge, W3C Design Tokens / Material 3 / Atlassian. Каждый вывод переведён в
> **контракт-ограничитель Axioma** и привязан к уже спроектированной цепочке enforcement Фазы 03
> (§2.4 contract kit, §5.3 запреты/ADR-037, §6.2 Stage-A линты, каталог extension points §3, AXF §4).
> Визуальный ЯЗЫК (палитра/типошкала/пиксельные компоненты) — **не здесь**, он в Фазе 05.
> Здесь только КОНТРАКТ: что можно/нельзя, конечный словарь, правило потребления токенов.

## TL;DR — ключевые выводы

1. **Когерентность у всех четырёх зрелых платформ держится на ОДНОМ приёме: сторонний код не рендерит визуал напрямую — он декларирует намерение, а хост-рантайм рендерит.** Различаются только рубежи: SAP — namespaced-классы + theme-parameters (мягкий, governance-heavy); Salesforce — Shadow DOM + LWS-песочница + styling hooks (жёсткий рантайм); Shopify — iframe + App Bridge как единственный канал к admin-chrome (процессная граница); все — токены как единственный источник цвета/spacing. Axioma уже стоит на самом сильном варианте этого спектра (AXF = декларация, host владеет рендером — 03 §3–4), но **правило потребления токенов в контракте ещё не зафиксировано явно** — это несущая дыра Фазы 04.
2. **«No raw canvas» реализуется не запретом, а отсутствием примитива.** Ни одна платформа не даёт стороннему коду абсолютное позиционирование (x/y) или сырой HTML/DOM в чужом дереве. SAPUI5 — container-driven grid с брейкпоинтами S/M/L/XL, «нельзя таскать виджет в произвольную координату»; Shopify — чужой DOM живёт в iframe, admin-chrome строит только хост. Для Axioma это значит: словарь блоков AXF должен быть **композиционным (регионы/слоты/грид), а не свободным canvas** — что уже так, но словарь блоков верхнего уровня (list/form/chart/kpi-tile/action-bar/detail-tab) в Фазе 04 надо canonizировать как конечный.
3. **Токены — единственный источник визуальных решений; компонент их ПОТРЕБЛЯЕТ по семантическому имени и НИКОГДА не знает конкретного значения.** W3C DTCG 2025.10 канонизировал это как vendor-neutral JSON (semantic-имена + отдельный Resolver Module с контекстами light/dark); Atlassian `@atlaskit/tokens` — компонент пишет `token('color.text')`/`token('elevation.surface')` (CSS-var по семантическому имени), значение резолвит тема, hex не знает; Salesforce — styling hooks `--slds-*` вместо глобального CSS. Смена темы = смена значений токенов, компонент «просто работает». Прямое следствие для Axioma: **модуль обращается к семантическим ролям (`danger`/`surface`/`onPrimary`), не к цвету**; Фаза 05 наполнит роли значениями, но контракт «роль, не значение» фиксируется сейчас.
4. **Enforcement = многослойный, не однорубежный.** Каждая платформа держит когерентность стеком: (a) сам API не даёт примитива нарушения (Shadow DOM, iframe, отсутствие canvas); (b) статический lint в CI (SLDS Linter/ESLint `no-hardcoded-values-slds2`, SARIF-отчёт, `@salesforce-ux/eslint-plugin-slds` 0.3.0, июль 2025); (c) governance/ревью для остатка. Это **1:1 архитектура Axioma 03**: рантайм deny-by-default + Stage-A линты + Stage-B AI-ревью. Дыра: у нас есть lint запрещённых API и tax-литералов, но **нет lint'а «hardcoded visual value»** — прямой аналог `no-hardcoded-values-slds2` надо добавить в ADR-037.
5. **Salesforce — эталон «песочница как рубеж»: LWS (преемник Locker с Winter'23, дефолт в новых orgs) даёт per-namespace virtual JS sandbox + API distortion; Shadow DOM изолирует стили компонента его поддеревом — чужой/родительский DOM стилизовать нельзя by construction.** Axioma сознательно выбрала «безопасность пайплайном, не рантаймом» для compiled-модулей (03 §5.1) — но урок Shadow DOM переносим на UI-уровень: **AXF-экран модуля не имеет доступа к дереву рендера оболочки** (уже так), и это надо держать как инвариант, а не как договорённость.
6. **Shopify показывает границу «своя поверхность vs хост-chrome» как раздельные словари компонентов.** Polaris web-components — внутри iframe (твоя поверхность); App Bridge web-components (app nav, app window, **title bar**, **save bar**) — конфигурируют admin-chrome вокруг, хост их рендерит. Title-bar навязывает даже design-governance: «только один primary action на странице». Для Axioma это карта на **разделение «AXF-экран модуля» (внутренняя поверхность) vs «слоты/action-bar/меню оболочки» (chrome, который host рендерит из декларации)** — уже заложено в 03 §3 (slots/menu/commands), Фаза 04 формализует, какие именно chrome-регионы существуют и их layout-правила (напр. «один primary action на action-bar»).
7. **Governance-heavy vs enforcement-heavy — осознанный trade-off.** SAP-модель самая мягкая (namespaced-классы + «не трогай внутренний DOM» = дисциплина + code review; сломать можно, но «на свой риск, поедет при апдейте»). Salesforce/Shopify — жёстче (песочница/iframe физически не пускают). Axioma должна быть **enforcement-heavy на дешёвых рубежах** (нет примитива нарушения в AXF + Stage-A lint) и governance только на остатке — потому что наша аудитория (в т.ч. «простая модель»-исполнитель и AI-генерация через MCP) не должна иметь возможности «на свой риск», как у SAP.
8. **AI-first DX меняет точку приложения контракта: у нас kit отдаётся не человеку в IDE, а MCP-сервером агенту.** Ни одна из изученных платформ пока не строит вокруг MCP (их DX — npm-пакеты + линтеры + docs). Это наш зазор: **собственный MCP-сервер экспонирует РОВНО санкционированный кит** (словарь блоков, каталог семантических виджетов, каталог токен-ролей, каталог команд/слотов) — Cursor/Claude Code физически получают только валидные строительные блоки, «вылезти» некуда, потому что альтернативного примитива в отдаваемом словаре нет. Это сильнее любого линта: линт ловит нарушение постфактум, MCP-кит не даёт его сформулировать.

---

## 1. Общая рамка: четыре рубежа enforcement

Свёл механизмы всех платформ в одну матрицу «рубеж → как реализован → жёсткость». Ключевой вывод: **когерентность держится не одним приёмом, а стеком, где каждый следующий рубеж дешевле нарушить, но и дешевле поймать.**

| Рубеж | SAP Fiori/SAPUI5 | Salesforce SLDS/LWS | Shopify Polaris/App Bridge | W3C/M3/Atlassian tokens | Axioma (03, есть) | Axioma (04, надо) |
|:---|:---|:---|:---|:---|:---|:---|
| **1. Нет примитива нарушения** | container-driven grid, нет absolute-позиционирования; renderer-контракт вместо raw HTML | Shadow DOM: стили компонента не текут наружу/внутрь чужого дерева; нет доступа к platform-DOM | iframe: чужой DOM физически отделён; admin-chrome строит только host через App Bridge | — (уровень значений) | AXF = декларация; host владеет рендером и размещением (§3–4); нет xpath, нет рисования в чужом дереве | **canonize конечный словарь блоков + chrome-регионы** |
| **2. Токены — единственный визуальный источник** | theme parameters + `--sap*` CSS-vars; hardcoded цвет/шрифт запрещён | styling hooks `--slds-*`; SLDS-классы вместо глобального CSS | Polaris tokens; компоненты с CDN наследуют design-system | DTCG semantic-токены + `themes.*`; `getTokenValue()` не знает значения | AXF-field не имеет прямого style; виджеты из каталога axioma_ui | **правило «модуль потребляет токен-роль, не значение» в контракт + запрет hardcoded visual** |
| **3. Статический lint в CI** | стайл-гайд + code review (governance-heavy) | SLDS Linter / `eslint-plugin-slds`, `no-hardcoded-values-slds2`, SARIF | Polaris lint-конвенции; component-from-CDN | build-pipeline из DTCG JSON | Stage-A: запрещённые API, raw SQL, tax-литералы (ADR-037) | **добавить lint `no-hardcoded-visual` + валидацию словаря блоков** |
| **4. Sandbox/процессная изоляция** | shared-runtime FLP: «не переопределяй internals, протечёт в чужое приложение» | LWS: per-namespace virtual JS sandbox + API distortion (дефолт Winter'23) | iframe/WebView как security boundary; App Bridge — единственный мост | — | compiled-модуль in-process (безопасность пайплайном §5.1); script — dart_eval permission-песочница | инвариант «AXF-экран не видит дерево рендера оболочки» держать явно |
| **5. Governance/ревью на остаток** | основной рубеж SAP | ISV-review + namespace | App Store review + App Bridge governance (1 primary action) | — | Stage-B AI-ревью + категории риска → человек | профиль ревью «UI-когерентность» |
| **6. AI-first раздача кита** | нет (npm + docs) | нет | нет | нет | MCP tools на командах (§3 п.8) | **MCP-сервер отдаёт весь санкционированный UI-кит агенту** |

---

## 2. SAP Fiori Horizon + SAPUI5 — «мягкая» модель: namespaced-классы + theme-parameters

### 2.1 Механизмы

- **Theming через параметры, не freehand CSS.** Визуальный словарь задают theme parameters (исторически `sap.ui.core.theming.Parameters.get()`, теперь также как CSS custom properties в theming base content). Hardcoded цвета/шрифты/картинки в приложениях и кастомных контролах **явно названы источником проблем дизайна и доступности** — они не адаптируются при смене темы, включая high-contrast [1].
- **Horizon-паттерн «delta CSS».** Приложение может определять свои CSS-переменные, но **выводя их из официальных SAP-переменных** (`--sapList_Background` и т.п.) — кастомный стиль остаётся привязан к платформенным токенам, а не изобретает свой визуальный язык. И только когда ни один существующий theming-parameter не решает задачу [2].
- **Кастомные контролы разрешены, но surface стилизации намеренно узкий:** нельзя таргетить внутренние SAPUI5-классы, нельзя стилизовать сгенерированный DOM напрямую, нельзя полагаться на динамические ID, нельзя un-namespaced-селекторы (всё это нестабильно между версиями и опасно в shared runtime FLP). Можно — только вешать **свои namespaced-классы** и стилизовать их [1].
- **«No raw HTML» = следствие правил стабильности, а не отдельный запрет.** Стилизация произвольного внутреннего DOM или инъекция HTML повышает риск поломки и клеша стилей, особенно в shared-среде: внутренние деревья контролов не гарантированы стабильными [1].
- **Density — политика размера, НЕ свобода лэйаута.** Cozy (touch, ~3rem) / compact (mouse, ~2rem) меняют только размеры/spacing контролов внутри той же layout-системы; **не превращают Fiori в free-form canvas**. Лэйаут container-driven: CSSGrid с брейкпоинтами S/M/L/XL, «нельзя таскать виджет в произвольную x/y-координату» [3][4][5].

### 2.2 Проектное следствие для Axioma

- Берём **принцип «свой стиль выводится из платформенных токенов, не изобретает язык»** — но переносим на более жёсткий рубеж: у нас модуль вообще **не пишет CSS**, он выбирает семантический виджет из каталога и семантическую роль (Фаза 05 свяжет роль со значением). SAP-модель «namespaced-класс + не трогай internals» — это то, чего мы избегаем как слишком мягкого (можно нарушить «на свой риск»).
- **Density как декларируемая политика, не свойство модуля.** Как SAP просит явно объявлять `compact/cozy` в `manifest.json`, так и у нас плотность оболочки — свойство хоста/пользователя, а не модуля: AXF-экран не задаёт spacing в пикселях, он живёт в density-режиме оболочки. Фаза 04 должна ввести density как параметр composition engine, Фаза 05 — значения.
- **Container-driven, не canvas** — прямое подтверждение, что словарь блоков AXF должен быть регион/грид/слот-ориентированным (уже так: `section/table/tabs/slot` в 03 §4), без примитива absolute-позиционирования. Это фиксируем как инвариант словаря блоков.
- Урок shared-runtime FLP («агрессивный CSS одного приложения течёт в другое») — аргумент, почему нам нельзя допускать сырой стиль **вообще**: в multi-tenant cloud и в composition из нескольких модулей на одном экране (слоты) протечка недопустима by construction.

---

## 3. Salesforce SLDS + LWS/Locker — «жёсткая» модель: Shadow DOM + песочница + styling hooks + линтер

### 3.1 Механизмы

- **Lightning Web Security (LWS) — преемник Locker** (дефолт в новых orgs с Winter'23, Locker сворачивается). Меняет реализацию изоляции: вместо тяжёлого проксирования DOM/JS (Locker) — **per-namespace virtual JS sandboxes + API distortion** (по предложениям TC39). Код исполняется ближе к нативному, но изолирован от других namespace и platform internals; сторонние библиотеки работают лучше (видят «нормальные» browser API) [1][2][3].
- **Namespace-изоляция остаётся:** компонент не может дотянуться до internals чужого namespace или platform-объектов без явного контракта; cross-namespace DOM-доступ блокируется/дисторшится [1][2].
- **Shadow DOM ортогонален LWS и отвечает за инкапсуляцию стилей:** стили компонента влияют **только на его shadow-tree**; стилизовать произвольный родительский/соседний DOM нельзя by construction. LWS правит JS/безопасность, Shadow DOM — инкапсуляцию/стиль [4].
- **Styling hooks вместо глобального CSS:** кастомизация — через **SLDS design tokens и `--slds-*` styling hooks**, не через глобальные CSS-оверрайды; не полагаться на наследование из внешнего DOM. Валидация — SLDS Validator [4].
- **Разделение слоёв:** security-архитектура (Locker→LWS) правит JS/данные; **SLDS/токены/линтер правят внешний вид** — отдельные, комплементарные рубежи [4].
- **Линтер как CI-рубеж:** `@salesforce-ux/eslint-plugin-slds` 0.3.0 (июль 2025); правило **`no-hardcoded-values-slds2`** ловит hardcoded CSS-значения (color, spacing, width, height, line-height, borders, box-shadow, шрифты) и требует заменить на `--slds-*` hooks с литералом-fallback; плюс deprecated-классы, unsupported hooks, naming. **SARIF-отчёт** для CI/GitHub code scanning; `--fix` для bulk-ремедиации [6][7].

### 3.2 Проектное следствие для Axioma

- **Shadow DOM = наш инвариант «AXF-экран не видит дерево рендера оболочки».** У Salesforce стиль-инкапсуляция физическая (браузерный Shadow DOM); у нас аналог — то, что модуль **не оперирует Flutter-деревом оболочки вообще**, он отдаёт AXF-декларацию, а host рендерит. Это надо держать как заявленный инвариант композиции, а не побочный эффект (аналогично тому, как Salesforce явно документирует Shadow DOM-границу).
- **`no-hardcoded-values-slds2` → прямой прообраз недостающего Axioma-линта.** ADR-037 (03 §5.3) сейчас банит raw SQL, tax-литералы, ffi/process/mirrors, «UI вне слотов» — но **не банит hardcoded visual value** (цвет/шрифт/spacing/размер). Это дыра: без неё модуль, даже строя из каталога виджетов, может протащить пиксельный отступ/hex. **Retro-delta: добавить в ADR-037 запрет hardcoded visual + Stage-A lint `no-hardcoded-visual` (SARIF в отчёт разработчику)** — прямой аналог, зрелость доказана Salesforce.
- **Styling hooks = наш «токен-роль».** Salesforce не даёт задать цвет — даёт выбрать hook, который резолвится темой. Наш контракт: AXF-виджет/блок принимает **семантическую роль намерения** (`intent: danger|success|neutral|primary`), не значение; Фаза 05 маппит роль в токен-значение. Фиксируем контракт «роль, не значение» сейчас.
- **Разделение «security-слой vs design-слой» подтверждает нашу 03-архитектуру:** у нас безопасность = пайплайн+рантайм (deny-by-default), а когерентность = отдельный design-контракт (словарь блоков + токен-роли + lint). Не смешивать: kill-switch/permissions — одно, визуальный контракт — другое; оба enforced, но разными рубежами.
- LWS-модель «песочница на дешёвых языковых примитивах» — референс для нашего **script-типа (dart_eval)**, не для UI: UI-когерентность мы держим отсутствием примитива (нет доступа к дереву), а не JS-дисторшеном.

---

## 4. Shopify Polaris + App Bridge — «граница» модель: iframe + host рендерит chrome

### 4.1 Механизмы

- **Embedded app рендерится в iframe (web) / WebView (mobile)** — DOM приложения в изолированной поверхности, не внутри Admin-документа. Это и есть главная security/integration-граница [1].
- **App Bridge — контролируемый message-слой** через который приложение просит окружающую admin-shell отрисовать санкционированный chrome (nav, title bar, modals, save bars), вместо прямого cross-document DOM-доступа. «iframe = твоя песочница, Admin = доверенная оболочка»: внутри фрейма рисуй что хочешь, но окружающий chrome переопределить/мутировать нельзя [1].
- **Два раздельных словаря компонентов:** Polaris web-components — UI **внутри** твоей поверхности (`<Page>`, таблицы, формы, карточки); App Bridge web-components (**app nav, app window, title bar, save bar**) — координируют admin-chrome **снаружи**, хост их рендерит [1][2].
- **Title bar как design-governance, не только транспорт:** конфигурирует нативный admin title bar (heading, breadcrumbs, primary/secondary actions, status-слоты) и навязывает правила — **только один primary action на страницу**, secondary группируются. Save bar — авто-интеграция через `data-save-bar` [2].
- **Компоненты с CDN Shopify:** Polaris унифицирован через web-components по Admin/Checkout/Customer Accounts/App Home, компоненты приезжают с CDN → приложения наследуют свежий design-system автоматически (не вкомпилен у разработчика) [1].

### 4.2 Проектное следствие для Axioma

- **Разделение «внутренняя поверхность vs chrome оболочки» — прямая карта на Axioma.** У нас «внутренняя поверхность» = AXF-экран модуля (`screens`); «chrome оболочки» = `menu` + `slots` + action-bar + dashboard-регионы, которые **host рендерит из декларации** (03 §3). Shopify подтверждает: это должны быть **разные словари** с разными правилами. Фаза 04 должна явно каталогизировать chrome-регионы оболочки (глобальная навигация, header/title-bar экрана, action-bar, footer, plugin-tabs, dashboard-grid) и их layout-ограничения.
- **«Один primary action на action-bar» — образец layout-constraint в словаре блоков.** Наш `action-bar`-блок должен нести встроенные правила когерентности (напр. ровно один primary-action, остальные — secondary/overflow), проверяемые contract-тестом и Stage-A. Это тот самый «нельзя сделать кашу»: не «дизайнер попросил», а **правило блока**.
- **iframe-граница ≈ наш инвариант композиции.** Мы не используем iframe (single Flutter-процесс), но функциональный эквивалент — **модуль не имеет ссылки на рендер-дерево оболочки**; композицию ядро+вклады делает composition engine, модуль отдаёт только декларации в санкционированные регионы. Held by construction (нет API), как у Salesforce Shadow DOM.
- **Компоненты из CDN → наш «каталог виджетов во владении оболочки».** У Shopify свежий design-system приезжает с CDN, а не вкомпилен в приложение — модуль всегда наследует актуальный визуал. У нас аналог: семантический каталог виджетов axioma_ui + токены **принадлежат оболочке/продуктовому SDK** (`host:` в манифесте), модуль их только потребляет по имени; обновление визуального языка (Фаза 05, смена темы/токенов) применяется ко всем модулям без их пересборки. Это же — ответ на боль 1С «изменение = релиз»: визуальный апдейт оболочки не требует ре-сабмита модуля.

---

## 5. Design tokens (W3C DTCG / Material 3 / Atlassian) — компонент потребляет, не задаёт

### 5.1 Механизмы

- **W3C DTCG «Design Tokens Format Module 2025.10»** — vendor-neutral JSON: semantic-имена (`color.primary`, `color.surface`), алиасы (`{color.background.base}`), структурированные значения (`colorSpace`+`components`, `{value,unit}`), наследование `$type` на группе, современные color-spaces (P3, Oklch), component-level ссылки. Токены = единый источник визуальных решений. Тематизация (light/dark/high-contrast/brand) — не отдельный ключ `themes.*` в самом формате, а **отдельный Resolver Module 2025.10**: `resolutionOrder` из наборов с условиями-контекстами (`when: {mode: dark}`), резолвер по контексту схлопывает граф в один flat-набор — без дублирования файлов [1].
- **Material 3** — роли (`primary`, `onPrimary`, `surface`, `onSurface`, elevation, state layers) моделируются как semantic-токены; component-роли через алиасы (`button.primary.bg → {color.primary}`); `themes.light/dark` меняют значения при **стабильных semantic-именах** [1].
- **Atlassian `@atlaskit/tokens`** — основной API `token('color.text')`/`token('elevation.surface')` возвращает CSS-переменную (`var(--ds-*)`) по семантическому имени; `getTokenValue()` — только для императивного получения резолвнутого значения в JS; `setGlobalTheme({colorMode:'auto'})` монтирует тему; наблюдение за сменой — observer-API (`ThemeMutationObserver`/`useThemeObserver`). **Компонент никогда не знает конкретный цвет — только semantic-имя токена**, значение резолвит рантайм по активной теме. Миграция = маппинг литеральных цветов → semantic-токены (не 1:1 hex); Atlassian явно предупреждает: hardcoded hex ломает dark mode [1].
- **Общий инвариант всех трёх:** компоненты «тупые» — ссылаются на токен по имени (`button.primary.bg`, `text.body`, `border.subtle`), **никогда не хардкодят hex/rgb/oklch**; theming-рантайм резолвит имя → значение по активной теме. Смена темы = swap значений переменных, компонент «просто работает» [1].

### 5.2 Проектное следствие для Axioma

- **Это несущее правило контракта-ограничителя Axioma: «модуль потребляет токен-роль по семантическому имени, никогда не задаёт значение».** Фиксируется В ФАЗЕ 04 как контракт (имена ролей + правило потребления), значения — Фаза 05. Разделение прямо по DTCG: semantic-имена стабильны, значения меняются темой.
- **Стабильные semantic-имена = версионируемый контракт.** Как AXF-узлы имеют opaque stable ID (03 §4.4), так и **каталог токен-ролей** должен быть версионируемым контрактом (lane, аналог `pluginManifestVersion`): добавление роли — minor, удаление/переименование — major с deprecation ≥2 major (та же дисциплина, что у extension-точек 03 §3). Модуль, использующий `intent.danger`, работает во всех темах и через смену визуального языка.
- **DTCG-совместимость формата токенов** — тактическое следствие для Фазы 05, но заложить сейчас: каталог ролей Axioma описывать в структуре, совместимой с DTCG 2025.10 (semantic + themes-оверрайды), чтобы Flutter `ThemeData`-генерация и потенциальный внешний токен-пайплайн были возможны. Это не проектирование визуала — это проектирование ФОРМЫ контракта.
- **Component-level алиасы (`button.primary.bg`)** — образец гранулярности: модуль оперирует ролью намерения (`danger`), а не компонент-специфичным токеном; компонент-токены — внутренняя кухня каталога axioma_ui/Фазы 05. Контракт для модуля — **минимальный набор intent-ролей**, не полная токен-таблица (меньше surface = меньше способов сломать).

---

## 6. Синтез: несущие механизмы → контракт-ограничитель Axioma (Фаза 04)

### 6.1 Четыре несущих механизма и их отражение

| Механизм (индустрия) | Сильнейшая реализация | Статус в Axioma | Действие Фазы 04 |
|:---|:---|:---|:---|
| **A. Нет примитива нарушения** (декларация вместо рендера) | Salesforce Shadow DOM / Shopify iframe | ✅ есть: AXF-декларация, host владеет рендером (§3–4); модуль не видит дерево оболочки | Держать как **явный инвариант композиции**; canonize конечный словарь блоков + chrome-регионы |
| **B. Токен-роль вместо значения** | Atlassian `getTokenValue` / DTCG semantic | ⚠️ частично: AXF-field без style, но правило не в контракте | **Ввести контракт «модуль потребляет intent-роль, не значение»** + версионируемый каталог ролей |
| **C. Статический lint hardcoded visual** | SLDS Linter `no-hardcoded-values-slds2` | ❌ нет (есть только tax-литералы/raw SQL) | **Добавить в ADR-037 + Stage-A lint `no-hardcoded-visual`** (SARIF в отчёт) |
| **D. AI-first раздача санкционированного кита** | — (ни у кого нет) | 🟡 частично: MCP tools на командах | **MCP-сервер отдаёт весь UI-кит агенту** (наш зазор — сильнее линта) |

### 6.2 Конечный словарь блоков AXF (несущее — canonize в Фазе 04)

Индустрия доказала: словарь должен быть **двухуровневым** — структурные примитивы (уже есть, 03 §4: `screen/field/section/table/action/rule`, 6 шт.) + **композиционные блоки верхнего уровня** (регионы-архетипы, из которых собирается экран). Второй уровень в 03 не canonizирован — это работа Фазы 04. Стартовый конечный набор (из probe + прецедентов):

| Блок | Что рендерит host | Прецедент | Встроенные layout-правила (пример) |
|:---|:---|:---|:---|
| `list` | таблица/список сущности с колонками из EntitySchema | Shopify `<Page>`+table, SAP list | колонки из каталога виджетов; нет свободного HTML в ячейке |
| `form` | AXF-форма (§4) | SAP form, все | field = один узел; density из оболочки |
| `detail-tab` | вкладка на экране-детали (в слот `#plugin_tabs`) | Salesforce record page tabs | контент — только AXF-фрагмент |
| `action-bar` | панель действий экрана | Shopify title-bar | **ровно один primary action**; остальные secondary/overflow |
| `kpi-tile` | плитка метрики на dashboard-грид | SAP smart tiles | размер в grid-span, не px; значение из command/query |
| `chart` | график из каталога типов (bar/line/pie) | — | тип из конечного каталога; нет кастомного рендера |
| `dashboard-grid` | грид kpi/chart/widget | SAP FLP, Shopify | colSpan/rowSpan-брейкпоинты, нет x/y |
| `menu-entry` | пункт навигации оболочки | все | parent = якорь оболочки; sequence детерминирован |

Инвариант словаря: **нет блока `raw`/`canvas`/`html`/`custom-widget`** — отсутствие примитива = «нельзя сделать кашу». Неизвестный блок → fallback-плейсхолдер + телеметрия (03 §4.2), экран живёт.

### 6.3 Правило «модуль не задаёт визуал — потребляет токены»

Формулировка контракта (несущее, Фаза 04):
1. AXF-узел/блок принимает **семантическую intent-роль** (`primary|neutral|danger|success|warning|info` + структурные роли `surface|onSurface|border|...`), НЕ цвет/шрифт/размер.
2. Плотность (density) — режим оболочки, не свойство модуля; spacing в px в AXF **запрещён**.
3. Каталог ролей — **версионируемый контракт** (lane, deprecation ≥2 major), DTCG-совместимая форма.
4. Значения ролей (палитра/типошкала) — **Фаза 05**; смена значений/темы не требует пересборки модуля (урок Shopify-CDN + Atlassian-темы).
5. Enforcement: `no-hardcoded-visual` lint (Stage-A) + отсутствие style/color-пропа в AXF-схеме (нет примитива) + contract-тест (§2.4 расширить пунктом «AXF не содержит визуальных литералов»).

### 6.4 Раздача через SDK + собственный MCP (AI-first DX — наш зазор)

Ни одна изученная платформа не строит DX вокруг AI-агента — их рубеж это npm+linter+docs+review. Наш ход (усиливает «нельзя сделать кашу»):

- **MCP-сервер Axioma экспонирует РОВНО санкционированный кит:** (a) словарь блоков §6.2 с их схемами и правилами; (b) каталог семантических виджетов axioma_ui; (c) каталог intent-ролей §6.3; (d) каталог команд/слотов/якорей из реестра extension-точек (03 §3). Агент (Cursor/Claude Code) генерирует AXF, **выбирая только из отданного словаря** — альтернативного примитива в ките нет, «вылезти» некуда by construction.
- **MCP сильнее линта:** линт ловит нарушение постфактум в CI; MCP-кит **не даёт сформулировать** нарушение (нет `raw-html`-инструмента, нет `set-color`-параметра). Это точка, где «жёсткие рамки» и «простой AI-first DX» совпадают — цель Фазы 04.
- **Отдаётся через тот же `axioma_dev_sdk`** (03 §1.3): MCP-сервер — часть dev-runtime; `axioma dev` поднимает его локально, RegHub Stage-A валидирует, что сгенерированный AXF ⊆ словарь (тот же принцип «код ⊆ декларация», 03 §7.1).
- Contract-kit (§2.4) расширяется: MCP-кит и Stage-A lint **строятся из одного источника** (реестр словаря блоков + ролей) — как SLDS Linter и SLDS-токены из одного design-system-источника. Один source of truth → нет расхождения «что MCP разрешил vs что lint запретил».

### 6.5 Как ложится на цепочку enforcement 03 (без пересмотра, только расширение)

| Рубеж 03 | Что добавляет Фаза 04 (constraint-contract) |
|:---|:---|
| §3 каталог extension-точек | +конечный словарь блоков верхнего уровня + каталог chrome-регионов оболочки с layout-правилами |
| §4 AXF | +intent-роли вместо стилей; +запрет визуальных литералов; блоки §6.2 как обёртки над примитивами §4 |
| §2.4 PluginContractTests | +пункт «AXF не содержит hardcoded visual»; +«action-bar: ≤1 primary»; +«блоки ⊆ словарь» |
| §5.3 запреты / **ADR-037** | +пункт «hardcoded visual value (color/font/spacing/size) запрещён — только intent-роли» |
| §6.2 Stage-A линты | +`no-hardcoded-visual` (SARIF), +валидатор словаря блоков и chrome-регионов |
| §3 п.8 MCP tools | +MCP-сервер, отдающий санкционированный UI-кит (словарь блоков/виджетов/ролей) агенту |

---

## 7. Анти-1С инвариант

| Боль 1С (R4 / 03 §4.5) | Как контракт-ограничитель её закрывает |
|:---|:---|
| §4.2 coupling UI/логики; «меню без конца» (§2.1) | Словарь блоков конечен; меню — merged-реестр с детерминированным порядком (03 §3); нет способа наплодить произвольные формы вне словаря |
| Строковая магия обработчиков, инструментально слепая | action = ссылка на зарегистрированную команду (03 §4.1); MCP-кит вообще не даёт примитива «строковый обработчик» |
| §4.5 деградированный web-клиент (разный рендер на платформах) | host владеет рендером из одной AXF-декларации; визуальный язык (Фаза 05) един на desktop/mobile/web; смена темы без пересборки модуля |
| P-6 жёсткие UX-правила — 1С их местами имеет, но обходятся кодом | У нас правила встроены в БЛОК (action-bar: ≤1 primary) и в отсутствие примитива, а не в дисциплину; обойти нельзя by construction (в отличие от SAP «на свой риск») |
| Изменение = релиз конфигурации | Визуальный апдейт оболочки (токены/тема) применяется ко всем модулям без ре-сабмита (урок Shopify-CDN) |
| Лестница AI-автономии Tier 0–3 | MCP-кит отдаёт AI ровно санкционированный словарь — AI генерирует UI, физически не способный испортить оболочку; Tier-политика команд (03 §3 п.8) сохраняется |

Ключевой сдвиг относительно всех прецедентов: **Axioma держит когерентность на самых дешёвых рубежах (нет примитива + MCP-кит + lint), а governance/ревью — только на остатке.** SAP слишком мягок (governance-heavy, «на свой риск»), Salesforce/Shopify жёстки но заточены под web-runtime (Shadow DOM/iframe). Наш эквивалент жёсткости — **декларативность AXF + отсутствие ссылки на рендер-дерево оболочки + AI-first раздача кита** — и он сильнее, потому что ловит нарушение до его формулировки, а не после.

---

## Верификация (adversarial)

Скептическая перепроверка несущих внешних фактов через perplexity-web (2026-07-07). Пытался опровергнуть — не опроверг ни одного несущего утверждения; две мелкие формулировочные неточности исправлены по тексту.

| Факт (несущий вывод держится на нём) | Вердикт | Уточнение / источник |
|:---|:---|:---|
| Salesforce LWS — преемник Locker, дефолт в новых orgs с Winter'23, per-namespace virtual JS sandbox + API distortion | **SUPPORTED** | Введён Spring'22, дефолт новых orgs Winter'23; help.salesforce `rn_lwsec_new_orgs`, developer.salesforce `lws-intro`. Изоляция per-namespace + distortions подтверждены |
| SLDS-линтер: правило `no-hardcoded-values-slds2`, пакет `@salesforce-ux/eslint-plugin-slds` 0.3.0, SARIF-отчёт | **SUPPORTED** | npm/jsdelivr: latest 0.3.0 (2025); правило таргетит SLDS 2 (beta); SARIF 2.1.0 через Code Analyzer/SLDS Linter. Оговорка: правило допускает hardcoded-значение как fallback рядом с валидным `--slds-*` hook. Точный месяц «июль 2025» — по CHANGELOG-источнику, пофакторно не критичен |
| Shopify title-bar навязывает «один primary action на страницу» | **SUPPORTED** | Текущие App Bridge / `s-page` docs: «Only one primary action per page for clear hierarchy»; `primaryAction` — единичный слот, `secondaryActions` — массив. Это UX-governance, не запрет второй важной кнопки в теле страницы |
| Shopify Polaris web-components приезжают с CDN → приложение наследует свежий design-system | **SUPPORTED** (с нюансом) | Для App Home/Admin — да: `cdn.shopify.com/shopifycloud/polaris.js`, unified web-components стабильны с 2025-10 (shopify.dev changelog). Для Checkout/Customer Accounts механизм иной: компоненты в extension-runtime, CSS переопределить нельзя вовсе. Несущий тезис (визуал во владении хоста, не вкомпилен) — верен |
| DTCG «Design Tokens Format Module 2025.10»: semantic-имена, алиасы, P3/Oklch, тематизация | **SUPPORTED, формулировка исправлена** | Формат подтверждён (`version: 2025.10`, structured values, наследование `$type`, Oklch/P3). Тематизация — **не ключ `themes.light/dark` в самом формате, а отдельный Resolver Module** (`resolutionOrder` + контексты). §5.1 и TL;DR §3 поправлены |
| Atlassian `@atlaskit/tokens`: компонент потребляет токен по имени, не знает hex | **SUPPORTED, формулировка исправлена** | Верно; но основной API — `token('...')` (возвращает CSS-var), а `getTokenValue()` — вспомогательный для резолвнутого значения в JS. §5.1-bullet поправлен. `setGlobalTheme`, observer-API подтверждены |
| SAPUI5: namespaced-классы, запрет таргетить internal DOM / dynamic IDs, запрет hardcoded цветов, theme-parameters | **SUPPORTED** | help.sap / sapui5 docs: control CSS guidelines (уникальный root-класс + суффиксы Root/Inner), запрет generated IDs и tag-only селекторов, `sapThemeText*`-классы и `Parameters.get()`, вывод из семантических LESS-параметров (`@sapUiText`), запрет hardcoded ради High Contrast |

Итог: все проектные следствия Фазы 04 (нет примитива нарушения · токен-роль вместо значения · lint hardcoded-visual · разделение внутренняя-поверхность/chrome · визуал во владении оболочки) опираются на подтверждённые факты. Несущих опровержений нет.

## Источники

**SAP Fiori Horizon / SAPUI5:**
1. https://developers.sap.com/tutorials/ui5-webcomponents-react-styling..html — theming через параметры, запрет hardcoded цветов/шрифтов, namespaced-классы, запрет таргетить internal DOM/dynamic IDs
2. https://community.sap.com/t5/technology-blog-posts-by-sap/theme-specific-css-for-your-application/ba-p/13961249 — Horizon «delta CSS», вывод своих CSS-vars из `--sap*`, `--sapSapThemeId` как fallback
3. https://help.sap.com/docs/UI_ADD-ON_FOR_SAP_NETWEAVER_20/b4b7cba328bc480d9b373c7da9335537/e54f729da8e3405fae5e4fe8ae7784c1.html — content density cozy/compact
4. https://www.sap.com/design-system/fiori-design-web/v1-38/foundations/visual/cozy-compact — density как политика размера (~3rem/~2rem)
5. https://github.com/SAP-docs/sapui5/blob/main/docs/10_More_About_Controls/sap-ui-layout-cssgrid-cssgrid-d6fc40b.md — CSSGrid, брейкпоинты S/M/L/XL, container-driven вместо free-positioning

**Salesforce SLDS / LWS:**
1. https://developer.salesforce.com/docs/platform/lightning-components-security/guide/lws-intro.html — LWS: per-namespace virtual JS sandbox + API distortion, преемник Locker
2. https://blogs.perficient.com/2025/12/05/lightning-web-security-lws-in-salesforce/ — LWS vs Locker (2025), namespace-изоляция
3. https://help.salesforce.com/s/articleView?id=release-notes.rn_general_lwsec_new_orgs.htm — LWS дефолт в новых orgs (Winter'23)
4. https://www.slideshare.net/slideshow/shadow-dom-css-and-styling-hooks-in-lwc-what-you-need-to-know/242587931 — Shadow DOM инкапсуляция стилей, styling hooks `--slds-*`, SLDS-токены, SLDS Validator
6. https://github.com/forcedotcom/salesforcedx-vscode-slds/blob/master/CHANGELOG.md — SLDS Linter, `no-hardcoded-values-slds2`, SARIF, `@salesforce-ux/eslint-plugin-slds` 0.3.0 (июль 2025)
7. https://help.salesforce.com/s/articleView?id=release-notes.rn_slds.htm — правила SLDS Linter, deprecated-классы, unsupported hooks

**Shopify Polaris / App Bridge:**
1. https://shopify.dev/docs/api/app-home — iframe/WebView как security boundary; App Bridge как message-слой к admin-chrome; Polaris web-components из CDN; app nav/app window/title bar/save bar
2. https://shopify.dev/docs/api/app-home/app-bridge-web-components/title-bar — title-bar: heading/breadcrumbs/primary+secondary actions; «один primary action на страницу»; save-bar через `data-save-bar`

**W3C Design Tokens / Material 3 / Atlassian:**
1. https://www.w3.org/community/reports/design-tokens/CG-FINAL-format-20251028/ — DTCG «Design Tokens Format Module 2025.10»: semantic-имена, `themes.light/dark`, алиасы, P3/Oklch; Material 3 роли; Atlassian `@atlaskit/tokens` (`getTokenValue`, `setGlobalTheme`, `useThemeObserver`); инвариант «компонент потребляет токен по имени, не знает значения»

> Внешние факты верифицированы через perplexity-web (2026-07-07) с цитированием источников.
> `[UNVERIFIED]`: точная нумерация внутренних SAP theme-parameters и полный список `--slds-*` hooks
> не выверялись пофакторно (не несущее для контракта — Фаза 05). Формулировки правил платформ
> приведены по цитируемым официальным докам SAP/Salesforce/Shopify/W3C.

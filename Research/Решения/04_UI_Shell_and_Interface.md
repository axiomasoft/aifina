---
title: "04 — UI Shell и расширяемый интерфейс Axioma"
project: Axioma (AxiomaErpSdk / AiFina / AiResto / RegHub)
type: design-spec
status: "reviewed (RV-5 2026-07-07 — правки внесены: 1 high / 7 med / 4 low; RV-8 2026-07-07 — ShellRuntimeState формализован)"
created: 2026-07-07
inputs: [00_MASTER_PLAN_V3, 02_Codebase_Architecture, 03_Developer_SDK_and_Module_Platform, U1_extensible_app_shells, U2_1c_interface_dogfood, U3_owner_first_ux, U4_cross_deploy_shell, U5_constraint_contract_design, A3_declarative_ui, R6_flutter_extensibility]
tags: [axioma, ui, shell, navigation, ia, composition, constraint-contract, axf, owner-first, anti-1c]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/04_UI_Shell_and_Interface.md"
archive_git_blob: 2e928f5bacab1616ff926a0508bf59fe714ad6a5
---

# 04. UI Shell и расширяемый интерфейс

> **Назначение.** Самодостаточная спецификация продуктовой оболочки Axioma на SDK-уровне
> (`axioma_ui` + `axioma_router`): что видит пользователь при запуске, из чего состоит экран,
> как навигация и экраны собираются из ядра + вкладов модулей в **одну лаконичную оболочку,
> которую нельзя превратить в кашу**. Это runtime-host сторона developer-платформы: Фаза 03
> описала, *что модуль декларирует* (`manifest.contributions`, §3), Фаза 04 — *куда в живом
> экране это садится и как оболочка остаётся когерентной при 50 модулях*.
>
> **Место в каноне.** Подчиняется `00_MASTER_PLAN_V3.md` (D28–D29 три контура деплоя, D30
> иерархия SDK, D33 расширяемость) и `02_Codebase_Architecture.md` (роль `axioma_ui`/`axioma_router`,
> `AxiomaContext`, contracts/). Развивает `03_Developer_SDK_and_Module_Platform.md` §3 (каталог
> extension points) и §4 (AXF) — **не пересматривает, а достраивает runtime-host половину** и
> вносит адресные ретро-правки (§9). Грунт-исследования: `research/U1..U5` (расширяемые оболочки,
> dogfood 1С, owner-first UX, кросс-деплой, контракт-ограничитель) + анти-1С канон
> [[03_1C_Pain_Analysis (AiFina)]] (§2.1, §4.2, §4.5, P-6).
>
> **Ключевой тезис документа.** «Жёсткие эстетические рамки, в которых нельзя сделать кашу» —
> это не косметика, а **сам механизм расширяемости**. Все зрелые платформы (SAP Fiori,
> Salesforce Lightning, Shopify, ServiceNow, VS Code) держат когерентность одним приёмом:
> *сторонний код не рендерит визуал — он декларирует намерение, host-рантайм рендерит*. Axioma
> уже на сильнейшем варианте (AXF-декларация, host владеет размещением — 03 §3–4). Фаза 04
> закрывает несущую дыру: **контракт-ограничитель** (конечный словарь блоков + правило «модуль
> потребляет intent-роль, не значение») и **composition engine** (детерминированное слияние с
> бюджетом плотности). Визуальный ЯЗЫК (палитра/типошкала/пиксельные компоненты) —
> **не здесь**, он в Фазе 05 (Design System). Здесь — только КОНТРАКТ: что можно/нельзя,
> словарь, потребление токенов, форма каталога ролей.
>
> **Скоуп (утверждён):** гибрид «A + контракт-ограничитель из B + схематичные карты регионов».
> Полный A (IA, навигация, инвентарь экранов, composition engine, UI extension surface,
> анти-1С инварианты, ретро-дельты) + несущий срез B (контракт-ограничитель, §6) + лёгкий C
> (схематичные mermaid-карты регионов, не мокапы). Уровень — **SDK** (`axioma_ui`),
> AiFina и AiResto — две эталонные сборки поверх одной оболочки.

---

> **⚠ Ретро-дельта Фазы 07 (Internationalization) → `07_Internationalization.md` §10.3 (Δ04-1).**
> Поля блоков §7: `message_ru`→`message`, `statement_ru`→`statement` (locale-разрешаемые:
> строка или `{code, params}`) — правится в ADR-044 до принятия; startup S0–S7 += под-стадия
> **S5b org-locale** (`LocaleContext {uiLanguage, formatLocale, jurisdiction}` — отдельная
> грань, НЕ в ShellCapabilities). Канон дельт — 07 §10.

## 0. Что видит пользователь: запуск → оболочка (обзорная карта)

Последовательность от старта программы до рабочего экрана. Детали — §2 (lifecycle), §1 (регионы),
§3 (экраны).

| # | Момент | Что на экране | Раздел |
|:--|:---|:---|:---|
| 1 | Запуск бинарника/веба | Мгновенная **рама** из кэша: тема, скелет оболочки (двухфазный bootstrap, фаза-1) — без белого экрана | §2.2 |
| 2 | Определение контура | `DeployProfile` → `ShellCapabilities`: какие регионы вообще существуют (standalone/self-hosted/cloud) | §2.1 |
| 3 | Идентификация | Лицензия (standalone) или вход (self-hosted/cloud); в cloud — **выбор организации** (селектор скрыт при 1 орг) | §2.2 |
| 4 | Гидрация | Фаза-2: ядро поднято, данные подтянуты, sync прикреплён | §2.2 |
| 5 | **Стартовый экран** | **Home по персоне** — сигнальный cockpit (владелец) / рабочая очередь (кассир/бухгалтер). Меню НИКОГДА не первый экран | §3.3 |
| 6 | Навигация | Панель разделов (subsystem-driven, ≤7±2), собранная composition engine из ядра + вкладов | §1.2, §5 |
| 7 | Работа | Экран из конечного словаря архетипов (list / record-form / dashboard / report / wizard); слоты заполнены вкладами модулей | §3.1, §4 |
| 8 | Сквозные действия | Top-bar-зоны: глобальный поиск + «Спросить AI» + уведомления (read сразу, write — structured confirmation по AI-Tier). *«action-center» как блок — очередь Home (§3.3/INV-ACTION-3), не эта зона* | §1.2, §7 |

```mermaid
flowchart LR
  L["Запуск"] --> R["Рама из кэша<br/>(тема+скелет)"]
  R --> DP["DeployProfile →<br/>ShellCapabilities"]
  DP --> ID["Лицензия / вход<br/>(+ выбор орг в cloud)"]
  ID --> HY["Гидрация ядра<br/>+ attach sync"]
  HY --> HP["🏠 Home по персоне<br/>(сигналы, НЕ меню)"]
  HP --> NAV["Разделы (≤7±2)<br/>composition engine"]
  NAV --> SCR["Экран-архетип<br/>+ слоты вкладов"]
  HP -. сквозное .-> AC["Action-center:<br/>поиск · Ask-AI · уведомления"]
  SCR -. сквозное .-> AC
```

**Инвариант старта:** разработчик модуля **не пишет startup-код** ни в одном контуре — lifecycle
владеет оболочка (§2.2). Модуль лишь декларирует вклады; когда и где они появятся — решает host.

---

## 1. Модель IA и оболочка

### 1.1 Два реестра слотов (ADR-040)

Индустриальный урок U1/U5: слоты живут на **двух ортогональных семантических уровнях**, и их
нельзя смешивать (ServiceNow shell vs page; Shopify App Bridge chrome vs Polaris surface;
Salesforce utility-bar vs record-page). Axioma заводит **два реестра**:

| Реестр | Владелец | Что публикует | Кто вкладывает | Бюджет |
|:---|:---|:---|:---|:---|
| **shell-slot-registry** | `axioma_ui` (host) | Сквозная «хромота» оболочки: primary-nav (разделы), global-search, ask-AI, notifications, user-menu, utility/side-panel, command-palette | Только через `menu`/`commands` + курирование host'а | Жёсткий: ≤7±2 разделов, фикс. набор сквозных зон |
| **screen-slot-registry** | Каждый **ядровый экран** сам | Локальные слоты экрана: `header.actions`, `sidebar`, `tabs`, `sections`, `related`, `footer`, `ext_fields` | `slots`/`fields`/`dashboardWidgets` (03 §3) | Per-slot cardinality (0..1 / 0..N) + cap |

**Правило:** `dashboardWidget` физически не может попасть в primary-nav, `menu`-вклад — в
`header.actions` чужой формы. Каждый contribution-тип несёт **typed target-класс** (по образцу
Salesforce LWC `targets`), и target-класс ⊆ допустимые для этого реестра (ретро-правка 03 §3, §9).

### 1.2 Регионы оболочки (карта зон)

От 6 панелей интерфейса «Такси» 1С (разделы / функции / открытые / инструменты / избранное /
история — U2) сокращаем до **4 зон** (лишнее убивает запрет оконного стекинга и AI-driven
избранное/история):

```mermaid
flowchart TB
  subgraph SHELL["axioma_ui — оболочка (одна на 3 контура)"]
    direction TB
    TOP["① TOP-BAR: контекст-орг (свитч при multiOrg) · global-search · Ask-AI · notifications · user-menu"]
    subgraph BODY[" "]
      direction LR
      NAV["② NAV-RAIL<br/>Разделы (subsystem-driven, ≤7±2)<br/>+ функции текущего раздела (≤2 уровня)"]
      WORK["③ WORKSPACE<br/>Экран-архетип (§3.1)<br/>+ screen-slots вкладов"]
    end
    STATUS["④ STATUS-STRIP (условный): sync-индикатор (remoteSync) · offline-баннер · staleness-баннер (.atcp)"]
  end
  TOP --- BODY
  BODY --- STATUS
```

- **① TOP-BAR** — сквозная зона (shell-slot-registry). `org-switcher` виден только при
  `multiOrg`. Ask-AI и global-search — единый вход, принимающий и навигацию, и NL-запрос (§7,
  INV-ASK-1).
- **② NAV-RAIL** — панель разделов + функции текущего раздела. Собирается composition engine
  (§5) из merged-реестра; **никакой модуль не рисует меню сам**.
- **③ WORKSPACE** — единственный контекст (запрет «формы на форме»/оконного стекинга, P-6);
  переходы вглубь — drill-down/detail-split, не новое окно.
- **④ STATUS-STRIP** — условные регионы по `ShellCapabilities` (§2.3): у standalone
  local-only sync-индикатора нет вообще (честность, P-6).

### 1.3 Персона-профили над одним каталогом (ADR-045)

Персоны — **не отдельные сборки**, а разные visibility-политики над ОДНИМ каталогом
contribution'ов (аналог «один app на персону» Dynamics + role→space Fiori, U1):

| Персона | Продукт | Стартовый Home | Что видит в nav |
|:---|:---|:---|:---|
| **Owner** (владелец) | AiFina | Сигнальный cockpit (§3.3) | Деньги / Отчёты / (без «дебет-кредит») |
| **Accountant** (бухгалтер) | AiFina | Рабочая очередь: черновики к подтверждению | Учёт / Документы / Закрытие месяца / Отчёты |
| **Operator** (кассир/официант) | AiResto | POS-экран смены | Продажи / Смена / Возвраты |
| **Developer/Admin** | оба | Admin-консоль / модули | Настройки / Модули / (instance-admin — §2.3) |

Термины «дебет/кредит/проводка/регистр» — только в персоне Accountant; Owner видит
«деньги/расходы/прибыль» (P-6). Смена персоны = смена visibility-политики, не переустановка.

---

## 2. Startup / lifecycle и контуры деплоя

### 2.1 Контракт `ShellCapabilities` (ADR-045)

Контур деплоя — **не ветка `if(deployMode)` в коде оболочки**, а декларативный контракт-грань
`AxiomaContext` (прецедент Sentry/Mattermost: один build-артефакт + рантайм-флаги, не build-time
`#ifdef CLOUD` — U4). **Две ортогональные оси возможностей:**

```
ShellCapabilities = deployCaps(DeployProfile)  ⊕  entitlementCaps(org-plan)
```

| Ось | Источник | Примеры полей |
|:---|:---|:---|
| **deploy-capabilities** (структурные) | `DeployProfile` (D28) | `multiOrg`, `remoteSync`, `instanceAdmin`, `offlineNative`, `licenseKind` |
| **plan-entitlements** (per-org) | подписка / RegHub | `hostedBilling`, `usageAnalytics`, AI-Tier-3, платные модули |

**ShellRuntimeState (формализовано RV-8 → ADR-045-амендмент).** Динамическое рантайм-состояние —
`connected`, `syncBacklog`, `contentStaleness` — в `ShellCapabilities` НЕ входит: caps статичны
(меняются только сменой профиля на S2 / плана на S5), runtime-state — **отдельная реактивная
грань**, перевычисляемая непрерывно. Условные регионы §2.3 гейтуются предикатами над ОБЕИМИ
гранями; в плагин-API/AXF runtime-state доступен теми же whitelist-предикатами, что capability, —
контур по-прежнему модулю не виден (анти-контурность §2.3 сохраняется).

Mapping живёт в продуктовом SDK (`aifina_sdk/deploy/*.dart`, D30); host читает готовый контракт.
Разведение осей критично: self-hosted-enterprise видит те же billing/admin-экраны, что cloud, но
с другим источником данных (`hostedBilling` — plan-флаг, не синоним cloud). **Инверсия admin-UI**
(GitLab-урок): `instanceAdmin` присутствует в standalone/self-hosted и ОТСУТСТВУЕТ в cloud (инстанс
ведёт провайдер) — два яруса `instanceAdmin` vs `orgAdmin`.

### 2.2 Staged startup S0–S7 + двухфазный bootstrap (ADR-046)

Единый конвейер на клиенте (`aifina_client/bootstrap`), надстроенный над `kernelBootstrap`;
стадии S4–S6 схлопываются в near-no-op в standalone и разворачиваются в cloud:

| Стадия | Что делает | standalone | cloud |
|:---|:---|:---:|:---:|
| **S0** launch | Точка входа | ● | ● |
| **S1** frame | **Фаза-1**: рама из кэша (тема/токены/скелет) — мгновенно, без белого экрана (Linear-паттерн) | ● | ● |
| **S2** deploy-profile | Резолв `DeployProfile` → **deployCaps** (структурная ось `ShellCapabilities`; entitlementCaps — позже, S5) | ● | ● |
| **S3** kernel | `kernelBootstrap` (**фаза-2** начинается) | ● | ● |
| **S4** identity | Лицензия (standalone) / аутентификация (cloud) | ◐ лицензия | ● вход |
| **S5** org-context | Выбор организации; **резолв entitlementCaps** (per-org план) → `ShellCapabilities` полон | ○ 1 орг, скрыт | ● селектор |
| **S5b** org-locale (Δ04-1) | Резолв `LocaleContext {uiLanguage, formatLocale, jurisdiction}` — после org известна юрисдикция (07 §4.1); отдельная грань, **НЕ** в ShellCapabilities | ◐ дефолт | ● per-org |
| **S6** hydrate | Данные + attach sync (remoteSync) | ◐ локально | ● + sync |
| **S7** home | **Home по персоне** — контур-инвариантная финальная стадия, резолвится ролью, не деплоем | ● | ● |

> **Стыки осей и стадий (RV-5):**
> — `ShellCapabilities = deployCaps ⊕ entitlementCaps` (§2.1) резолвится **в два приёма**:
>   deployCaps на **S2**, entitlementCaps — только после **S5** (план per-org). Регионы,
>   гейтуемые entitlement (billing/usage, платные модули, AI-Tier-3), зажигаются пост-S5; рама S1
>   и ранние регионы зависят ТОЛЬКО от deployCaps.
> — `connected` — **динамическая** грань (рантайм-состояние сети), НЕ структурный deployCap:
>   offline/staleness-баннеры (§2.3) перевычисляются непрерывно, не единожды на S2.
>   Формализовано: `ShellRuntimeState` (§2.1, RV-8 → ADR-045-амендмент).

**Двухфазность обязательна** для offline-старта standalone и cloud на плохом канале: S1 даёт
раму немедленно, тяжёлое (S3/S6) — в фоне.

### 2.3 Условные shell-регионы по capability

Регион с невыполненным предикатом **не рендерится (hide, не disable)** — слой-фильтр перед
рендером, по аналогии с permission-guards `axioma_router`:

| Регион | Предикат | Контур |
|:---|:---|:---|
| org-switcher | `multiOrg` | cloud + self-hosted с ≥2 юрлиц |
| instance-admin | `instanceAdmin` | standalone / self-hosted (НЕ cloud) |
| org-admin | роль | везде |
| billing / usage | `hostedBilling` | cloud + entitlement |
| license/staleness-баннер | `licenseKind=offlineLease` (Δ04 от 13/PF-1: нейтральный литерал; механика = Ed25519-lease ADR-018 формализован 13 §2, «RSA» из литерала убран — легаси за интерфейсом) | standalone |
| sync-индикатор | `remoteSync` | self-hosted / cloud (у standalone нет) |
| offline-баннер | `remoteSync && !connected` | при обрыве |
| AI-ассистент | регион **всегда присутствует** (Δ04 от 09/RV-9: предикат `connected` снят); состояние L0/L1/L2 — из `ShellRuntimeState` + capability-banner (09 §7), silent-fallback запрещён (росс. облачная LLM, D16/D21) | офлайн → явная деградация L2, не молчаливое исчезновение |

(`connected` в предикатах — из `ShellRuntimeState` §2.1; `remoteSync`/`licenseKind`/`multiOrg`/
`instanceAdmin` — deployCaps; `hostedBilling` — entitlementCaps.)

**Инвариант анти-контурности:** `DeployProfile`/`deployMode` **недоступны** из плагин-API и
AXF-выражений; единственный санкционированный путь условности — `requiresCapability` в манифесте
(ретро-правка 03 §3) + capability-предикаты в AXF-rules (whitelist expressions). Custom-lint-гейт
на утечку `DeployProfile` в плагин-поверхность. Разработчик модуля **не думает про контур**.

---

## 3. Инвентарь экранов

### 3.1 Словарь экран-архетипов (ADR-041)

Инвентарь — **конечный словарь архетипов**, не свободная верстка. Сторонний разработчик
**выбирает архетип и заполняет слоты через AXF**, не рисует template (анти-org-spaghetti U1):

| Архетип | Назначение | Ключевые слоты | navigable по умолчанию |
|:---|:---|:---|:---:|
| `dashboard-hub` | Home/cockpit — сигналы | signal-strip · action-center · context · operational | ● (корень персоны) |
| `list` | Журнал/реестр записей | header.actions · filters · columns · bulk-actions · row-actions | ● |
| `record-form` | Карточка сущности | header.actions · sections · tabs · related · ext_fields · footer | ○ (по deep-link/related) |
| `report` | Отчёт | **narrative** (обяз., §7) · params · chart · data-table · export | ● |
| `wizard` | Пошаговый процесс | steps · summary | ○ |
| `detail-split` | Master-detail (POS, сверка) | list-pane · detail-pane | ● |

`navigable:false` по умолчанию для вторичных экранов (record-form, wizard): доступны по
deep-link/related/search, **не засоряют дерево меню** — структурная защита от «меню без конца».
Вариативность per-role/per-tenant — **параметрами AXF поверх архетипа, НЕ новым экраном**.

### 3.2 Ядровый инвентарь (эталонные сборки)

**AiFina (Owner + Accountant):**

| Экран | Архетип | Персона | Публикует слоты | Nav |
|:---|:---|:---|:---|:---:|
| Home cockpit | `dashboard-hub` | Owner | signal-strip, action-center | ● корень |
| Рабочая очередь | `dashboard-hub` | Accountant | action-center (черновики) | ● корень |
| Счета/остатки | `list` | Owner/Acc | filters, row-actions | ● |
| Транзакции (журнал) | `list` | Accountant | filters, columns, bulk, row-actions | ● |
| Карточка операции | `record-form` | Accountant | sections, tabs, related, **ext_fields** | ○ |
| Контрагенты | `list`+`record-form` | Acc | tabs (`core.party_form#plugin_tabs`), ext_fields | ● / ○ |
| Документы | `list` | Acc | row-actions, related | ● |
| Отчёты | `report` | Owner/Acc | **narrative**, params, export | ● |
| Закрытие месяца | `wizard` | Accountant | steps, summary | ○ |
| Ask-AI | сквозной (top-bar) | все | — | — |
| Настройки / Модули | `list`+`record-form` | Admin | — | ● |

**AiResto (Operator):** POS-смена (`detail-split`), Продажи (`list`), Возвраты (`wizard`),
Закрытие смены (`wizard`) — тот же словарь архетипов, та же оболочка.

### 3.3 Схематичные карты регионов ключевых экранов (light C)

**Home cockpit (Owner)** — сигналы, не меню (INV-HOME-1):

```mermaid
flowchart TB
  subgraph HOME["dashboard-hub · Owner · ≤7 карточек в signal-strip"]
    S["① SIGNAL-STRIP: остатки · прибыль(±) · кассовый разрыв · топ-расходы<br/>(каждая карточка: value + comparison — INV-SIGNAL-2)"]
    A["② ACTION-CENTER: «3 черновика к подтверждению» · anomaly-карточки (объяснение на языке бизнеса)"]
    C["③ CONTEXT: период · орг"]
    O["④ OPERATIONAL (dashboardWidgets вкладов, только сигнал-тип, не список)"]
  end
  S --> A --> C --> O
```

**Журнал (list)** — серверная пагинация/фильтр, drill-down, без «формы на форме»:

```mermaid
flowchart TB
  subgraph LIST["list · header.actions · filters · columns · row-actions"]
    H["header.actions (≤1 primary — INV, §6.3)"]
    F["filters (серверные)"]
    T["columns (drill-down до записи, односторонний — INV-DRILL-1)"]
    R["row-actions → command-bus"]
  end
  H --> F --> T --> R
```

**Карточка (record-form)** — авто-скаффолд из схемы, форма без бизнес-кода (анти-1С §4.2):

```mermaid
flowchart TB
  subgraph FORM["record-form · sections · tabs · related · ext_fields"]
    HA["header.actions: Сохранить/Провести/Сторно → command-bus"]
    SE["sections (семантические группы, авто из схемы)"]
    TB["tabs: core + plugin_tabs (вклады модулей)"]
    EF["ext_fields (авто-слот, merge Frappe: user + plg_*)"]
    RE["related (артефакты по ссылке, не определение — §4.3)"]
  end
  HA --> SE --> TB --> EF --> RE
```

---

## 4. UI extension surface (runtime-host сторона каталога 03 §3)

Фаза 03 §3 задала **что модуль декларирует** (9 точек). Здесь — **куда это садится в живой
оболочке**.

### 4.1 Реестр публикации слотов ядром

Каждый ядровый экран публикует конечный набор именованных типизированных слотов:

```
screen.publishSlot(id, cardinality, allowedContribTypes, order-policy)
```

Вклад адресует **stable opaque slot-ID + объявленный target-класс**, НЕ позицию/xpath
(инверсия Odoo). `slot-ID` версионируется semver; удаление/переименование = breaking, ловится
**capability-negotiation при установке манифеста**, не hard-fail в рантайме. Deprecated-слот
живёт ≥2 major (урок Odoo, канон 03 §3).

| Хост-экран | Публикуемые screen-slots | cardinality |
|:---|:---|:---|
| `core.party_form` | `#plugin_tabs`, `#header.after`, `#ext_fields` | 0..N / 0..N / 0..N |
| `core.home` (cockpit) | `#operational` (dashboard-grid) | 0..N (cap ≤ бюджет) |
| `core.txn_list` | `#header.actions`, `#row-actions`, `#filters` | 0..1 primary / 0..N / 0..N |
| shell (top-bar) | `#nav-sections`, `#command-palette` | ≤7±2 / 0..N |

### 4.2 Typed target + `requiresCapability` (ретро-правка 03 §3)

Каждый contribution-тип декларирует **typed target-класс** (dashboardWidget → только
dashboard-grid; menu → только nav) + опциональный **`requiresCapability`** (напр. `hostedBilling`)
— host сам показывает/скрывает по `ShellCapabilities`. Registration-API три режима (образец
Filament NavigationBuilder): `auto-discover gated` / `append` / `full-compose`.

### 4.3 Определение артефакта ≠ размещение (Frappe-инвариант)

`dashboardWidget`/`report`/`field` — **самостоятельные артефакты**; хаб/форма только **ссылаются**
на них через слот (Frappe: Chart/Number Card встраиваются, не определяются в верстке хаба). Поле
на чужой форме = **метаданные-оверлей `ext_field_def`** (ADR-017), не `ALTER`/xpath. Composition
engine кладёт в слот **ссылку на артефакт, не его определение** — так апгрейд хоста не ломает вклад.

---

## 5. Composition engine

Ядро оболочки: превращает merged-реестр (ядро + вклады) в одну лаконичную поверхность.

### 5.1 Алгоритм слияния (ADR-039)

Модель = **host-owned declarative placement** (VS Code/Fiori: declare capability → host chooses
surface → user overrides в рамках разрешённого). Категорически **НЕ** императивная plugin-owned
(Obsidian `getRightLeaf/setViewState`) и **НЕ** структурный xpath-вклад (Odoo).

```
1. Собрать eligible вклады по slot-ID (из обоих реестров §1.1)
2. Фильтр deny-by-default В ПОРЯДКЕ (формализовано 06 §6.1):
      PDP (роль/право, `canBatch`) → персона (visibility-профиль, НИКОГДА не расширяет право,
      INV-AZ-4; персона ≠ роль — §1.3) → ShellCapabilities/entitlement (контур/план)
3. Бюджет плотности слота: overflow → глобальный каталог/search, НЕ в дерево
4. Детерминированная сортировка:
      declared-order ядра → owner-priority → sort вклада → tie-break по stable-ID
      (без «priority sorcery» Odoo)
5. Группировка навигации по job-to-be-done (secteur/секция, subsystem-driven)
```

### 5.2 Аддитивный merge с host-приоритетом (ADR-042)

Из асимметрии расширений 1С (U2: «добавлять в чужую подсистему можно, удалять нельзя» — золото):
вклад **встаёт в слот, но не удаляет и не переопределяет ядровые элементы** слота. Удаление/подмена
чужих пунктов запрещены (канон 03 §3). Порядок вкладов детерминирован (weight/ID), а не «как
повезло с загрузкой».

### 5.3 Бюджет композиции — ДВА измерения (центральный мета-урок U2)

1С — 15-летний натурный эксперимент нашей гипотезы: доказал, что жёсткие рамки **работают**
(парадигму навигации никто не испортил), НО рамку 1С поставила только на **СПОСОБ** (декларативно)
и не поставила на **ОБЪЁМ** → «каша 500-меню» утекла в измерение объёма. Наш constraint-contract
нормирует **оба**:

| Измерение | Правило | Enforcement |
|:---|:---|:---|
| **Способ** (словарь) | Только санкционированные блоки/архетипы; нет raw/canvas (§6) | Нет примитива + MCP-кит + lint |
| **Объём** (бюджет) | ≤7±2 разделов nav-группы · глубина ≤2 уровня · signal-strip ≤7 · dashboard ≤~25 виджетов · screen-slot cap · **запрет оконного/модального стекинга** | Ошибка манифест-linter на СБОРКЕ, не молчаливый дроп в рантайме |

> Числовые cap'ы — ориентир из индустрии (SAP ≤5 секций / 3–7 приложений / ≤25 на страницу;
> ServiceNow ≤7 side-nav; Salesforce ≤25 регионов). **Важно (верификация U1):** у SAP это
> governance-**рекомендации**, framework их НЕ enforce'ит. Наш linter enforce'ит то, что они лишь
> советуют — это усиление позиции. Финальные desktop-значения: нормативный дефолт — 05 §6.3,
> калибровка `[UNVERIFIED — закрывается SP-14]`.

### 5.4 Eligibility ≠ visibility

Двухслойная модель (U1, подтверждает 03 «декларация ≠ активация»): **манифест даёт право
(eligibility), host-политика (роль + layout + курирование) даёт попадание в оболочку
(visibility)**. В оболочку попадает **курируемый по роли/частоте/job срез**, а не всё, на что
модуль имеет право — прямой структурный ответ на «меню без конца» 1С при 50 модулях.

**Точная алгебра (сверка с 06 INV-AZ-4):** `visibility = eligibility ∩ PDP-allow ∩ persona ∩
budget`. Eligibility (манифест-декларация в валидный слот) и PDP-allow (право роли) —
**ортогональные оси**: модуль бывает eligible, но PDP-denied → не visible. Инвариант «фильтр не
расширяет право» = `visibility ⊆ eligibility` **И** `visibility ⊆ PDP-allow`; транзитивная цепочка
`eligibility ⊆ PDP-allow` из формулировки 06 INV-AZ-4 **неверна** (eligibility резолвится ДО PDP,
может быть шире PDP-allow) — реконсиляция формулировки инварианта → RV-8.

---

## 6. Контракт-ограничитель (несущий срез — «нельзя сделать кашу by construction»)

Главный тезис заказчика в машинно-проверяемой форме. Держим когерентность на **самых дешёвых
рубежах** (нет примитива нарушения + MCP-кит + lint), governance/ревью — только на остатке.

### 6.1 Двухуровневый словарь блоков (ADR-043)

«No raw canvas» = **не запрет, а отсутствие примитива** (SAPUI5 — container-grid S/M/L/XL;
Shopify — чужой DOM только в iframe; ни у кого нет absolute-позиционирования в чужом дереве):

- **Уровень 1 — структурные примитивы** (уже есть, 03 §4): `screen/field/section/table/action/rule`.
- **Уровень 2 — конечный словарь блоков** (canonизируем в Фазе 04): `list / record-form /
  detail-tab / action-bar / kpi-tile / chart / dashboard-grid / menu-entry` **+ блоки-носители
  owner-first инвариантов §7**: `signal-strip` (карточки `signal-card`) / `action-center` /
  `narrative` / `anomaly-card` / `empty-state` / `business-error` — композиционные обёртки над
  примитивами. Реестр **обязан перечислять КАЖДЫЙ enforce-носитель §7**: без них MCP-кит (§6.5) и
  Stage-A lint не могут выразить/проверить санкционированный owner-first экран (дыра, закрыта RV-5).

> **Архетип ≠ блок:** имена `list` / `record-form` встречаются И как экран-архетипы (§3.1 — шаблон
> целого экрана, корень навигации), И как блоки (единица контента внутри экрана). Это разные
> уровни ОДНОГО реестра; различаются неймспейсом (`archetype:list` vs `block:list`), чтобы «один
> source of truth» (§6.5) не двоился.

**Инвариант:** в словаре **НЕТ** блока `raw / canvas / html / custom-widget`. Отсутствие
примитива и есть «нельзя сделать кашу».

### 6.2 «Модуль потребляет intent-роль, не значение» (ADR-043; расширяет ADR-037)

Несущее правило когерентности (DTCG 2025.10; Salesforce styling hooks; Atlassian `token()`):
компонент потребляет **семантическое имя** (`primary/neutral/danger/success/warning/info` +
`surface/onSurface/border`), **НИКОГДА не hex/шрифт/px**.

- AXF-узел принимает intent-роль, а не `color/style/размер` — **прямого визуального пропа в схеме
  нет** (нет примитива нарушения).
- `density` — режим **оболочки**, не свойство модуля; spacing в px в AXF запрещён.
- Каталог intent-ролей — **версионируемый контракт** (lane, deprecation ≥2 major),
  **DTCG-совместимая форма** (semantic-имена + Resolver-контексты light/dark) — чтобы Flutter
  ThemeData-генерация и внешний токен-пайплайн были возможны в Фазе 05.
- **Значения токенов (hex/px/шрифт) — Фаза 05.** Здесь только форма контракта. Смена темы
  применяется ко всем модулям **без пересборки** (ответ на анти-1С «изменение = релиз конфигурации»).

### 6.3 Layout-правила встроены в блок, не в дисциплину

- `action-bar` несёт правило «**ровно один primary action**, остальные secondary/overflow»
  (Shopify title-bar governance).
- `kpi-tile` — размер в **grid-span, не px**; `dashboard-grid` — `colSpan/rowSpan`-брейкпоинты
  без x/y-координат.
- Проверяется contract-тестом (03 §2.4) и Stage-A (03 §6.2).

### 6.4 AXF-экран модуля не видит рендер-дерево оболочки

Функциональный эквивалент Shadow DOM Salesforce / iframe Shopify — **held by construction (нет
API), а не договорённость**. Composition engine делает слияние ядро+вклады; модуль отдаёт **только
декларации** в санкционированные регионы. Salesforce LWS (преемник Locker, дефолт Winter'23) —
эталон песочницы; наш эквивалент жёсткости — декларативность AXF + отсутствие ссылки на рендер-дерево.

### 6.5 AI-first DX: MCP-кит как несущий рубеж (ADR-047)

Наш зазор против всех платформ (у них npm+linter+docs, DX вокруг MCP не строит никто):
**собственный MCP-сервер** (часть `axioma_dev_sdk` / `axioma dev`) отдаёт агенту в Cursor/Claude
Code **РОВНО санкционированный кит**: словарь блоков + каталог виджетов `axioma_ui` + каталог
intent-ролей + каталог команд/слотов. Агент **физически получает только валидные блоки — вылезти
некуда**.

> **Сильнее линта:** линт ловит нарушение постфактум; MCP-кит не даёт его даже сформулировать.
> **Один source of truth:** MCP-кит и Stage-A lint строятся из ОДНОГО реестра словаря — нет
> расхождения «что MCP разрешил vs что lint запретил».

Это и есть золотая середина «жёсткие рамки × максимальная простота для разработчика»: разработчику
широко и удобно (AI-first, готовый кит, локальный редактор), но границы кита = границы
когерентности.

---

## 7. Owner-first UX-инварианты (машинно-проверяемые)

Из U3: P-6 и лестница AI-автономии Tier 0–3 переведены в **enforceable-инварианты — форму словаря
блоков и структуры AXF-узлов, а не рантайм-проверки**. Экран, нарушающий P-6, **физически
невыразим** в санкционированном словаре. Подтверждено эмпирической конвергенцией Ramp/Mercury/
Qonto/Looker к тем же паттернам.

| ID | Инвариант | Форма enforcement |
|:---|:---|:---|
| **INV-HOME-1** | Home = сигналы; меню НИКОГДА не первый экран; signal-strip ≤7 карточек | Валидация манифеста (ошибка, не рантайм-обрезка) |
| **INV-SIGNAL-2** | Каждая сигнальная карточка несёт value + comparison (target/prior/trend) | Карточка без comparison-биндинга не проходит AXF-валидацию |
| **INV-ACTION-3** | Action-center = приоритизированная очередь «что подтвердить/заблокировано/закрыть» | Тип блока action-center |
| **INV-REPORT-1** | Экран `report` обязан иметь слот `narrative` (что·почему·проверить) ВЫШЕ таблиц | AXF-узел отчёта без narrative не валиден |
| **INV-DRILL-1** | Drill строго aggregate→rows→source-document, односторонний | Drill = свойство биндинга к метрике семантического слоя, не виджета |
| **INV-ASK-1** | Command palette: Tier 0 (read/explain) — сразу; Tier 1 (create-draft) — без confirmation, но ограничен draft-состоянием (06 §6.3), это НЕ «read»; Tier 2/3 (write) → structured confirmation (Tier 3 — standing pre-auth + post-hoc review, 09 §3.1 — RV-9) | Команда несёт tier; палитра рендерит confirmation по tier ≥ 2; write только через command-bus |
| **INV-EMPTY-1** | Empty state = guided decision (connect/verify/processing/template), не «нет данных» | 4 типа с 3-полевым копирайтом |
| **INV-ASYNC-1** | Операция > порога имеет status + ETA + history; спиннер без ETA запрещён | Контрмера §3.7 анти-1С |
| **INV-ERROR-1** | Ошибка = business-error {message, next_step} (Δ04-1: `message` = locale-разрешённая строка ИЛИ `{code, params}`, рендер по uiLanguage — 07 §4.4); stack trace словарём не представим | Типизированный error-блок |

> **Нумерация INV-ID (RV-8):** суффиксы идентификаторов исторические (реестр U3) и **опаковые** —
> INV-SIGNAL-2 / INV-ACTION-3 не означают «второй/третий инвариант группы». ID стабильны и не
> перенумеровываются (на них ссылаются 05/06); сводный реестр инвариантов программы — 00 §3.4.

Anomaly-карточка — типизированный блок `{statement, driver_refs[], confidence,
suggested_action, source_entries[]}` (Δ04-1: `statement` locale-разрешаемо, как INV-ERROR-1),
стыкующий P-4 Explainability с UX; `suggested_action` =
ссылка на команду command-bus, не текст. Drill-способность и explainability — следствие
**семантического слоя** (report-engine как аналог LookML): определения метрик централизованы,
человеческий drill и MCP-tool ходят через один контракт.

---

## 8. Анти-1С: KEEP / KILL + мета-урок

**KEEP (правильно устроено в 1С — переносим):**

| Идея 1С | Как берём |
|:---|:---|
| **Подсистемы → авто-командный интерфейс** (объект декларирует принадлежность → host строит навигацию) | Ядро navigation-контракта: вклад декларирует секцию, composition engine раскладывает (§5) |
| **Функциональные опции** (декларативное скрытие функционала) | `capability`/`visibleWhen` как first-class атрибут узлов (§2.3, носитель — AXF-выражения) |
| **Автоформа по объекту** (семантические группы) | AXF-скаффолд из схемы (§3.3) |
| **Асимметрия расширений** (добавлять можно, удалять нельзя) | Аддитивный merge с host-приоритетом (§5.2) |
| Разработчик **не рисует меню/пиксели**, только декларирует | Подтверждает выбор 03 §3 натурным экспериментом |

**KILL (болячки 1С — устраняем by construction):**

| Боль 1С | Контрмера Axioma |
|:---|:---|
| «Меню без конца» (500 пунктов, §2.1) | Бюджет композиции + eligibility≠visibility + navigable:false (§5.3, §5.4) |
| «Форма на форме» / модальность | Один workspace-контекст + drill-down; запрет оконного стекинга (§1.2) |
| Coupling бизнес-логики в модуле формы (§4.2) | Форма без кода; actions → command-bus (§3.3) |
| Деградированный web-клиент (§4.5) | Единая Flutter-оболочка на 3 контура (§2) |
| Round-trip на каждое действие (§3.3) | Local-first клиент, sync в фоне (§2.2, D7) |

**Мета-урок (центральный, §5.3):** рамка обязана стоять на **способе И объёме**. 1С доказала, что
рамка только на способ недостаточна — каша утекает в объём. Наш constraint-contract нормирует и
словарь блоков (§6), и бюджет композиции (§5.3).

---

## 9. Ретро-дельты (правки предыдущих фаз)

Как ты и просил: research сначала → из него правим предыдущие фазы. Сводно (детали — в самих
файлах при внесении):

| # | Цель | Правка | Источник |
|:--|:---|:---|:---|
| D-04.1 | **03 §3** (extension points) | Каждый contribution-тип несёт **typed target-класс** (dashboardWidget не попадёт в nav) + опц. `requiresCapability`; registration-API 3 режима (Filament) | U1, U4 |
| D-04.2 | **03 §3** | Явно: «определение артефакта ≠ размещение» (Frappe); поле на чужой форме = `ext_field_def`-оверлей, усилить связь с ADR-017 | U1 |
| D-04.3 | **03 §4 (AXF)** | AXF-узел принимает **intent-роль, не color/style/px** (нет визуального пропа); `density` — режим оболочки; форма без бизнес-кода, actions→command-bus | U5, U2 |
| D-04.4 | **03 §5.3 / ADR-037** | +пункт запретов: **hardcoded visual value (color/font/spacing/size/border)** — только intent-роли (аналог SLDS Linter no-hardcoded-values-slds2) | U5 |
| D-04.5 | **03 §6.2** (Stage-A) | +линт `no-hardcoded-visual` (SARIF-отчёт) + валидаторы «блоки ⊆ словарь», «chrome-регионы ⊆ каталог» | U5 |
| D-04.6 | **03 §2.4** (contract kit) | +пункты: «AXF без visual literal», «action-bar ≤1 primary», «блоки ⊆ словарь»; MCP-кит и тесты из одного source of truth | U5 |
| D-04.7 | **02** (`axioma_ui`) | Роль `axioma_ui` = «bounded layout contract / app-shell»; каталог виджетов + токен-ролей принадлежит host'у, модулю только выбор виджета+intent-роль | U1, U5 |
| D-04.8 | **02** (`axioma_router`) | **intent-based** межмодульная навигация (Fiori semantic object+action), отделённая от внутриэкранного роутинга; +capability-gate фильтр в composition engine | U1, U4 |
| D-04.9 | **02** (contracts) | Грань **`ShellCapabilities`** = deployCaps ⊕ entitlementCaps; поле `requiredCapability` в `axioma_ui/slots`; двухфазный client bootstrap S0–S7 в `aifina_client/bootstrap` | U4 |
| D-04.10 | **00 MASTER** | Регистрация Фазы 04 в карте чтения §2.1 и статус-борде §8; новые решения (два реестра слотов, бюджет композиции — 2 измерения, два admin-яруса, multiOrg≠cloud) | все |

---

## 10. Проекты ADR (продолжение нумерации за 03 §10)

| ADR | Решение (одной строкой) | Основание |
|:---|:---|:---|
| **ADR-039 Shell Composition Model** | Композиция = host-owned declarative placement (VS Code/Fiori); запрет императивного plugin-owned (Obsidian) и структурного xpath-вклада (Odoo); slot-ID = semver-контракт; конфликт/переполнение = ошибка манифест-linter на сборке, не рантайм | §5.1; U1 |
| **ADR-040 Two Slot Registries** | Два ортогональных реестра: shell-slot-registry (host, сквозные зоны) vs screen-slot-registry (каждый экран сам); typed target-класс ⊆ реестр | §1.1; U1 |
| **ADR-041 Screen Archetype Vocabulary** | Конечный словарь экран-архетипов (list/record-form/dashboard-hub/report/wizard/detail-split); `navigable:false` по умолчанию для вторичных; вариативность параметрами AXF, не новым экраном | §3.1; U1 |
| **ADR-042 Navigation & Composition Budget** | Subsystem-driven секции (KEEP 1С) + **бюджет композиции на ДВА измерения** (словарь + объём: лимит разделов/глубины/виджетов, запрет оконного стекинга); аддитивный merge с host-приоритетом | §5.2–5.3; U2 |
| **ADR-043 Constraint-Contract & Block Vocabulary** | Двухуровневый словарь блоков (нет raw/canvas/html/custom-widget); «intent-роль, не значение»; каталог ролей DTCG-совместимый (значения → Фаза 05); AXF-экран не видит рендер-дерево оболочки | §6; U5 |
| **ADR-044 Owner-first Invariants as Vocabulary Shape** | 9 INV (HOME/SIGNAL/ACTION/REPORT/DRILL/ASK/EMPTY/ASYNC/ERROR) enforce'ятся формой словаря/AXF, не рантайм-валидацией; INV-ASK-1 связывает с [[ADR-010 AI Write Tiers]] (tier → confirmation-gate) | §7; U3 |
| **ADR-045 Shell Capability Contract** | `ShellCapabilities = f(DeployProfile) ⊕ entitlements` (две ортогональные оси); capability-gated регионы (hide, не disable); один build-артефакт; `requiresCapability` на contribution; два admin-яруса (instanceAdmin vs orgAdmin); multiOrg ≠ cloud. **Амендмент RV-8:** динамическое рантайм-состояние (`connected`/`syncBacklog`/`contentStaleness`) — отдельная реактивная грань `ShellRuntimeState`, не caps (§2.1) | §2.1, §2.3; U4 |
| **ADR-046 Client Startup Lifecycle** | Staged S0–S7 (стадии S4–S6 no-op по контуру) + двухфазный bootstrap (рама из кэша → гидрация, Linear); разработчик модуля не пишет startup-код | §2.2; U4 |
| **ADR-047 UI MCP Kit** | Собственный MCP-сервер отдаёт агенту РОВНО санкционированный UI-кит (словарь блоков + виджеты + intent-роли + команды); MCP-кит и Stage-A lint — из одного реестра словаря; сильнее линта (нарушение нельзя сформулировать) | §6.5; U5 |

**Амендменты существующих:** ADR-037 (+запрет hardcoded visual value §6.2/D-04.4); ADR-025
(+`requiresCapability`, typed target-класс в нормативную схему манифеста §4.2); ADR-017 (+усиление
связи «поле = оверлей, не ALTER» §4.3); ADR-015 (+привязка standalone-профиля к `ShellCapabilities`).

---

## 11. Обсуждение — развилки

### 11.1 Числовые бюджеты композиции: захардить cap или сделать конфигом продукта?
- **За хардкод-cap в linter:** гарантия «нельзя сделать кашу» тем сильнее, чем меньше исключений;
  SAP-урок — governance-рекомендации без enforce не работают.
- **За конфиг:** desktop-ERP плотнее mobile-SaaS; бухгалтер реально работает с бóльшим числом
  разделов, чем владелец.
- **Рекомендация:** cap захардить в linter как **потолок**, но с per-persona профилем плотности
  (owner ≤5, accountant ≤7±2) — потолок неснимаем, плотность калибруема. Значения нормированы
  05 §6.3 (нормативный дефолт); финальная калибровка — SP-14 (RV-8: указатель обновлён).

### 11.2 Визуальный конструктор форм (drag-drop) — сейчас закладывать формат или нет?
- Формат AXF уже спроектирован «на вырост» (A3 §5: opaque-ID, типизированные узлы, `editor`-неймспейс).
  Фаза 04 **ничего не ломает** для будущего конструктора.
- **Рекомендация:** конструктор — v2+ (03 §4.4), не в скоупе 04. Но AI-first путь (MCP-кит,
  §6.5) во многом **замещает** drag-drop: разработчик описывает форму в Cursor, агент собирает
  валидный AXF. Возможно, визуальный конструктор нужен только для конечного пользователя
  («добавить реквизит»), не для разработчика — решить в Фазе 05.

### 11.3 Density как режим оболочки vs выбор пользователя?
- **Рекомендация:** режим оболочки с предустановками (Фаза 05/D43 фиксирует **4**:
  comfortable/compact/dense/touch), выбор пользователя в рамках предустановок; модуль не влияет
  (§6.2). Детали — Фаза 05.

---

## 12. Провенанс

- **Research-база:** `research/U1_extensible_app_shells.md` (композиция оболочек, анти-Odoo/
  анти-org-spaghetti), `research/U2_1c_interface_dogfood.md` (KEEP/KILL 1С, мета-урок «способ+объём»),
  `research/U3_owner_first_ux.md` (9 INV, owner-first конвергенция), `research/U4_cross_deploy_shell.md`
  (ShellCapabilities, S0–S7, admin-инверсия), `research/U5_constraint_contract_design.md`
  (контракт-ограничитель, intent-роль-не-значение, MCP-кит). Все внешние факты верифицированы
  adversarial-проходом (секции «Верификация» в каждом файле); правки внесены (U2 — опровергнут и
  переформулирован факт про функциональные опции; U1 — уточнён enforcement-статус SAP).
- **Канон-грунт:** [[03_1C_Pain_Analysis (AiFina)]] (§2.1/4.2/4.5, P-6, Tier 0–3),
  `03_Developer_SDK_and_Module_Platform.md` §3–4, `02_Codebase_Architecture.md`, `research/A3_declarative_ui.md`,
  `research/R6_flutter_extensibility.md`.
- **Скоуп утверждён** пользователем: гибрид «A + контракт-ограничитель из B + схематичные карты;
  визуальный язык → Фаза 05». Уровень — SDK (`axioma_ui`).
- **Дата:** 2026-07-07. **Статус:** reviewed (RV-5 + RV-8 2026-07-07; stale «draft-for-review» снят PF-1).
- **Следующая фаза:** **05 — Design System** (визуальный язык: палитра, типографика, значения
  токенов, пиксельная компонентная библиотека, motion, темизация) — красится ПОСЛЕ фиксации
  экранов и словаря блоков, минимум переделки.

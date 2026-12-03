---
title: "U1 — Композиция расширяемой оболочки: как чужие системы дают 3-м лицам встраивать UI, не ломая shell"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, phase04, ui-shell, composition-engine, slots, extension-points, fiori, salesforce, dynamics, servicenow, odoo, frappe, filament, anti-1c]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U1_extensible_app_shells.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U1_extensible_app_shells.md"
archive_git_blob: 546ef476354ece44ebaffa9875add0e8b249a596
---

# U1. Расширяемая оболочка чужими руками: механика composition без каши

> Исследование Фазы 04 дизайн-программы Axioma (UI Shell & Extensible Interface). State of art на середину 2026.
> Контекст (канон, не дублировать): каталог из 9 extension points и философия «декларация ≠ активация» — Фаза 03 §3; формат AXF и 6 примитивов формы — Фаза 03 §4 + A3; трёхуровневая расширяемость и AOT-ограничения — R6; боли 1С («меню без конца», coupling UI/логики) — R4 + `03_1C_Pain_Analysis (AiFina)`. Здесь разбирается **runtime-host сторона**: как ядро публикует слоты, как вклады модулей сливаются в ОДНУ лаконичную оболочку, как не получить 1С-«меню без конца» при 50 модулях.
> Все внешние факты — с источниками (раздел в конце). Непроверенное помечено [UNVERIFIED].

## TL;DR — ключевые выводы

1. **Универсальный водораздел индустрии: декларативная host-owned композиция vs императивная plugin-owned.** VS Code, Fiori, Salesforce, Dynamics, ServiceNow, Frappe — все на первой стороне: расширение **декларирует capability в манифесте**, а host решает поверхность и порядок рендера; пользователь/админ может переопределить размещение постфактум. Obsidian и (частично) Odoo — на второй: плагин сам императивно выбирает, куда воткнуть UI (`getRightLeaf().setViewState()`, xpath в чужое дерево) → «каждый плагин изобретает своё размещение, UX не стандартизуется» [7][5]. **Axioma обязана быть на VS Code-стороне: contribution → host-mediated placement → user override.** Это и есть механизм «нельзя сделать кашу by construction».

2. **Везде двухслойная модель «eligibility (право) ≠ visibility (видимость)».** В Fiori: catalog/role даёт право на приложение, а page/section решает, что вынесено на лендинг [Fiori]. В ServiceNow: app-scope владеет артефактами, но page становится видимой навигацией только через experience-config, не «потому что запись существует» [ServiceNow]. Прямое подтверждение фазы-03-принципа «декларация в манифесте ≠ активация»: **манифест даёт право, host-политика (роль+layout+курирование) даёт видимость.** Для Axioma: contribution в манифесте = кандидат; попадание в оболочку = решение composition engine по политике.

3. **«Меню без конца» 1С — это следствие модели «навигация = зеркало метамодели». Все зрелые системы её явно запрещают** и заменяют «навигация = курируемое подмножество задач». Dynamics: «sitemap, зеркалящий метамодель вместо job-to-be-done, создаёт navigation overload» [Dynamics]. ServiceNow: side-nav — «выбранный список страниц, не автоматический sitemap», жёсткий cap **7 пунктов** [ServiceNow]. SAP даёт числовые бюджеты плотности (ниже). **Прямой ответ на боль 1С §2.1: оболочка Axioma рендерит не всё, на что модуль имеет право, а курируемый по роли и частоте срез.**

4. **Индустрия уже дала числовые бюджеты когерентности — их надо взять в constraint-contract Axioma напрямую.** SAP Fiori: **≤5 секций на страницу, 3–7 приложений на секцию, ≤25 приложений на страницу, ≤64 плитки классического home, <100 target mappings на каталог** [Fiori-governance]. Salesforce: **≤25 регионов на кастомный template** (структурный лимит самого template-компонента) — и **отдельный** лимит: если при переключении template в целевой регион смаппилось >25 компонентов, всё после 25-го молча дропается [Salesforce]. ServiceNow: **≤7 пунктов side-nav** [ServiceNow]. Важно (проверено adversarial): числа SAP — это **governance-рекомендации, не enforce'ятся фреймворком в рантайме** (SAP явно: «no strict technical cap»); Axioma усиливает их до реального linter-инварианта — это преимущество, а не копирование. Числа — защита и от cognitive overload, и от деградации перформанса (больше плиток = больше target mappings = медленнее загрузка) [Fiori-governance].

5. **Реестр слотов/регионов + детерминированный порядок + группировка — общий каркас у всех.** Salesforce: template определяет именованные регионы, LWC размещается только если `.js-meta.xml` объявил соответствующий `target` (`lightning__UtilityBar`, record-page, `lightning__AppPage`) — «placement model должна быть явной: page widget / utility tool / quick action / tab — разные каналы доставки, не взаимозаменяемые» [Salesforce]. Filament v4: `$navigationSort` (item) + `->navigationGroups([...])` (панель) + `NavigationBuilder` — порядок детерминирован, package-ресурсы несут свою nav-метадату, host решает discover/append/compose [Filament]. **Слот — типизированный именованный контракт с объявленным `target`, а не «место в дереве».**

6. **Анти-паттерн №1 индустрии — структурная связь через чужое дерево верстки (Odoo xpath).** Final view компилируется из base + всех inherited-слоёв; каждый `<xpath>` должен найти цель в родителе. Родитель меняется (реордер групп, переименование поля, другой модуль уже переписал view) → xpath молча промахивается или роняет весь view с hard-fail на upgrade [Odoo]. `position="replace"` затирает поля, добавленные другими модулями; правильный порядок достигается «priority sorcery» — неявной связью через числа приоритетов [Odoo]. Сами мейнтейнеры Odoo признают позиционные xpath «potentially dangerous». **API между модулями = недокументированная XML-структура, свободная меняться в минорах.** Это ровно то, что Фаза 03 запретила как «анти-Odoo»; U1 даёт доказательную базу.

7. **Анти-паттерн №2 — «org spaghetti» Salesforce: неограниченная комбинаторика вариантов.** Каша приходит не от Lightning, а от «каждое app×profile×record-type×form-factor получает свой page-variant, свой кастомный template и свой one-off LWC с пересекающейся ответственностью» [Salesforce]. Лечение (прямо переносимо): **малый набор page-архетипов**, композируемые LWC с явным target-intent вместо one-off-компонентов «exposed everywhere», минимум кастомных templates, **сознательный cap на комбинаторику назначений.** Правило: «кастомизируй поведение внутри стабильного архетипа, прежде чем плодить новый архетип».

8. **Слоты бывают двух семантических уровней — shell-slots (сквозные) и page-slots (локальные) — и их нельзя смешивать.** ServiceNow: «shell-слоты host сквозные концерны (header/search/utility panel/primary nav), page-layout host page-концерны, bindings носят состояние между ними — это главный guardrail когерентности, он мешает командам пихать app-wide контролы в случайные page-контейнеры» [ServiceNow]. Salesforce: utility bar = app-level cross-record, record-page target = контекст записи; дублировать одну capability в обоих — «частый путь к admin confusion» [Salesforce]. **Composition engine Axioma должен различать shell-slot-registry и screen-slot-registry как два разных реестра с разными правами вклада.**

9. **Метаданные-оверлей поверх канонической схемы (Frappe/Salesforce Dynamic Forms) — правильный способ дать 3-м лицам добавить поле/вкладку на чужую форму без правки ядра.** Frappe: кастомизация DocType (`Custom Field`, `Property Setter`, `Customize Form`) хранится как отдельные custom-объекты, «не модифицируя оригинальный DocType» [Frappe]. Это подтверждает ADR-017 Axioma (`ext` JSON + `ext_field_def`): вклад поля = запись-оверлей, не ALTER и не xpath. Frappe Workspace = чистый композиционный слой: `Card`/`Shortcut`/`Chart`/`Number Card` — блоки, причём Chart/Number Card только *встраивают* заранее определённый объект, а не определяют его в верстке [Frappe]. Разделение «определение артефакта ≠ его размещение» — прямо в composition engine.

---

## 1. SAP Fiori Launchpad — эталон курируемой навигации с числовыми бюджетами

### 1.1 Механика вклада

Иерархия **space → page → section → tile/link**. Space назначается ролью и появляется в навбаре; page — видимая рабочая поверхность; section группирует связанный контент; tile/link — точки входа в приложения [Fiori]. Приложения **не «пушат себя» в страницы в рантайме**: админ выносит eligible-приложения из каталогов на страницы; пользователь дотягивается до остальных авторизованных приложений через search / App Finder / All My Apps [Fiori].

Две поверхности контроля (ключевой паттерн):
- **Eligibility** — через catalog + role (полный объём прав).
- **Visibility** — через page + section (что вынесено на лендинг). «Page — лишь курируемое подмножество того, что даёт роль» [Fiori].

Вклад приложения = app descriptor (`manifest.json`) + назначение catalog/role, затем page ссылается на приложение плиткой/линком. Навигация *между* приложениями — **intent-based** (semantic object + action target mapping), не хардкод URL; внутри приложения — UI5-роутинг manifest.json (routes/patterns/targets) [Fiori]. Разделение обязательно: router-state приложения и shell-intent-resolution решают разные задачи.

Flexibility Services / UI Adaptation — «менять поставленные приложения, не форкая их»; extension points — предзаданные хуки, где кастомный UI/логика вставляются безопасно, upgrade-aware [Fiori]. То есть даже адаптация делается через санкционированные seam'ы, не через правку дерева.

### 1.2 Governance: числовые бюджеты (золото для constraint-contract)

SAP 2024–2025 официально «less is more» [Fiori-governance]:
- **≤5 секций на страницу**; **3–7 приложений на секцию**; **≤25 приложений на страницу**.
- Классический home: **≤64 плитки** (≈8 групп × 8).
- **<100 target mappings на каталог** — иначе деградация перформанса (больше плиток → больше mappings → медленнее PageSet-запросы и загрузка launchpad).
- Редкие приложения — **оставлять в App Finder / search**, не засорять home.
- Структура страницы = последовательность задач: сверху insight (KPI/overview), ниже action (manage/process). Entry-point-приложения («Manage Activities») вместо отдельных Create/Display-вариантов.
- Для тяжёлых ролей — режим «одна группа за раз» (tab-mode).

### 1.3 Проектное следствие для Фазы 04

- **Взять двухслойную модель eligibility/visibility в composition engine**: манифест модуля (Фаза 03) даёт eligibility; slot-registry + курирование по роли/частоте даёт visibility. Оболочка не рендерит всё, на что модуль имеет право.
- **Взять числовые бюджеты плотности в constraint-contract буквально** (адаптировав к desktop-плотности Axioma): лимит секций на экран-хаб, лимит пунктов в навигационной группе, deny-by-default при переполнении с деградацией в «App Finder-аналог» (глобальный поиск/каталог всех экранов).
- **Intent-based навигация между модулями**: экраны адресуются стабильным semantic-ID (уже принято: opaque stable ID, `axioma_router` владеет контрактом), не путём/деревом. Модуль объявляет «умею открыть intent `finance.invoice.view`», host резолвит — прямой аналог semantic object + action.
- **Insight→action порядок секций** — заложить как рекомендованный layout-паттерн дашборд-хабов (анти-1С: у 1С лендинг — свалка подсистем без иерархии задач).

---

## 2. Salesforce Lightning — регионы, targets, и урок «org spaghetti»

### 2.1 Механика вклада

- **Lightning pages строятся из templates**, template определяет **регионы**, куда можно дропнуть компонент. Кастомный template — **до 25 регионов**; порядок регионов важен при переключении template [Salesforce].
- **LWC не доступен везде автоматически** — экспонируется через `.js-meta.xml` → `targets`: `lightning__AppPage`, `lightning__RecordPage`, `lightning__HomePage`, `lightning__UtilityBar`, Experience/Flow/Email builder, quick actions, console, tab [Salesforce]. Для utility bar: `isExposed=true` + target `lightning__UtilityBar` + `targetConfigs` со свойствами, маппящимися на `@api`-поля класса.
- **Placement model явная**: page widget / utility tool / quick action / tab — «разные каналы доставки, не взаимозаменяемые extension points» [Salesforce].
- **Utility bar = app-level, cross-record** (таймеры, omnichannel, заметки, softphone); record-page target = контекст записи. Дублировать capability в обоих — «путь к admin confusion и избыточной конфигурации» [Salesforce].

### 2.2 Анти-паттерн «org spaghetti»

Каша приходит **не от Lightning**, а от **комбинаторного взрыва без governance-модели**: «каждое app / profile / record-type / team получает свой page-variant, свой template-exception и свой bespoke LWC с пересекающейся ответственностью» [Salesforce]. Усугубляется тем, что page-assignments различаются по app/profile/record-type/form-factor, а изменения страницы сохраняются пользователям сразу после активации → огромная конфигурационная поверхность.

Лечение (Salesforce own guidance):
- Стандартизовать **малый набор page-архетипов** (sales record, service console record, app home, utility toolkit).
- Композируемые LWC с ясным target-intent вместо one-off-компонентов «exposed everywhere».
- Минимум кастомных templates (они тащат region/form-factor/runtime-оговорки).
- **Сознательно ограничить комбинаторику назначений** (не плодить app/profile/record-type-комбинации без измеримой UX/compliance-нужды).
- Правило: «кастомизируй поведение внутри стабильного архетипа, прежде чем плодить новый архетип».

Дополнительная ловушка перформанса/хрупкости: при переключении template, если целевой регион маппит >25 компонентов, **компоненты после 25-го молча дропаются** и требуют ручного повторного добавления [Salesforce]. Молчаливая потеря вклада при реструктуризации — тот же класс, что Odoo `replace` и 1С `&Вместо`.

### 2.3 Проектное следствие для Фазы 04

- **Типизированный `target` у каждого вклада — обязателен.** В Axioma slot-registry: каждый contribution-тип (screen / dashboardWidget / screen-slot / command / field) декларирует, в какой класс поверхностей он вообще может попасть. Виджет дашборда физически не может оказаться в навигации — как LWC без нужного target не появляется в App Builder.
- **Малый набор экран-архетипов** — это и есть «конечный санкционированный словарь блоков» Фазы 04. Инвентарь экранов (list / record-form / dashboard-hub / report / wizard) = аналог page-архетипов Salesforce. Сторонний разработчик выбирает архетип, не рисует template.
- **Cap на комбинаторику как инвариант**: не плодить per-role/per-tenant варианты экранов сверх бюджета; вариативность — через параметры/правила поверх архетипа (AXF rules), не через новый экран.
- **Никакой молчаливой потери вклада**: при переполнении слота или конфликте — явная ошибка/деградация на этапе сборки-манифеста (linter), не молчаливый дроп в рантайме. Это усиление анти-1С-инварианта «конфликт виден при установке, а не после обновления».

---

## 3. Microsoft Dynamics 365 model-driven / Power Apps — sitemap как UX-архитектура, а не упаковка

### 3.1 Механика вклада

Навигация = иерархия **app → area → group → page/table**. Sitemap — первичная рантайм-поверхность навигации; side-navigator — главный путь по текущей work-area [Dynamics]. В app designer можно добавить в sitemap: Dataverse-таблицы, дашборды, кастомные страницы, web-resources, nav-links. Формы и views — метаданные, **выбираются контекстно после входа в таблицу**, а не промотятся в top-level навигацию. Area-switcher показывается только если areas >1 — «areas должны представлять реальные work-domains, а не произвольные партиции» [Dynamics].

### 3.2 Анти-паттерн «bloated sitemap»

«Sitemap, зеркалящий всю метамодель вместо user-jobs, создаёт navigation overload» — каждая лишняя area/group/page конкурирует за внимание ровно там, где пользователь ориентируется [Dynamics]. Плюс рантайм уже даёт Recent / Pinned / collapsible groups / app-switch / area-switch — несколько механизмов навигации *до* того, как ты добавил десятки sitemap-пунктов. Перегрузил — «пользователь тратит больше времени на выбор куда кликнуть, чем на работу».

Здоровая IA:
- Несколько work-area, в каждой малое число групп, в группе — только страницы, куда надо *намеренно* переходить.
- Views/forms делают больше работы, чем sitemap: список даёт sort/filter/search/paging/charts/export; форма даёт tabs/related/commands после входа. «Один nav-узел на таблицу/семейство задач» масштабируется лучше, чем «узел на каждый view/form/концепт».
- **Один app на персону/workflow** вместо мега-app на весь ландшафт.
- Высокочастотные назначения — в sitemap; низкочастотные — через search / Recent / Pinned / related-tabs / deep-links внутри форм.
- Группировать по user-task, не по техническому владению/категории метамодели.

«Smell: если sitemap большой, потому что ты пытаешься вынести полноту метамодели / security-срезы / админ-edge-cases прямо в навигацию — архитектура неверна» [Dynamics]. Здоровье = тонкий sitemap + мнениевые views + фокусные формы + role-aware visibility + сегментация app по job-to-be-done.

### 3.3 Проектное следствие для Фазы 04

- **Прямой ответ на боль 1С «меню без конца» (R4 §2.1):** это dogma composition engine — навигация группируется по job-to-be-done, не по модулям/сущностям. Модуль, регистрирующий 30 экранов, **не** получает 30 пунктов меню: он получает 1–2 entry-point-узла, остальное — через глобальный поиск экранов, related-навигацию из форм и deep-links.
- **Views/forms несут навигацию внутри себя** — вход в сущность → список → форма с related-tabs. Composition engine поощряет related-навигацию (переход из карточки), разгружая корневое меню. Это заложить как first-class паттерн screen-slot «related».
- **Per-persona shell-профили**: как «один app на персону», оболочка Axioma собирает разный курируемый срез по роли (кассир AiResto ≠ бухгалтер AiFina) из одного каталога contribution'ов — не отдельные сборки, а разные visibility-политики над общим eligibility.
- **Recent/Pinned/search как разгрузка меню** — заложить в shell как штатные механизмы: тогда «длинный хвост» экранов не обязан жить в дереве навигации.

---

## 4. ServiceNow UI Builder / Now Experience — app-shell как контракт верстки, slot'ы двух уровней

### 4.1 Механика вклада

- **Page = поверхность композиции**: components рендерят UI, data resources тянут/трансформируют данные (Glide/GraphQL/REST/client-state/composites), bindings связывают данные со свойствами компонентов, URL-контекстом, другими компонентами, client-state [ServiceNow]. Одна страница делается динамической без клонирования per-record/per-table.
- **App-shell — обязательная обёртка** вокруг experience: определяет workspace/portal-фрейм (header/footer/search/menus/routing). Шеллы: Workspace, Breadcrumb, Header, Portal, UXR Base Experience [ServiceNow].
- **Slot'ы двух уровней**: shell-slots host сквозные концерны (experience header, breadcrumbs, primary nav; **Utility Panel** — компонент введён в Workspace App Shell 28.0.7, авг. 2025, а полноценно конфигурируемый через UI Builder **Utility Panel slot** в Breadcrumb AppShell появился в 29.1.1, март 2026 [проверено, см. Верификацию]), page-layouts host page-концерны, bindings носят состояние между ними [ServiceNow]. «Shell-слоты — cross-page, page-layouts — page-concerns; это разделение мешает пихать app-wide контролы в случайные page-контейнеры — главный guardrail когерентности».
- **App Engine**: приложение может контрибьютить UI Builder experiences и pages, но **page становится видимой навигацией только через experience-config, не потому что запись существует** [ServiceNow]. Цепочка: app-scope владеет UX-артефактами → experience выбирает shell → pages принадлежат experience → навигация экспонирует **курируемое подмножество** страниц. Workspace side-nav конфигурируется явно (url/icon/label/group) и **capped на 7 страниц**.

### 4.2 Guardrails 2025 (прямо переносимы)

- Один shell на цель experience; не мешать навигационные метафоры в одном experience.
- Глобальные концерны — в shell; page-концерны — в layouts/local-компонентах.
- Предпочитать inherited/shared data resources локальным дубликатам; не распылять fetch-логику по многим компонентам.
- **Курировать навигацию сознательно; не экспонировать каждую страницу** — «side-nav это выбранный список страниц, не автоматический sitemap».
- Новые shell-extension-точки (Utility Panel) — санкционированные seam'ы вместо DOM-workaround'ов.

Архитекторская линза (совпадает с целью Axioma): «ServiceNow — это **constrained frontend platform**: app-shells = bounded layout contracts, data resources = declarative data-access, bindings = state-wiring, experience settings = navigation registry» [ServiceNow].

### 4.3 Проектное следствие для Фазы 04

- **Два реестра слотов, не один**: `shell-slot-registry` (глобальная хромота: топбар, глобальный поиск, user-menu, utility-panel, primary-nav) и `screen-slot-registry` (вкладки/секции/related внутри конкретного ядрового экрана). Разные права вклада, разная политика. Прямо снимает риск «app-wide контрол в случайном контейнере».
- **`axioma_ui` app-shell = «bounded layout contract»** — это и есть материализация тезиса заказчика «жёсткие рамки как механизм расширяемости». Host владеет хромотой; модуль вкладывается только в объявленные slot'ы.
- **navigation registry = курируемое подмножество**: composition engine ведёт реестр «какие contribution'ы попадают в навигацию по этой роли», а не «все зарегистрированные». Cap на пункты (по образцу 7 у ServiceNow / бюджетов SAP).
- **Data resources → command-bus/read-model Axioma**: вклад экрана не тащит свою fetch-логику в верстку; данные приходят через объявленные binding'и к read-моделям (единый read-path, зеркало единого write-path через command-bus из Фазы 03). Заложить «shared read-resource» как рекомендованный паттерн против дублирования запросов в каждом виджете.

---

## 5. Odoo — правильная идея (навигация как данные), фатальная реализация (xpath в чужое дерево)

### 5.1 Механика вклада

Цепочка **Menu → Action → View** как записи БД (правильно, метаданные-центрично). Расширение чужого экрана — через `inherit_id` + `<xpath expr=... position=inside|after|before|replace>`: final view компилируется из base + всех inherited-слоёв, каждый xpath должен найти цель в родительском arch [Odoo].

### 5.2 Почему это анти-паттерн (доказательная база для «анти-Odoo» Фазы 03)

- **Структурная связь**: xpath, зависящий от иерархии/позиции (`//form/sheet/group[1]/group[2]/field[3]`), ломается при реордере групп, добавлении page, оборачивании элементов.
- **Attribute drift**: xpath по `@name`/`@id`/CSS-классу ломается при переименовании/удалении поля.
- **Слои множественного наследования**: другие модули уже переписали тот же base-view — «реальный родитель» уже трансформирован, твой xpath молча промахивается или коллизится.
- **`position="replace"` затирает** поля, добавленные другими модулями.
- **«Priority sorcery»**: правильный порядок достигается подкруткой числовых priority — ещё одна неявная связь между модулями.
- **Hard-fail на upgrade**: не найденный xpath роняет весь view (иногда весь модуль) → блокирует деплой. Каждый upgrade ядра/модуля = ручной аудит всех inherited-views.
- Сами мейнтейнеры Odoo признают позиционные xpath «potentially dangerous». **API между модулями = недокументированная XML-структура, свободная меняться в минорах** [Odoo].

Аналогия (из источника): «views — это unversioned JSON schemas, которые все патчат по позиции; без контрактов и линтинга upgrade гарантированно болезненный» [Odoo].

### 5.3 Проектное следствие для Фазы 04

- **Подтверждение запрета Фазы 03 с доказательствами.** Axioma: никакого xpath / рисования в чужом дереве. Расширение чужого экрана — **только через именованные типизированные слоты**, которые ядровый экран *сам публикует* (`screen.publishSlot('finance.invoice.sidebar')`). Модуль вкладывается в slot-ID, не в позицию.
- **Slot-ID = стабильный контракт**, версионируется semver; удаление/переименование слота — breaking change, ловится capability-negotiation при установке, а не hard-fail в рантайме. Инвертирует Odoo: у нас «родитель» публикует конечный набор точек, «дети» не знают его верстку.
- **Детерминированный порядок без «priority sorcery»**: вклады в слот сортируются по объявленному host-политикой ключу (declared order + owner-priority ядра), не по угадыванию чисел модулями. Конфликт двух вкладов на эксклюзивный слот → явная ошибка сборки.
- **Menu→Action→View как данные — берём** (это правильная часть Odoo и совпадает с AXF): навигация и экраны — записи/декларации, не код. Ломкую часть (xpath-наследование) заменяем slot-семантикой.

---

## 6. Frappe / ERPNext — Workspace как чистый композиционный слой + метаданные-оверлей

### 6.1 Механика вклада

- **Навигация**: у каждого модуля — свой standard **Workspace** (лендинг модуля в Desk). Модуль добавляет навигацию, шипя Workspace(ы), помечая `Is Standard`, и назначая их в sidebar-группировки через отдельный DocType **Workspace Sidebar** — «не добавляя пункты меню напрямую в DocType» [Frappe].
- **Workspace = композиция из блоков**: `Card` (группа ссылок), `Shortcut` (прямой переход к DocType/Report/Page + фильтры + pill со счётчиком), `Chart`, `Number Card`, `Quick List`, `Heading`, `Text`, `Spacer`, `Onboarding` [Frappe].
- **Ключевое разделение**: Chart-блок только *встраивает* существующий Dashboard Chart, Number Card-блок — существующий Number Card. «Workspace — слой композиции, а не место, где эти объекты определяются с нуля»: сначала создаёшь Dashboard Chart / Number Card, потом добавляешь в layout [Frappe].
- **Кастомизация DocType отделена от схемы**: `Custom Field`, `Property Setter`, `Customize Form`, `Client/Server Script` — хранятся как отдельные custom-объекты, **не модифицируя оригинальный DocType** [Frappe]. Links/Actions внутри формы — тоже метаданные-расширения (DocType Link / DocType Action с флагом custom).

### 6.2 Проектное следствие для Фазы 04

- **«Определение артефакта ≠ его размещение» — в ядро composition engine.** Dashboard-виджет/отчёт определяется как самостоятельный артефакт (extension point из Фазы 03), а хаб/дашборд лишь *ссылается* на него блоком. Это и есть чистый слот: слот несёт ссылку, не определение. Снимает соблазн «нарисовать виджет прямо в верстке хаба».
- **Метаданные-оверлей = подтверждение ADR-017**: вклад поля/вкладки на чужую форму = запись-оверлей (`ext_field_def` / `ext` JSON), хранится отдельно, не ALTER ядра и не патч кода. Frappe — живое продакшн-доказательство, что оверлейная модель масштабируется на ERP.
- **Standard Workspace per module → «entry-point-хаб модуля»**: модуль публикует один лендинг-хаб (курируемый), а не рассыпает пункты. Совпадает с Dynamics «один nav-узел на семейство задач» и прямо бьёт по «меню без конца».
- **Shortcut с фильтром+счётчиком** — хороший UX-примитив для инвентаря экранов Axioma (быстрый переход в предотфильтрованный список с бейджем). Взять в словарь навигационных блоков.

---

## 7. Filament v4 — современный «конструктор админок» как референс registration-API

### 7.1 Механика вклада

- Resources/pages **авто-регистрируются** в навигацию; каждый переопределяет `$navigationLabel/$navigationIcon/$navigationSort/$navigationGroup/$navigationParentItem` [Filament].
- **Детерминированный порядок**: items сортируются по возрастанию `$navigationSort` (иначе алфавит); порядок групп — панельно через `->navigationGroups(['Shop','Blog','Settings'])` или объектами `NavigationGroup::make()` (иконки, collapsed-state); `$navigationGroup` может быть `UnitEnum` — порядок enum-кейсов задаёт порядок групп [Filament].
- **Registration-API host-уровня**: `->navigationItems([...])` (аддитивные линки), `->navigation(fn(NavigationBuilder $b)=>...)` (полный контроль дерева, заменяет авто-навигацию), `->widgets([...])`, `->plugin(...)`. Package-ресурсы **несут свою nav-метадату** и подмешиваются spread'ом: `...PackageResource::getNavigationItems()` [Filament].
- Скрыть nav-запись, не трогая роут: `$shouldRegisterNavigation = false`. Плагин цепляется к панели через `->plugin(FilamentNavigation::make())`, кастомизирует свою nav-метадату методами `navigationGroup()/navigationSort()/navigationIcon()` [Filament].

Паттерн-вывод источника: «package-ресурсы инкапсулируют свою nav-конфигурацию; host-панель решает — авто-discover, добавить через plugin, append custom `NavigationItem::make()`, или полностью скомпоновать дерево `NavigationBuilder`. Это держит package-навигацию декларативной и panel-aware, вместо хардкода мутаций sidebar» [Filament].

### 7.2 Проектное следствие для Фазы 04

- **Чистая целевая форма registration-API для Axioma**: модуль объявляет nav-метадату у своих screen-contribution'ов (label/icon/sort/group/parent), host (composition engine) решает режим включения. Взять три режима: **auto-discover** (по манифесту, gated по роли/лицензии), **append** (явный доп.линк), **full-compose** (host полностью задаёт дерево для куренного shell-профиля).
- **Группы как типизированный enum + декларируемый порядок групп на host-стороне** — детерминизм без «priority sorcery» Odoo. Порядок вклада в группе — по `sort` + tie-break по stable-ID, не по гонке регистрации.
- **`shouldRegisterNavigation=false` (роут есть, пункта нет)** — важный примитив: «длинный хвост» экранов доступен по deep-link/поиску, но не засоряет дерево. Заложить в инвентарь экранов флаг `navigable: false` по умолчанию для вторичных экранов → структурная защита от «меню без конца».
- **Package несёт метадату, host владеет размещением** — ровно VS Code-модель (§8), Filament подтверждает её жизнеспособность в PHP/Laravel-экосистеме (близкой к CoreX/Flex).

---

## 8. Obsidian vs VS Code — водораздел «императивное размещение» vs «декларативный contribution» (UX-слой)

> Contribution points как каталог — покрыто A3 §4.1; здесь добираем именно **UX-размещение** и урок водораздела.

- **VS Code — декларативно, host-owned**: автор контрибьютит `viewsContainers` (Activity Bar / Panel) и `views` (в built-in контейнеры типа Explorer/SCM/Debug или в свой) через `package.json`; **workbench решает рендер**, пользователь потом может перетащить контейнер/view в Panel/Secondary Sidebar [7]. «Extension предлагает начальный контейнер, workbench остаётся авторитетом финального размещения». UX-guidance даже запрещает использовать Activity Bar merely как launcher вебвью — «host ждёт стабильные навигационные контейнеры, не произвольные кнопки» [7].
- **Obsidian — императивно, plugin-owned**: `registerView` лишь регистрирует тип view; фактическое открытие — императивно кодом плагина через `workspace` (`getRightLeaf(false).setViewState(...)`, `revealLeaf(...)`); `addRibbonIcon` — скорее launcher, чем декларативный контейнер [7]. «Гибко, но легче злоупотребить: каждый плагин изобретает своё placement-поведение, UX менее стандартизован».

Design takeaway источника (дословно применимо к Axioma): «**declare capability, let the host choose surface, let the user override placement** — VS Code хорошо ложится в этот паттерн; Obsidian тяготеет к command+ribbon+manual-leaf оркестрации» [7].

### Проектное следствие для Фазы 04

- **Axioma = VS Code-модель, категорически не Obsidian.** Вклад = декларация capability + желаемый target/slot; **host (composition engine) владеет поверхностью и порядком**; пользователь/админ может переопределить размещение в рамках разрешённого (закреплять/скрывать/сортировать — но не «нарисовать где угодно»). Это операционализация тезиса заказчика: свобода разработчика = богатый словарь capability + удобный DX, но **не** свобода выбирать координаты в чужом дереве.
- **Стабильные навигационные контейнеры, не launcher'ы**: пункт навигации Axioma = вход в экран-архетип с состоянием, не «кнопка, открывающая вебвью». Запрет «Activity-Bar-как-launcher» — прямой guardrail против превращения shell в свалку кнопок.

---

## 9. Best practices композиции (свод по всем системам)

| Практика | Кто подтверждает | Механизм |
|:---|:---|:---|
| **Реестр слотов/регионов с типизированным `target`** | Salesforce (LWC targets), ServiceNow (shell/page slots), Filament (nav groups), VS Code (viewsContainers) | Вклад объявляет класс поверхности; вне класса — невозможен физически |
| **Декларация ≠ активация; eligibility ≠ visibility** | Fiori (catalog/role vs page), ServiceNow (scope vs experience-config), Filament (`shouldRegisterNavigation`) | Манифест даёт право; host-политика даёт видимость |
| **Детерминированный порядок без гонки** | Filament (`$navigationSort` + group-enum), Fiori (секции по задачам) | Sort-ключ + tie-break по stable-ID; порядок групп — на host-стороне |
| **Группировка по job-to-be-done, не по метамодели** | Dynamics (sitemap), Fiori (insight→action) | Навигация = курируемые задачи, не зеркало сущностей |
| **Два уровня слотов: shell (сквозной) vs screen (локальный)** | ServiceNow (shell-slot vs page-layout), Salesforce (utility bar vs record-page) | Разные реестры, разные права вклада |
| **Определение артефакта ≠ размещение** | Frappe (Chart/Number Card встраиваются, не определяются в верстке) | Слот несёт ссылку на артефакт, не его определение |
| **Метаданные-оверлей поверх канонической схемы** | Frappe (Custom Field/Property Setter), Salesforce Dynamic Forms | Вклад поля/вкладки = запись-оверлей, не ALTER/патч |
| **Permission/role-gating + per-persona shell** | Fiori (роль→space), Dynamics (app на персону), ServiceNow (nav по роли) | Один каталог вкладов → разные visibility-срезы по роли |
| **Числовые бюджеты плотности (deny-by-default при переполнении)** | SAP (≤5 секций/3–7/≤25/<100 mappings), ServiceNow (≤7 nav), Salesforce (≤25 регионов) | Лимиты в linter/constraint-contract, разгрузка в search/App-Finder |
| **Разгрузка «длинного хвоста» в search/Recent/Pinned/deep-link** | Fiori (App Finder), Dynamics (Recent/Pinned), Filament (`navigable:false`) | Не всё живёт в дереве меню |
| **Intent/semantic-адресация между модулями, не путь/дерево** | Fiori (semantic object+action), Axioma `axioma_router` | Стабильный intent-ID, host резолвит |

## 10. Анти-паттерны, реально приведшие к каше (с источниками)

| Анти-паттерн | Система | Механизм провала | Источник |
|:---|:---|:---|:---|
| **xpath-наследование в чужое дерево верстки** | Odoo | Структурная/attribute связь; молчаливый промах при трансформации родителя; `replace` затирает чужие поля; hard-fail всего view на upgrade; «priority sorcery» | [Odoo] |
| **«org spaghetti»: комбинаторный взрыв page-variant × profile × record-type** | Salesforce | Огромная конфигурационная поверхность; one-off LWC «exposed everywhere» с пересекающейся ответственностью | [Salesforce] |
| **Молчаливая потеря вклада при реструктуризации** | Salesforce (>25 компонентов на регион при смене template — дроп после 25-го); 1С (`&Вместо` теряет вендор-фиксы) | Вклад исчезает без ошибки | [Salesforce], R4 |
| **«Bloated sitemap»: навигация = зеркало метамодели** | Dynamics / 1С («меню без конца») | Каждый artifact в top-nav; overload там, где ориентируется пользователь | [Dynamics], R4 §2.1 |
| **Смешение навигационных метафор / app-wide контролы в случайных page-контейнерах** | ServiceNow (предупреждение), общий | Потеря когерентности хромоты | [ServiceNow] |
| **Императивное plugin-owned размещение** | Obsidian | Каждый плагин изобретает своё placement → нестандартизованный UX | [7] |
| **Экспонировать каждую страницу «потому что она существует»** | ServiceNow (запрещает), 1С (подсистемы не отключить) | Auto-sitemap вместо курирования | [ServiceNow], R4 |

## 11. Проектные принципы composition engine Фазы 04 Axioma (синтез)

1. **Модель = VS Code / Fiori / ServiceNow (декларативная host-owned), не Obsidian/Odoo.** Вклад декларирует capability + желаемый slot/target; **host владеет рендером, поверхностью, порядком**; пользователь переопределяет размещение только в рамках разрешённого. Это техническая реализация тезиса заказчика «жёсткие рамки = механизм расширяемости».

2. **Два реестра слотов.** `shell-slot-registry` (глобальная хромота `axioma_ui`: primary-nav, глобальный поиск, user-menu, utility-panel/side-panel, command-palette) и `screen-slot-registry` (именованные слоты, которые *каждый ядровый экран сам публикует*: header-actions, sidebar, tabs, sections, related, footer-summary). Разные права вклада, разные политики, разные бюджеты. Слот = типизированный именованный контракт со стабильным opaque-ID и объявленным классом `target`.

3. **Ядровый экран публикует конечный набор слотов, вкладчик не знает его верстку.** Инверсия Odoo: `screen.publishSlot(id, cardinality, allowedContribTypes, order-policy)`. Вклад адресует slot-ID, не позицию/xpath. Удаление/переименование слота = semver-breaking, ловится при установке (capability-negotiation), не hard-fail в рантайме.

4. **Eligibility (манифест) ≠ visibility (composition).** Манифест модуля (Фаза 03) объявляет кандидатов. Composition engine прогоняет их через политику: role/permission-gating → deny-by-default → бюджет плотности → детерминированная сортировка → группировка по job-to-be-done. В оболочку попадает **курируемый срез**, не всё, на что модуль имеет право. Прямой ответ на «меню без конца» 1С.

5. **Слияние вкладов в ОДНУ лаконичную оболочку — алгоритм:**
   (а) собрать все eligible-вклады по slot-ID из активных манифестов;
   (б) отфильтровать по роли/лицензии/контуру деплоя (deny-by-default);
   (в) применить бюджет плотности слота — при переполнении вторичное уходит в overflow-поверхность (глобальный каталог экранов / «показать все» / search), не в дерево;
   (г) детерминированная сортировка: `declared-order` ядра → `owner-priority` → `sort` вклада → tie-break по stable-ID (никакой «priority sorcery»);
   (д) группировка навигации по job-архетипам (типизированный enum групп, порядок групп — host-side);
   (е) конфликт на эксклюзивный слот или превышение hard-cap → **явная ошибка манифест-linter'а на сборке**, не молчаливый дроп.

6. **Числовые бюджеты когерентности в constraint-contract (адаптировать под desktop-плотность):**
   - навигация: cap пунктов в группе (ориентир ServiceNow ≤7 / SAP 3–7 на секцию), cap групп верхнего уровня;
   - экран-хаб/дашборд: cap секций (ориентир SAP ≤5), cap виджетов на хаб (ориентир ≤25 на страницу);
   - screen-slot: объявленная cardinality (0..1 эксклюзивный / 0..N с cap);
   - при превышении — deny-by-default + деградация в overflow/search, **никогда** молчаливый дроп (урок Salesforce >25).

7. **Инвентарь экранов = конечный словарь экран-архетипов** (list / record-form / dashboard-hub / report / wizard / detail-split). Сторонний разработчик выбирает архетип и заполняет его слоты через AXF, **не рисует template** (аналог Salesforce page-архетипов + Fiori page-типов). `navigable:false` по умолчанию для вторичных экранов — они доступны по deep-link/related/search, не в дереве. Вариативность per-role/per-tenant — параметрами/правилами поверх архетипа, не новым экраном (анти-«org spaghetti»).

8. **Определение артефакта ≠ размещение (Frappe-инвариант).** Dashboard-виджет, отчёт, поле — самостоятельные extension-артефакты (Фаза 03); хаб/форма лишь *ссылаются* на них через слот. Поле на чужой форме = метаданные-оверлей (ADR-017 `ext_field_def`/`ext`), не ALTER, не xpath, не патч кода.

9. **Per-persona shell-профили над одним каталогом.** Кассир AiResto, официант, бухгалтер AiFina, аудитор — разные visibility-срезы (курирование) над общим eligibility-каталогом contribution'ов. Не отдельные сборки — разные политики composition engine. Аналог «один app на персону» Dynamics + role→space Fiori.

10. **Стабильные навигационные контейнеры, не launcher'ы; intent-адресация между модулями.** Пункт навигации = вход в экран-архетип с состоянием (VS Code-guidance). Переходы между модулями — по semantic intent-ID через `axioma_router` (Fiori intent-based), не по пути/дереву. Разгрузка «длинного хвоста» — штатные search/Recent/Pinned/related, а не рост меню.

11. **Anti-1С инвариант композиции (сводно).** Оболочка Axioma структурно не может стать «меню без конца», потому что: (а) навигация — курируемое подмножество по job-to-be-done, не зеркало модулей; (б) бюджеты плотности с deny-by-default в linter; (в) вторичные экраны `navigable:false`; (г) вклад через публикуемые слоты, не через дерево → нет «серого патчинга» и молчаливой потери; (д) конфликт виден на сборке манифеста, не после обновления (усиление анти-`&Вместо` из R4).

---

## Источники

- **[Fiori]** SAP Fiori Launchpad spaces/pages/sections, app contribution, intent-based navigation, manifest routing, Flexibility/UI Adaptation — https://sapui5.hana.ondemand.com/sdk/docs/topics/516e477e7e0b4e188b19a406e7528c1e.html ; https://www.sap.com/design-system/fiori-design-web/v1-84/foundations/integration-and-services/sap-fiori-launchpad/sap-fiori-launchpad-spaces
- **[Fiori-governance]** Числовые бюджеты плотности, App Finder, catalog target-mappings, «less is more» — https://help.sap.com/docs/SAP_S4HANA_CLOUD/4fc8d03390c342da8a60f8ee387bca1a/3885563c3c054af3a68220029e5a8fc3.html ; https://help.sap.com/docs/ABAP_PLATFORM/a7b390faab1140c087b8926571e942b7/6982f5356806416c83b34131cf3d4a3f.html ; https://userapps.support.sap.com/sap/support/knowledge/en/3260681
- **[Salesforce]** Lightning App Builder regions, LWC targets, utility bar, «org spaghetti», 25-регионов/25-компонентов лимиты — https://help.salesforce.com/s/articleView?id=platform.lightning_app_builder_considerations.htm ; https://developer.salesforce.com/docs/platform/lwc/guide/use.html ; https://developer.salesforce.com/docs/platform/lwc/guide/use-config-for-utility-bar.html
- **[Dynamics]** Model-driven sitemap / app / area / group, «bloated sitemap» antipattern, job-to-be-done IA — https://learn.microsoft.com/en-us/power-apps/maker/model-driven-apps/create-site-map-app
- **[ServiceNow]** UI Builder / Now Experience: app-shells, shell/page slots, data resources, experience-config navigation registry, side-nav cap 7, Utility Panel slot — https://www.servicenow.com/docs/r/application-development/ui-builder/app-shells-uibuilder.html ; https://www.servicenow.com/docs/r/application-development/ui-builder/data-resources.html ; https://www.servicenow.com/docs/r/store-release-notes/store-rn-plat-ui-workspace-app-shell.html
- **[Odoo]** Хрупкость xpath view-inheritance 17/18, replace/priority/upgrade hard-fail, «views как unversioned JSON schemas» — https://deploymonkey.com/blog/odoo-view-not-found-after-upgrade-fix ; https://odoo-master.readthedocs.io/en/master/reference/views.html
- **[Frappe]** Workspace blocks (Card/Shortcut/Chart/Number Card), Workspace Sidebar, Customize Form / Custom Field / Property Setter оверлей — https://docs.frappe.io/framework/user/en/desk/workspace/blocks ; https://prilk.frappe.cloud/docs/frappe-framework/workspaces
- **[Filament]** v4 navigation overview: `$navigationSort`/`navigationGroups`/`NavigationBuilder`/`navigationItems`, package nav-метадата, `shouldRegisterNavigation`, plugin API, widgets `$sort` — https://filamentphp.com/docs/4.x/navigation/overview ; https://github.com/ryangjchandler/filament-navigation
- **[7]** VS Code viewsContainers/views (декларативный host-owned placement) vs Obsidian addRibbonIcon/registerView (императивный plugin-owned) — https://code.visualstudio.com/api/ux-guidelines/views ; https://github.com/ulisesantana/obsidian-pending-notes/blob/master/main.ts

Внутренние опоры (не дублировались): Фаза 03 §3 (каталог extension points), §4 + A3 (AXF, 6 примитивов, VS Code contribution points каталог), R6 (AOT-ограничения, трёхуровневая расширяемость), R4 + `03_1C_Pain_Analysis (AiFina)` (боли 1С, «меню без конца», `&Вместо`, ADR-017 `ext`/`ext_field_def`).

---

## Верификация (adversarial) — 2026-07-07

Скептическая проверка внешних фактов через RAG (perplexity-web). Пытались опровергнуть, а не подтвердить. Итог: несущая фактура выстояла; исправлены 2 неточности формулировок, снята избыточная само-пометка про Filament.

| # | Проверяемый факт | Вердикт | Комментарий / источник |
|:---|:---|:---|:---|
| 1 | SAP Fiori: ≤5 секций/страница, 3–7 apps/секция, ≤25 apps/страница | **CONFIRMED** | SAP Help + cimt-ag: «no more than five sections… three and seven apps… not more than 25 apps». **Но**: это soft governance-рекомендации, framework их **не enforce'ит в рантайме** («no strict technical cap»). Формулировка в тексте поправлена (TL;DR §4): числа — ориентир, Axioma усиливает до linter-инварианта. [Fiori-governance] |
| 2 | SAP Fiori: ≤64 плитки классического home, <100 target mappings/каталог | **CONFIRMED** | SAP Help + KBA 3260681: ~64 плитки (8×8) и <100 mappings/каталог — perf-guideline, не hard cap. Как ориентир для бюджета плотности — валидно. |
| 3 | Salesforce: ≤25 регионов на кастомный template | **CONFIRMED** | developer.salesforce: «a template component can contain up to 25 regions». Лимит на **регионы (drop-зоны)**, не на компоненты внутри региона. |
| 4 | Salesforce: компоненты после 25-го молча теряются при переключении template | **CONFIRMED (но было сконфляжено)** | Отдельный факт: если в целевой регион смаппилось >25 компонентов — всё после 25-го дропается и требует ручного возврата. Это **другой** 25-лимит, чем регионы. В TL;DR §4 две сущности были слиты в одну фразу — **исправлено** на явное разделение. [Salesforce] |
| 5 | ServiceNow: side-nav cap = 7 пунктов | **CONFIRMED** | servicenow docs (workspace-side-navigation-settings): «up to seven pages» — документированный конфиг-лимит, не только UX-совет. |
| 6 | ServiceNow: «в 2025 добавлен конфигурируемый Utility Panel slot» | **UNCERTAIN → уточнено** | Точнее: Utility Panel **компонент** введён 28.0.7 (авг. 2025); полноценно **конфигурируемый через UI Builder slot** в Breadcrumb AppShell — 29.1.1 (март 2026). Формулировка §4.1 **исправлена**. На проектный вывод (санкционированный shell-seam вместо DOM-хака) не влияет. |
| 7 | Filament v4: nav-API (`$navigationSort`, `navigationGroups`, `NavigationBuilder`, `shouldRegisterNavigation`, enum-группы) | **CONFIRMED — само-пометка была избыточной** | v4 stable вышел 12.08.2025; docs 4.x публичны (filamentphp.com/docs/4.x/navigation/overview); весь описанный core nav-API подтверждён для v4. Само-flag research-агента («доки только под 5.x») — over-cautious. **Нюанс**: к 2026 есть уже v5 (latest major), v4 — поддерживаемая линия; пример `->plugin(...)` опирается на сторонний пакет `ryangjchandler/filament-navigation`, его точная v4-совместимость — единственное, что остаётся слегка экстраполировано. [github filamentphp/releases; filamentphp 4.x] |
| 8 | Odoo: xpath view-inheritance хрупок, hard-fail на upgrade, `position="replace"` ломает чужие модули | **CONFIRMED** | odoo forum/docs: xpath ошибается при no-match; структура core-view меняется в 17/18 → «Element cannot be located»; `replace` удаляет ноду, которую таргетят downstream-модули → brittle cross-module contract. Доказательная база под «анти-Odoo» валидна. |

**Не перепроверялись отдельно** (низкий риск, широко документированы, источники в тексте корректны): Frappe overlay-модель (Custom Field/Property Setter не мутируют оригинальный DocType), VS Code viewsContainers declarative vs Obsidian imperative, Dynamics bloated-sitemap. Ни один проектный вывод от них дополнительно не зависит сверх уже подтверждённого паттерна.

**Вывод верификации:** ни один несущий проектный вывод Фазы 04 не подорван. Две правки — про enforcement-статус чисел SAP (governance, не runtime) и разведение двух 25-лимитов Salesforce — делают constraint-contract точнее, а не слабее.

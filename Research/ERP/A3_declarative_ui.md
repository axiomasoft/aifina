---
title: "A3 — Декларативный UI модулей: конструктор форм без болей 1С"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, flutter, sdui, forms, dsl, extension-points, marketplace]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/A3_declarative_ui.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/A3_declarative_ui.md"
archive_git_blob: 5dc367d75debcb3c156e355e1c73291cb3d6f915
---

# A3. Конструктор форм / UI-расширений модулей без болей 1С

> Исследование фазы 2 дизайн-программы Axioma. State of art на июль 2026.
> Контекст (канон): плагины только через AxiomaContext, AI только через MCP tools, маркетплейс v1 = battery-included (compile-time плагины + активация манифестом), v2+ = server-driven UI. Опирается на R6 (AOT-ограничения, rfw, трёхуровневая расширяемость) и V2 (верифицированные версии). Схемная база — ADR-017 (`ext` JSON + `ext_field_def`) из `01_Data_Model_and_Tax_Engine.md` §5.
> Все внешние факты — с источниками (раздел «Источники»). Непроверенное помечено [UNVERIFIED].

## TL;DR — ключевые выводы

1. **Готового Flutter-решения «JSON Schema → форма» продакшн-уровня нет.** Все json-schema-form пакеты — 0.0.x или заброшены (jsonschema_form, flutter_jsonschema_builder — 2+ года без релизов) [1]. Зрелые только «нижние» слои: **reactive_forms 18.x** (модель FormGroup/FormControl/FormArray, async-валидаторы, Angular-подобная дисциплина) и flutter_form_builder 10.x (widget-центричный, «Call for Maintainers» — риск сопровождения) [1]. Вывод: **свой формат схемы + свой рендерер**, reactive_forms как движок состояния формы под ним.
2. **SDUI-фреймворки Flutter в 2026 живы, но все «ранние»:** rfw поддерживается flutter.dev (линия 1.1.x), но остаётся экспериментом без публичных продакшн-кейсов и с трением rfwtxt-авторинга [4]; Stac (экс-Mirai) — самый продуктизированный (actions, формы+валидация, кэш/офлайн в 1.2+), но low-thousands загрузок, «early adopter» [2]; Duit (flutter_duit 4.4.x) — самый «backend-driven» (server-side state, Go/TS-бэкенды, Local/Transport/ScriptAction) [3]. **Ни один не брать как ядро**: для бизнес-форм ERP нужен семантический, а не виджетный уровень абстракции. Правильная роль SDUI-пакетов — референс дизайна интерпретатора.
3. **Большой продакшн SDUI (Airbnb Ghost Platform, Shopify Shop app, DoorDash Mosaic, Lyft) сходится к одному контракту: components + layout + actions** как типизированная схема, рендер и guardrails — нативные. Ключевые уроки: **семантические примитивы, а не пиксельные** («ProductSection», не Row/Column); **fallback встроен в схему** (неизвестный тип секции → дефолтный рендер, неизвестный action → no-op + телеметрия); версионировать **capabilities клиента**, не только payload [8].
4. **Уроки ERP-DSL:** Odoo XML views — правильная идея (метаданные-центричный UI, extensibility через наследование), но xpath-наследование хрупко, а visibility-выражения размазываются по узлам и требуют «фантомных» невидимых полей [5]. **1С управляемые формы — антипример гранулярности**: одно бизнес-поле расщеплено на реквизит + элемент + ПутьКДанным + строковый обработчик через УстановитьДействие; критика сообщества — замедление разработки в 2–4 раза на нетривиальных формах [6]. Salesforce Dynamic Forms и Frappe Custom Field показывают两 правильных слоя: **метаданные-оверлей поверх канонической схемы** (Frappe) + **композиция страницы из регионов/слотов** (Salesforce) [7]. Retool/Appsmith дают модель биндингов: дерево компонентов + `{{ }}`-выражения как строки + декларативные event→action списки [9]. JSONForms подтверждает ценность разделения data schema / UI schema, но и его пределы: rules только SHOW/HIDE/ENABLE/DISABLE, computed values — не first-class [10].
5. **Правильный уровень абстракции бизнес-формы — 6 примитивов:** `screen` (форма/список/дашборд), `field` (данные+виджет+валидация+поведение в одном узле — анти-1С), `section` (лэйаут: группы/вкладки/колонки), `table` (табличная часть = FormArray), `action` (декларативная ссылка на command handler), `rule` (именованные visibleIf/readonlyIf/computed с явными зависимостями — анти-Odoo).
6. **Каталог extension points в манифесте модуля** — по образцу VS Code contribution points (декларация ≠ активация, конечный типизированный каталог, стабильные ID, host владеет размещением) [11]: `screens`, `menu`, `slots` (вкладки/секции в чужих экранах — именованные слоты, НЕ xpath), `fields` (декларации в `ext_field_def`), `dashboardWidgets`, `reports`, `commands`. Odoo-урок: цепочка Menu→Action→View как данные — верна; ломается на upgrade из-за reference drift и noupdate — лечится стабильными ID и slot-семантикой [12].
7. **Язык выражений для правил:** пакет **`expressions`** (0.2.5+2, Dart 3, активен, expression-only — нет statements/циклов, контролируемый symbol table) — рекомендован как evaluator; JsonLogic-порты Dart заморожены (2.0.2, ~3 года) [13]. Выражения хранить **строками в схеме** + помечать динамические свойства явно (урок Retool/Appsmith). Никакого кода в схеме: actions — только ссылки на зарегистрированные command handlers.
8. **Готовность к визуальному конструктору (фаза 2+)** закладывается форматом, а не инструментом: типизированные узлы со стабильными opaque ID, разнесённые неймспейсы (`props` / `binding` / `validation` / `layout` / `rules` / `editor`), условия как данные или помеченные строки-выражения, `schemaVersion` + миграции с первого дня. FlutterFlow хранит проект как партиционированный YAML widget-tree (Project API), Budibase — component schema (settings-driven) + JSON-экспорт приложения — оба подтверждают паттерн «visual builder = редактор над декларативной схемой» [14].
9. **Рекомендация: формат AXF (Axioma Form)** — YAML/JSON-схема экрана из 6 примитивов, компилируемая в рантайме в reactive_forms-модель + семантический каталог виджетов `axioma_ui`. Один формат обслуживает все три уровня: (а) встроенные экраны продукта (может генерироваться из Dart-DSL), (б) UI модулей маркетплейса v1 (schema в пакете, активируется манифестом), (в) SDUI v2+ (та же схема доставляется с сервера, обязательный локальный кэш). Черновик схемы «форма приёмки товара» — §6.

---

## 1. Схемо-ориентированные формы во Flutter (2026)

### 1.1 Ландшафт пакетов

| Пакет | Версия/статус 2026 | Модель | Зрелость | Роль для Axioma |
|:---|:---|:---|:---|:---|
| **reactive_forms** | 18.2.x, активен (Dart ≥3.7, Flutter ≥3.29) [1] | Model-driven: FormGroup/FormArray/FormControl, биндинг виджетов по имени, dot-paths (`address.city`), sync/async валидаторы с debounce, ReactiveFormConfig | **Высокая**; Angular-канон, богатая документация, custom reactive widgets — first-class | **Движок состояния формы** под нашим рендерером: схема AXF компилируется в FormGroup-дерево |
| **flutter_form_builder** | 10.3.x; «Call for Maintainers» в README [1] | Widget-центричный: FormBuilder + GlobalKey, fields['name'], form_builder_validators | Средняя: большая экосистема готовых полей, но maintenance-риск; нет FormArray-аналога | Не основа. Точечно — заимствование UX отдельных полей |
| **jsonschema_form** (martinpelli) | GitHub-first, вдохновлён react-jsonschema-form [1] | JSON Schema → виджеты | Прототип | Референс, не зависимость |
| **flutter_jsonschema_builder** | 0.0.1+1, ~2 года без релизов [1] | JSON Schema → web-формы | Мертво | — |
| **flutter_form_schema / schema_form_builder** | 0.0.x, «production-ready» — маркетинг [1] | своя JSON-схема + validation + локализация + custom widgets | Ранние | Референс фич (локализация меток `label: {en:, ru:}`, capture-поля) |

### 1.2 Выводы

- **JSON Schema как формат описания форм для ERP — недостаточен сам по себе**: он хорош для типов/валидации данных, но верболен для лэйаута, не выражает condition-логику удобно (if/then/else громоздки), не знает про actions и табличные части. Все зрелые системы (JSONForms, Retool JSON Schema Form) добавляют **отдельную UI-схему** поверх [10][9].
- Cross-field правила, вычисляемые поля, асинхронные lookups (проверка контрагента по ИНН) в чистом JSON Schema не живут — нужен слой rules/derivations (см. §3.5).
- reactive_forms закрывает ровно «скучную» половину задачи (state, валидация, массивы строк = табличные части, wizard-флоу через вложенные группы) — и это единственный слой, который стоит взять готовым.

**Решение:** формат схемы — собственный (AXF), типы/валидация полей в нём **совместимы по духу с JSON Schema** (type/enum/min/max/pattern), но лэйаут, правила и actions — свои секции. Рендерер: AXF → FormGroup (reactive_forms) + дерево семантических виджетов `axioma_ui`.

---

## 2. Server-driven UI во Flutter: статус 2026

### 2.1 Сравнение фреймворков

| | **rfw** | **Stac (экс-Mirai)** | **Duit** | **Самописный интерпретатор** |
|:---|:---|:---|:---|:---|
| Статус | Жив, flutter.dev, 1.1.3 (релизы до мая 2026); README 2026 позиционирует как «relatively stable» с best-effort обратной совместимостью [corrected V4: формулировка «эксперимент» смягчена апстримом], но по-прежнему не флагман и без продакшн-кейсов [4] | Активен; **latest 1.5.0** (май–июнь 2026, publisher stac.dev) [corrected V4: расхождение 1.2.0/1.5.0 разрешено в пользу 1.5.0] [2][3] | flutter_duit активен, свежие релизы июль 2026 (LocalAction/TransportAction/ScriptAction; Flutter ≥3.27/Dart ≥3.6), Duit Foundation, бэкенды Go/TS; точный номер версии [UNVERIFIED V4: источники дают и 4.4.1, и 4.3.0] [3] | — |
| Уровень абстракции | Низкий: рендер-движок декларативных виджет-деревьев (бинарный .rfw из rfwtxt) | Средний: JSON-виджеты + каталог actions (navigate/apiRequest/submit) + встроенные формы/валидация + кэш/офлайн (1.2) [2] | Средний/высокий: backend-driven — state живёт на сервере, клиент шлёт события, сервер отвечает событиями/патчами UI [3] | Любой — определяем сами |
| Обработчики событий | Ограниченные биндинги на предопределённые callbacks; расширение = ручная обвязка [4] | Каталог action types + custom actions (Dart-handler на `actionType`) [2] | Actions трёх видов: локальные, транспортные (HTTP/WebSocket), скриптовые [3] | Каталог actions → command handlers |
| Состояние | Локальное, ограниченное; сложные state-machines — вне спецификации [4] | Form state + validation встроены; app-state — Riverpod/BLoC снаружи [2] | Сервер владеет состоянием (сетевая зависимость!) | Локальный движок (reactive_forms) |
| Продакшн-кейсы | Публичных нет («no open source apps using this package») [4] | Ранние адоптеры, showcase-списка нет [2] | Малая экосистема, публичных кейсов нет [3] | Airbnb/Shopify/DoorDash — все самописные [8] |
| Риск для Axioma | Авторинг-трение (rfwtxt), нет политики/безопасности/мультитенантности; семантика виджетная, не бизнес | Молодой vendor-формат; сильная связка со Stac Cloud/Console; JSON = виджеты Flutter, не бизнес-семантика | Server-owned state противоречит offline-first AiResto/standalone AiFina | Стоимость разработки рендерера (~оценочно 1 модуль SDK) |

### 2.2 Уроки большого продакшна SDUI [8]

- **Airbnb Ghost Platform:** экран = screens → sections → actions; секция-контейнер + декларация layout позволяют одному контенту рендериться по-разному (форм-фактор/контекст) без дублирования логики; общая схема через GraphQL, нативные интерпретаторы на iOS/Android/web.
- **Shopify Shop app:** разделение «тип секции» (семантика) от «display type» (grid/shelf) — не плодить новые типы под каждую вариацию; **клиент, встретив неизвестный тип секции/лэйаута, рендерит дефолтный fallback, а не роняет экран**; server-side kill switch на сбойную секцию.
- **DoorDash Mosaic:** мотивация SDUI — цикл релизов app store; композиция флоу на сервере, constrained-рендерер на клиенте.
- **Lyft Live Activities:** транспорт диктует схему (4 KB лимит → protobuf + усечённые модели) — «богатая схема по API» и «сжатая по push» = два контракта с общей семантикой.
- Синтез: **native shell + typed SDUI core + server capability gating**; схема из семантических примитивов; fallback на трёх уровнях (renderer/layout/action); стабильные ID и analytics-ключи переживают деградацию рендера.

### 2.3 Вывод для Axioma

SDUI-пакеты 2026 решают задачу «виджеты с сервера», а нам нужна задача уровнем выше — «бизнес-форма из метаданных». Виджетная схема (Stac/Duit/rfw) для ERP — **слишком низкий уровень**: модуль зарплаты не должен описывать Column/Padding, он должен описывать «поле, секция, табличная часть, действие». Поэтому:

- **Ядро — собственный формат AXF + собственный интерпретатор** в `axioma_ui` (компактный: каталог семантических узлов конечен, ~20–30 типов).
- rfw/Stac не входят в ядро; допустимы позже как **вторая рендер-цель** для маркетинговых/контентных поверхностей (onboarding, промо), где виджетный уровень уместен.
- Для v1 (battery-included) схема AXF лежит **в пакете модуля и в БД** — «server-driven» вырождается в «data-driven» без сети, что идеально для standalone/offline. Для v2+ тот же AXF доставляется сервером — обязательный локальный кэш и подписанные бандлы (см. R6: сеть out of scope для rfw — тем более для нас).

---

## 3. Декларативные DSL экранов в ERP: что удачно, что нет

### 3.1 Odoo XML views [5][12]

**Удачно:**
- Метаданные-центричность: form/list/kanban как XML-arch в `ir.ui.view` — записи БД, не код; цепочка **Menu → Action → View** целиком декларативна (menuitem ссылается на `ir.actions.act_window`, тот — на модель и view_mode).
- Богатые примитивы формы: group/sheet/notebook/page; list: inline-edit, группировки, агрегаты, optional columns, decorations.
- Расширяемость: модуль наследует чужую view и патчит её — без форка экрана; вложенные subviews для one2many — встроенный концепт.
- Явный контекст выражений: fields, parent, context, uid, today/now.

**Больно:**
- **xpath-наследование хрупко**: структурные пути ломаются при апстрим-изменениях; типовые фейлы «cannot be located in parent view», патч не туда; на большой экосистеме модулей — постоянный источник регрессий.
- Visibility/readonly-выражения размазаны по десяткам узлов; чтобы сослаться на поле в выражении, оно обязано присутствовать в view (пусть invisible) — «фантомные поля».
- Stored computed fields → каскады рекомпутации, дорогие на масштабе; onchange живёт только в form view (не при программном создании) — ловушка бизнес-логики в UI-слое.
- Upgrade-ловушки манифеста: порядок загрузки XML, reference drift external ID, `noupdate="1"` замораживает live-запись при изменившемся XML [12].

**Извлечённые принципы:** slot-семантика вместо структурного xpath; правила — именованные, с декларированными зависимостями (без фантомных полей); вычисления — на уровне модели с dependency-графом, не view-hack; сид-данные и UI-декларации разделять.

### 3.2 1С управляемые формы — антипример гранулярности [6]

- Одно бизнес-поле = **4+ сущности**: реквизит формы + визуальный элемент + связь `ПутьКДанным` + обработчик, привязанный **строковым именем** через `УстановитьДействие`; плюс команды, параметры, модуль формы — отдельные подсистемы платформы.
- Критика сообщества (Habr и практики): архитектура управляемых форм + асинхронность замедляют разработку нетривиальных форм **в 2–4 раза**; программное добавление одного поля — многошаговая метапрограмма над деревом элементов.
- Строковая магия (имена процедур, пути к данным) — не рефакторится, плохо ищется, инструментально слепа.
- **Что 1С делает правильно** (не выплеснуть): жёсткие платформенные ограничения дают единообразный UI у разных разработчиков; конструктор реально защищает от произвола. Хороший DSL должен быть «несвободным» — но простым для автора.
- Ключевой анти-урок: **не заставлять разработчика редактировать метамодель формы там, где он хочет описать бизнес-сценарий**. Поле = один узел, где рядом type/binding/label/visible/validate/onChange.

### 3.3 Salesforce Dynamic Forms и Frappe Custom Field [7]

- **Frappe/ERPNext:** Custom Field — самостоятельная запись-DocType, оверлей поверх стандартного DocType; применяется автоматически при `frappe.get_meta` (meta merge pipeline). Upgrade-safe: кастомизация хранится отдельно от базы, префикс `custom_` исключает коллизии с будущими стандартными полями. Слабость: seam только на уровне схемы поля, нет общего slot/composition-слоя.
- **Salesforce Lightning App Builder + Dynamic Forms:** страница = шаблон с именованными регионами; Dynamic Forms разобрал монолитный Record Detail на **field-level компоненты** и Field Section-контейнеры, перетаскиваемые по регионам, с per-field visibility rules (record data / user / device). Урок: поля как адресуемые узлы с собственными правилами размещения и видимости сокращают потребность в множественных layout'ах.
- Синтез (прямо ложится на ADR-017): **три слоя** — каноническая схема сущности (Drift/EntitySchema) → оверлей метаданных полей (`ext_field_def`) → композиция экрана (AXF-схема с регионами/слотами). Рендер потребляет нормализованный merge.

### 3.4 Retool / Appsmith: components + bindings + actions [9]

- Персистентный документ = дерево компонентов (стабильные ID) + property bags + **`{{ }}`-выражения строками** + именованные queries + event→action списки.
- Динамические свойства **помечаются явно** (какие пути содержат executable bindings) — детерминированная реактивная переоценка по dependency-графу.
- Actions: `onClick: [{type: "runQuery", target: "saveUser"}]` — декларативный список, а не произвольный код; параллельные хендлеры vs onSuccess-цепочки различаются явно.
- Escape hatch обязателен (JSObjects / run-script) — чисто декларативные билдеры всегда упираются в edge cases. У Axioma escape hatch = custom widget/custom command в Dart-плагине (compile-time), НЕ код в схеме.
- Retool JSON Schema Form: data schema + ui schema + default bindings + validation + submit-хендлеры — то же трёхслойное разделение.

### 3.5 JSONForms: пределы чистой декларативности [10]

- Разделение data schema / UI schema — работает годами, ядро framework-agnostic.
- Rules переиспользуют JSON Schema как язык условий — элегантно, но эффекты только **SHOW/HIDE/ENABLE/DISABLE**; один rule на элемент (issue #1807); ветвления/side effects/async-derivation не выражаются.
- **Computed values — не first-class**: только custom renderers / middleware / внешние обновления данных. Урок: у Axioma вычисляемые поля должны быть примитивом схемы с самого начала, с маршрутизацией: бизнес-критичные деривации — в домене (Dart, воспроизводимо на сервере), интерактивные UI-подсказки — в rules-слое схемы.

### 3.6 «Правильный» уровень абстракции: 6 примитивов

| Примитив | Что описывает | Источники дизайна |
|:---|:---|:---|
| `screen` | Экран: kind (form/list/board/dashboard), биндинг к сущности, регионы | Odoo view types; Salesforce page + regions |
| `field` | **Всё поле целиком**: binding + widget + label + validation + поведение | Анти-1С; Frappe field props; Dynamic Forms field-component |
| `section` | Лэйаут: группы, вкладки (notebook/page), колонки, именованные слоты | Odoo group/notebook; Salesforce Field Section |
| `table` | Табличная часть (one2many): колонки = fields, inline-edit, агрегаты | Odoo embedded list; reactive_forms FormArray |
| `action` | Декларативная ссылка на command handler + параметры + confirm/UX | Retool event handlers; VS Code commands; Stac actions |
| `rule` | Именованные visibleIf/readonlyIf/requiredIf/compute с явными deps | Анти-Odoo (размазанность); Appsmith dynamic-пометки |

Всё остальное — производные. Список ≈ совпадает с выводом независимого анализа 1С («form, field, section, action, rule» + мы добавляем `table` как ERP-обязательный) [6].

---

## 4. Манифест модуля: каталог extension points

### 4.1 Уроки VS Code contribution points [11]

- `contributes` в package.json = **публичный контракт**: host строит меню/палитру/размещение ДО загрузки кода расширения; манифест индексируем маркетплейсом и валидируем схемой без запуска untrusted-кода.
- Декларация отделена от активации (onCommand/onView); узкие ортогональные точки (commands / menus / views / viewsContainers) вместо одной «UI extension»; стабильные глобально-уникальные ID.
- Перевод на Axioma: манифест плагина (уже канон R6 §2.2) получает секцию `contributes` с конечным типизированным каталогом; RegHub валидирует по JSON Schema при приёме модуля; host (`axioma_ui`) владеет рендером меню/слотов.

### 4.2 Каталог extension points Axioma (draft)

| Точка | Декларация в манифесте | Runtime-механика | Аналог |
|:---|:---|:---|:---|
| **`screens`** | id, AXF-схема (файл в пакете), entity, default route | Регистрация маршрута через AxiomaContext.router; схема → БД при активации | Odoo view + action |
| **`menu`** | id, label (i18n), parentMenuId ИЛИ section-анкор, screenId/commandId, sequence, requiredPermission | Host строит навигацию из merged-реестра; модуль не рисует меню сам | Odoo menuitem; VS Code menus |
| **`slots`** | targetScreenId + **slotId** (именованный слот хост-экрана), вклад: tab / section / widget, position (before/after/into), visibleIf | Хост-экраны публикуют реестр слотов (`header.after`, `tabs`, `footer.actions`, `sidebar`); НИКАКОГО xpath | Salesforce regions; анти-Odoo-xpath |
| **`fields`** | Декларации ext-полей: entity, field_key, value_type, indexed, required, label, defaultPlacement (slotId стандартной формы) | Пишутся в **`ext_field_def`** (ADR-017, owner=`plg_<name>`); стандартные AXF-формы содержат авто-слот `ext_fields` — merged-рендер как у Frappe get_meta | Frappe Custom Field |
| **`dashboardWidgets`** | id, размер-грид (colSpan/rowSpan min/max), dataSource = commandId/queryId, AXF-фрагмент или widgetType из каталога, refreshPolicy | Дашборд = screen kind=dashboard со слотами-гридом; пользователь включает виджеты | Lightning components; Budibase |
| **`reports`** | report_key → интеграция с `rpt_definition` (канон §6.2), AXF-схема параметров отчёта, exportFormats | Формы параметров отчёта — тот же AXF-рендерер | Odoo report actions |
| **`commands`** | id (`plg_wms.postGoodsReceipt`), paramsSchema (JSON Schema), permission, side-effects декларация; опц. `mcpTool: true` | Регистрация handler'а в command bus через AxiomaContext; **те же команды экспонируются как MCP tools** — один каталог для UI-actions и AI | VS Code commands; канон «AI только через MCP» |

Правила каталога: все ID — `<plugin_key>.<local_id>`; contribution без соответствующего handler'а в коде = ошибка активации; deprecated-слоты хост помечает, но держит ≥2 major-версии (upgrade-урок Odoo).

### 4.3 Связь со схемой БД (ADR-017)

- `fields` contribution — единственный путь модуля добавить поле на стандартную форму; данные живут в `ext` JSON (namespace `plg_<name>`), декларация — в `ext_field_def`, UI выводится автоматически из value_type + widget-hint.
- Пользовательские поля («добавить реквизит» без кода, owner=`user`) идут тем же пайплайном: `ext_field_def` → авто-слот `ext_fields` → рендер. **Один механизм для модулей и для пользователя.**
- Изменение `ext_field_def` пересобирает `aiToolSchemaVersion` (канон §5.1) — формы, QueryBuilder и MCP-схемы согласованы автоматически.

---

## 5. Визуальный конструктор (фаза 2+): что заложить в формат сейчас

Прецеденты [14]:
- **FlutterFlow**: весь проект = партиционированные YAML-файлы (Project API читает/валидирует/перезаписывает), widget-tree как идентифицируемые узлы (`page/.../page-widget-tree-outline/node/...`); custom code — attachment сбоку, не первичное представление; в API есть partitioner version и schema fingerprint — эволюция схемы заложена.
- **Budibase**: component schema (name, settings, context, styles, hasChildren) отделяет **тип компонента** (какие ручки редактируемы в панели) от **инстансов на экране** (JSON-экспорт приложения); настройки могут иметь dependsOn — условная панель свойств.

Требования к AXF «на вырост» (стоят ~0 сейчас, дорого ретрофитить):

1. **Стабильные opaque ID у каждого узла** (screen/section/field/action) — не label-based; биндинги и slot-адресация только по ID.
2. **Типизированные узлы, не markup**: builder генерирует из узлов что угодно; обратный парсинг — lossy.
3. **Разнесённые неймспейсы** в узле: `props` / `binding` / `validation` / `layout` / `rules` / `editor` — миграции и property-панель не конфликтуют.
4. **Условия как данные или помеченные строки**: `visibleIf: "expr"` + узел знает, что свойство динамическое; конструктор правил сможет парсить/собирать выражения.
5. **Каталог типов узлов отдельно от инстансов** (component-types vs form-instance) — панель свойств строится из каталога, как в Budibase.
6. **`schemaVersion` + миграции формата с первого дня**; unknown-узлы не ломают рендер (fallback §2.2) — форвард-совместимость для конструктора и SDUI.
7. `editor`-неймспейс: locked, palette-группа, drag-constraints — игнорируется рантаймом.

---

## 6. Рекомендация: формат AXF (Axioma Form) — draft

### 6.1 Принципы

- **Формат:** YAML для авторинга (в пакете модуля), канонизация в JSON для БД/подписи/доставки. Один документ = один screen.
- **Слои документа:** meta → binding (сущность) → layout (sections/fields/tables) → rules → actions. Данные/валидация полей стандартных сущностей приходят из EntitySchema + `ext_field_def` — схема формы их **не дублирует**, только переопределяет представление (label/widget/placement) — merge-модель Frappe.
- **Выражения:** язык пакета `expressions` (expression-only, без statements) [13]; контекст — whitelist: `record.*`, `parent.*`, `user.*`, `env.today` и зарегистрированные чистые функции (`sum`, `round`, `lookup`). Побочных эффектов нет; всё side-effectful — только `action`.
- **Actions → command handlers:** action ссылается на command из каталога contributions (§4.2); command bus один для UI, MCP tools и автоматизаций. Схема не содержит кода.
- **Fallback:** неизвестный тип узла → плейсхолдер + телеметрия; неизвестный action → disabled-кнопка; экран остаётся рабочим (урок Shopify).

### 6.2 Пример: «Форма приёмки товара» (модуль plg_wms)

```yaml
axf: 1                                  # schemaVersion формата
screen:
  id: plg_wms.goods_receipt_form
  kind: form
  entity: wms_goods_receipt             # plg_*-таблица модуля (ADR-017 §5.1)
  title: { ru: "Приёмка товара", en: "Goods Receipt" }

layout:
  - section:
      id: header
      columns: 2
      children:
        - field: { id: number,   bind: doc_number,  widget: text, readonly: true }
        - field: { id: date,     bind: doc_date,    widget: date, required: true }
        - field: { id: supplier, bind: supplier_id, widget: ref,
                   refEntity: party, refFilter: "record.is_supplier == true" }
        - field: { id: warehouse, bind: warehouse_id, widget: ref, refEntity: wms_warehouse }
        - field: { id: po_ref,   bind: purchase_order_id, widget: ref,
                   refEntity: wms_purchase_order,
                   rules: [visible_if_po] }
  - tabs:
      id: body
      pages:
        - page:
            id: lines_page
            title: { ru: "Товары" }
            children:
              - table:
                  id: lines
                  bind: lines                    # one2many → FormArray
                  addRow: true, deleteRow: true
                  columns:
                    - field: { id: product, bind: product_id, widget: ref,
                               refEntity: inv_product, required: true }
                    - field: { id: qty,   bind: qty,   widget: quantity, min: 0.001 }
                    - field: { id: price, bind: price, widget: money }
                    - field: { id: amount, bind: amount, widget: money,
                               readonly: true, compute: line_amount }
                  footer:
                    - { label: {ru: "Итого"}, expr: "sum(lines[].amount)" }
        - page:
            id: extra_page
            title: { ru: "Дополнительно" }
            children:
              - slot: { id: ext_fields }         # авто-рендер ext_field_def (owner: user|plg_*)
              - slot: { id: plugin_tabs }        # слот для вкладок других модулей
  - section:
      id: footer.actions
      children:
        - action_button: { action: save }
        - action_button: { action: post, style: primary }

rules:
  - rule:
      id: visible_if_po
      deps: [record.receipt_kind]                # явные зависимости — анти-Odoo
      visibleIf: "record.receipt_kind == 'by_order'"
  - rule:
      id: line_amount
      scope: lines                               # правило уровня строки таблицы
      deps: [row.qty, row.price]
      compute: "round(row.qty * row.price, 2)"   # UI-деривация; канон суммы пересчитает домен

actions:
  - action:
      id: save
      command: core.saveDocument                 # command bus ядра
  - action:
      id: post
      command: plg_wms.postGoodsReceipt          # handler модуля (contributes.commands)
      confirm: { ru: "Провести приёмку?" }
      enabledIf: "record.status == 'draft'"
      onSuccess: [ { do: notify, message: {ru: "Проведено"} }, { do: close } ]
```

Фрагмент манифеста модуля:

```yaml
plugin: plg_wms
contributes:
  screens:
    - { id: plg_wms.goods_receipt_form, axf: axf/goods_receipt_form.axf.yaml,
        entity: wms_goods_receipt }
  menu:
    - { id: plg_wms.menu_receipts, label: {ru: "Приёмки"}, parent: core.menu_warehouse,
        screen: plg_wms.goods_receipt_list, sequence: 20, permission: wms.receipt.read }
  commands:
    - { id: plg_wms.postGoodsReceipt, permission: wms.receipt.post,
        params: { $ref: "schemas/post_receipt.json" }, mcpTool: true }
  fields:                                        # пример вклада в ЧУЖУЮ стандартную форму
    - { entity: party, field_key: default_warehouse, value_type: ref,
        label: {ru: "Склад по умолчанию"}, placement: core.party_form#ext_fields }
```

### 6.3 Маппинг на рантайм

| Слой AXF | Flutter-рантайм (`axioma_ui`) |
|:---|:---|
| screen/entity | Маршрут (AxiomaContext.router) + Drift-репозиторий сущности; merge EntitySchema + `ext_field_def` → полная мета полей |
| field/table/section | Компилятор AXF → **FormGroup/FormArray (reactive_forms)** + дерево семантических виджетов из каталога (~25 типов: text/money/quantity/date/ref/enum/bool/table/tabs/…); ref-виджет = унифицированный lookup с refFilter |
| rules | Dependency-граф: `deps` → подписка на control-стримы reactive_forms; evaluator = `expressions` с whitelist-контекстом; compute пишет в readonly-control |
| actions | Диспетчер: action → command bus → handler плагина (Dart, зарегистрирован через AxiomaContext); тот же command виден как MCP tool — AI-агент «нажимает» те же команды, что и человек |
| validation | Локально из меты (required/min/max/pattern) + доменная валидация в command handler'е (single source of truth — домен) |
| unknown node/action | Fallback-рендер + телеметрия; экран живёт |

### 6.4 Что дальше (входы в ADR фазы 2)

1. **ADR «AXF format v1»**: зафиксировать 6 примитивов, каталог виджетов, язык выражений (`expressions`), merge-порядок (EntitySchema → ext_field_def → AXF → user-оверрайды), политику fallback и schemaVersion.
2. **Спайк SP-UI-1**: компилятор AXF → reactive_forms на форме приёмки (этот пример) + слот `ext_fields` — доказать merge-модель.
3. Решить хранение: AXF-схемы модулей → таблица `ui_screen_def` (screen_id, plugin_key, version, axf JSON, hash) — тот же паттерн, что `rpt_definition`; user-оверрайды представления — отдельный оверлей-слой (Frappe-модель), НЕ правка схемы модуля.
4. Открытый вопрос: нужен ли Dart-DSL-фронтенд для встроенных экранов ядра (typed builder, генерирующий AXF) — эргономика для нас vs единый формат. Склоняюсь к «да»: canonical AXF остаётся форматом обмена/хранения.
5. Отложено: rfw/Stac как вторая рендер-цель контентных поверхностей; визуальный конструктор — после стабилизации AXF v1 (формат уже готов к нему по чек-листу §5).

---

## Источники

1. Flutter form-пакеты 2026 (reactive_forms 18.2.x, flutter_form_builder 10.3.x «Call for Maintainers», json-schema-form решения 0.0.x) — https://pub.dev/packages/flutter_form_schema ; https://pub.dev/packages/flutter_jsonschema_builder/versions ; https://pub.dev/documentation/schema_form_builder/latest/ ; https://github.com/martinpelli/jsonschema_form (Perplexity, 2026-07-07)
2. Stac (экс-Mirai) статус/модель — https://pub.dev/packages/stac ; https://stac.dev/ ; https://www.reddit.com/r/FlutterDev/comments/1qauk80/stac_v120_is_out_server_driven_ui_made_easy_for/ ; https://zenn.dev/unbam/articles/5fd62e05758272
3. Duit — https://duit.pro/en/docs/intro/ ; https://github.com/Duit-Foundation/duit_js ; https://fluttergems.dev/packages/flutter_duit/
4. rfw 2026: maintained-but-experimental, нет публичных продакшн-кейсов, rfwtxt-трение — https://pub.dev/packages/rfw ; https://github.com/flutter/flutter/issues/90218 ; https://github.com/flutter/flutter/issues/141948 ; https://fluttergems.dev/packages/rfw/ (версия 1.1.x подтверждена V2)
5. Odoo views: сильные/слабые стороны, xpath-хрупкость, invisible/readonly-выражения, computed cascades — https://www.odoo.com/forum/help-1/help-with-xpath-and-view-inheritance-121877 ; https://www.odoo.com/forum/help-1/invisible-attribute-is-not-working-when-inherit-a-report-252718 (+ официальные docs Odoo 17/18 через Perplexity)
6. 1С управляемые формы — критика: расщепление поля на реквизит/элемент/ПутьКДанным/УстановитьДействие, замедление 2–4x (Habr-анализ, пересказ) — https://career.i-neti.ru/kak-dobavit-rekvizit-na-upravlyaemuyu-formu-programmno/ ; https://wiki.programstore.ru/1s-upravlyaemye-formy-programmnoe-sozdanie-rekvizitov-komand-elementov/
7. Frappe Custom Field / Salesforce Dynamic Forms — https://docs.frappe.io/framework/user/en/basics/doctypes/customize ; https://help.salesforce.com/s/articleView?id=platform.dynamic_forms_overview.htm
8. SDUI-продакшн: Airbnb Ghost Platform, Shopify Shop app (fallback-паттерн), DoorDash Mosaic, Lyft Live Activities (4KB/protobuf) — https://www.infoq.com/news/2021/07/airbnb-server-driven-ui/ ; https://mobile-vitals.com/article/1178-airbnb-a-deep-dive-into-airbnb-s-server-driven-ui-system ; https://careersatdoordash.com/blog/part-1-doordash-2024-summer-intern-projects/ ; https://www.infoq.com/news/2024/04/lyft-live-activities-ios/
9. Retool/Appsmith: `{{ }}`-биндинги, event→action, JSON Schema Form — https://github.com/appsmithorg/appsmith-docs/blob/main/website/docs/core-concepts/writing-code/ui-actions.md (+ docs.retool.com через Perplexity)
10. JSONForms: архитектура, rules (4 эффекта), computed values не first-class — https://jsonforms.io/docs/architecture/ ; https://github.com/eclipsesource/jsonforms/issues/1807 ; https://jsonforms.discourse.group/t/computed-field-values/114
11. VS Code contribution points — https://code.visualstudio.com/api/references/contribution-points (через Perplexity)
12. Odoo manifest/menu/action/noupdate upgrade-ловушки — https://www.cybrosys.com/odoo/odoo-books/odoo-18-development/creating-odoo-modules/ ; https://www.cybrosys.com/odoo/odoo-books/odoo-15-development/ch3/adding-menus-and-views/
13. Языки выражений Dart: `expressions` 0.2.5+2 (активен, expression-only), jsonlogic 2.0.2 (заморожен ~3 года), template_expressions 3.3.x — https://pub.dev/packages/expressions ; https://pub.dev/packages/expressions/changelog ; https://pub.dev/packages/jsonlogic/versions ; https://github.com/ANVLCO/json-logic-dart ; https://pub.dev/packages/template_expressions
14. FlutterFlow Project API (YAML-схема проекта, widget-tree узлы), Budibase component schema + app export — https://docs.flutterflow.io/concepts/custom-code/ ; https://docs.budibase.com (component schema; через Perplexity)

> Расхождения в выдаче: версия Stac разрешена верификацией V4 — **1.5.0** (май–июнь 2026) [corrected V4]. Версия flutter_duit (4.4.1 vs 4.3.0) осталась противоречивой — [UNVERIFIED], уточнить перед пином (для выводов некритично: ни Stac, ни Duit не входят в ядро). Утверждение одного из ответов «rfw latest 1.0.31» отвергнуто в пользу верифицированного V2/V4 (1.1.3).

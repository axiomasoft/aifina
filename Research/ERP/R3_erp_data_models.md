---
title: "R3 — Модели данных open-source ERP: что взять, что отвергнуть"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [erp, data-model, tax, temporal, odoo, erpnext, tryton, beancount]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/R3_erp_data_models.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/R3_erp_data_models.md"
archive_git_blob: bcdffd330e83aec663e3bd6513a52290cf401ba7
---

# R3 — Модели данных open-source ERP: что взять, что отвергнуть

> Исследование для дизайн-программы Axioma (AxiomaErpSdk / AiFina / AiResto).
> Фокус: «идеальная БД» — расширяемость + темпоральная модель налогового законодательства с «зонами актуальности» (регион/муниципалитет), без legacy-костылей 1С.
> Все внешние факты — с источниками (раздел «Источники» в конце). Непроверенное помечено `[UNVERIFIED]`.

---

## 1. Odoo 18 — account module

### 1.1 account.tax: конфигурация налога как данные

Модель `account.tax` — эталон «налог как декларативная конфигурация», вычислительный движок читает поля и не содержит зашитой логики ставок [1][4]:

| Поле | Назначение |
|:---|:---|
| `type_tax_use` | sale / purchase / none (none = только внутри группы) / adjustment |
| `amount_type` | `percent` / `fixed` / `division` (обратный процент, «от суммы с налогом») / `group` (составной: делегирует children) |
| `amount` | ставка или фикс. сумма |
| `price_include` | цена уже включает налог → обратный расчёт базы |
| `include_base_amount` | налог увеличивает базу для следующих налогов (каскад) |
| `is_base_affected` | разрешено ли предыдущим налогам менять мою базу |
| `children_tax_ids` + `sequence` | упорядоченные под-налоги для `amount_type=group` |
| `invoice_repartition_line_ids` / `refund_repartition_line_ids` | распределение базы/суммы по счетам ГК и тегам отчётности, отдельно для инвойса и возврата |
| `tax_exigibility` | `on_invoice` (начисление) / `on_payment` (кассовый метод) + `cash_basis_transition_account_id` |
| `tax_group_id` | семантическая группа для отчётов/UI (не влияет на расчёт) |

**Repartition lines** (`account.tax.repartition.line`) — сильнейшая часть модели: `factor_percent` × `repartition_type` (base/tax) × `account_id` × `tag_ids` (теги = строки налогового отчёта). Позволяет: расщепить налог 70/30 на два счёта, разные проводки для инвойса и сторно, reverse-charge, удержания — всё данными, без кода [1][2].

**Каскад через флаги** `price_include` + `include_base_amount` + `is_base_affected` покрывает: налог-в-цене, налог-на-налог, независимые параллельные налоги.

### 1.2 Fiscal positions — маппинг по «зоне»

`account.fiscal.position` = **фильтр + правило подстановки** [6]:

- Гео-условия: `country_id`, `country_group_id`, `state_ids`, `zip_from`/`zip_to`, `vat_required`, `auto_apply`, `sequence`.
- `account.fiscal.position.tax`: `tax_src_id → tax_dest_id` (dest пустой = убрать налог, напр. экспорт 0%).
- `account.fiscal.position.account`: подмена счёта ГК (`account_src_id → account_dest_id`).
- Приоритет: явная позиция на партнёре > авто-детект по адресу доставки.

Это ближайший аналог наших «зон актуальности», но **зона у Odoo решает только выбор** набора налогов; сами правила (ставки) остаются без дат. Темпоральности нет ни в позиции, ни в налоге.

### 1.3 l10n_* — «страновой контент-пакет»

- До v16: локализация = записи-шаблоны в БД (`account.chart.template`, `account.account.template`, `account.tax.template`), «материализация» шаблонов в реальные записи per-company при установке [6].
- **С v17 — рефактор**: `account.chart.template` перестал быть записью БД; теперь это **code-driven реестр**: Python-хуки `@template('xx', '<model>')` + массовые данные в CSV (`data/template/account.tax-xx.csv` и т.д.) [7]. Мотивация Odoo: CSV лучше версионируется в git (diff/merge/review), детерминированная установка, разделение «поведение в коде / данные в файлах».
- Пакет ставит: план счетов, налоги, группы, фискальные позиции, журналы, налоговые отчёты. Выбор пакета — по стране компании.

**Вывод для Axioma:** прецедент «регуляторный контент = данные в файлах, отделённые от движка» уже есть в мейнстриме и Odoo сам мигрировал от «шаблоны-в-БД» к «данные-в-файлах + декларативные хуки». Это подтверждает наш вектор «налоговый контент как версионируемые data-пакеты».

### 1.4 Кастомные поля: ir.model.fields — НЕ EAV

Odoo хранит user-defined поля как **реальные колонки PostgreSQL**, управляемые метаданными `ir.model.fields` (`state='manual'`, обязательный префикс `x_`) [8]:

- Создание поля → `ALTER TABLE ADD COLUMN` + перезагрузка реестра ORM; поле становится first-class: типы, FK, индексы, домены, computed (safe_eval).
- Смена типа поля запрещена (drop + recreate), rename = `ALTER TABLE RENAME COLUMN`.
- Есть компромиссный «sparse»-режим: `serialization_field_id` — упаковка полей в один serialized (JSON-подобный) столбец, «EAV в блобе» с типизированными аксессорами.

Плюсы против классического EAV: типобезопасность на уровне БД, индексы, отсутствие N+1 join'ов, поля участвуют в поиске/группировке. Минус: schema evolution per-tenant, «эмерджентная» схема (сложнее reasoning при апгрейдах).

### 1.5 Известные боли Odoo (что НЕ повторять)

Критично для нас [9]:

1. **Мутабельные налоги × ссылочная модель.** Строка инвойса хранит M2M-ссылку на `account.tax`, а не снапшот параметров. Изменение ставки существующего налога → **тихое изменение сумм на уже проведённых инвойсах** (пересчёт при переоценке/кредит-нотах), битые реконсиляции (github.com/odoo/odoo/issues/196816).
2. **Нет темпоральной валидности**: нет `valid_from`/`valid_to` на налоге. Best practice сообщества — процессный костыль: «не редактируй использованный налог, создай новый “VAT 22% from 2025”, старый архивируй». Есть сторонние аддоны `account_tax_change`, применяющие смену только к черновикам.
3. **l10n-апдейты = живой код, меняющий семантику учёта**: перезагрузка/смена локализации в проде пыталась удалять счета, на которые есть ссылки (traceback'и, ручная чистка); рекомендация партнёров — «относиться к l10n-обновлению как к миграции учёта со staging-регрессом», пиновать версии per-tenant [9].

---

## 2. ERPNext (Frappe)

### 2.1 Chart of Accounts и налоговые мастера

- **CoA** = DocType `Account`, дерево **nested set** (`lft`/`rgt`, `parent_account`, `is_group`, `root_type`, `account_type` — Tax/Bank/Receivable...). Страновые CoA — **JSON-шаблоны**, выбираются при создании Company (исторически выведены из чартов Odoo) [10][14].
- **Sales/Purchase Taxes and Charges Template** — документные шаблоны: строки {type: On Net Total / On Previous Row Total / Actual; rate; account}. Налог всегда привязан к счёту ГК [11].
- **Item Tax Template** — переопределение на уровне товара (книги всегда 9% и т.п.).
- **Tax Category** — классификатор партнёра/адреса/товара (Domestic, Export, Government...).
- **Tax Rule** — оркестратор: условия (категория, страна/штат billing/shipping, группы, компания) → выбор шаблона. First-match по приоритету. Item-level и document-level решаются раздельно и мёржатся в таблице налогов документа [10][12].
- **Regional overrides** — код-хуки per-country: `regional_overrides` в hooks.py подменяют функции пайплайна (`update_itemised_tax_data`) для Италии/ОАЭ и т.д. [10][15]. Т.е. чистой «локализации данными» не хватило — понадобился слой страновых код-хуков.

### 2.2 Custom DocType / Custom Field

Метадата-оверлей, не форк схемы [16]: базовый DocType (vendor) + `Custom Field` (аддитивные поля) + `Property Setter` (патч свойств) + Customize Form (UI) + **fixtures** (экспорт метазаписей в JSON внутри app для версионирования и раскатки). Runtime-схема = merge при `frappe.get_meta`.

Слабости: эмерджентная схема (реальную модель надо собирать в голове из 4 источников), дрейф между окружениями без дисциплины fixtures, оверлей хорош для аддитивных изменений и плох для смены бизнес-семантики.

### 2.3 Боли ERPNext (что НЕ повторять)

[17]:
- **GL = online-пересчёт по сырому леджеру на каждый отчёт** — O(N) на клик; при 1000 инвойсов/день отчёт клиента ~5 минут через несколько месяцев; костыль Period Closing Voucher. Урок: **нужны материализованные проекции/агрегаты**, деривируемые и пересобираемые.
- **Cancel + Amend** вместо иммутабельности: отмена документа отменяет GL-записи задним числом — неприемлемо для закрытых периодов/аудита. Урок: только сторно (наше решение уже совпадает).
- **Хрупкий налоговый движок**: копеечные расхождения округления (per-line vs per-document), сбои выбора при >2 item tax templates, VAT-inclusive конфиги легко дают неверные итоги.
- **Дерево-only CoA**: nested set тяжело реструктурировать на живых данных; нет параллельных планов счетов (statutory vs management) — люди хачат через отдельные компании/дименсии.

---

## 3. Tryton — единственный с честной темпоральностью налогов

Ключевая находка: **Tryton нативно поддерживает даты действия налогов** [18][19]:

- `Tax` имеет date range: «date range can be used to restrict when a tax applies» (docs.tryton.org, modules-account/design/tax).
- Инфраструктурно — **`PeriodMixin` / `ActivePeriodMixin`**: добавляют start/end даты любой модели и делают запись «активной» только внутри периода относительно контекстной даты. Расчёт налога берёт только записи, чей период покрывает дату операции.
- Паттерн смены ставки: **не редактировать историю — добавить новую запись** с новой датой начала; старая остаётся для старых периодов. Будущие ставки заводятся заранее и включаются автоматически.
- **Tax Rule** (аналог fiscal position): линии подстановки налога с условиями party/country/**date range** — темпоральность и на уровне правил («с 01.01 по 30.06 заменять стандартный НДС на пониженный»).
- Tax Codes (агрегация для отчётности) тоже датируются — раскладка отчёта может эволюционировать, не ломая старые отчёты.
- Модульность: ядро `TaxableMixin`, страновые модули = шаблоны налоговых деревьев + датированные истории ставок.

**Вывод:** Tryton доказывает, что темпоральная модель налогов реализуема в реляционной ERP малыми средствами (mixin с периодом + контекстная дата + правило «append, not edit»). Берём как базовый паттерн, но углубляем до битемпоральности (см. §7).

---

## 4. Plain-text accounting (beancount / hledger) — журнал как истина

Принципы [20]:

| Принцип | Суть |
|:---|:---|
| Append-only журнал | Единственный канон — упорядоченный список проводок; исправления = новые записи, никогда не in-place |
| Балансы деривируемы | Ни одной хранимой таблицы балансов; любой баланс = чистая функция от журнала (event sourcing: проекция над стримом) |
| Директивы в том же корпусе | open/close счетов, commodities, цены, опции — «схема» живёт рядом с данными, self-describing |
| Жёсткая двойная запись на границе парсинга | Beancount отвергает несбалансированные транзакции при загрузке; 5 типов счетов — инвариант |
| Diff-friendly / VCS | Текст → git-история = non-repudiable audit trail |

Почему модель сильная: минимальная поверхность коррупции данных (одно каноническое представление), детерминизм и воспроизводимость (журнал + версия движка → всегда те же отчёты), проекции disposable и пересобираемы, независимые парсеры повышают доверие. Родство с Amazon QLDB (append-only tamper-evident journal) [20].

**Для Axioma:** наше решение «append-only JournalEntry + сторно-only» уже совпадает. Добавить из PTA:
1. **балансы = проекции**, которые можно снести и пересчитать из журнала (self-healing, чинит класс багов «агрегат разошёлся с леджером»);
2. **hash-chain / контрольные суммы** журнала для tamper-evidence (аудит, 54-ФЗ доверие) `[UNVERIFIED — как норматив; как техника подтверждено QLDB-прецедентом]`;
3. директива **`open`/`close` счёта с датой** — темпоральность самого плана счетов;
4. **balance assertions** (утверждение «на дату D баланс счёта = X») как встроенный механизм сверки с внешним миром (банк, инвентаризация).

---

## 5. Firefly III и Medusa — малые, но полезные модели

### 5.1 Firefly III [21]

- **Journal → ровно 2 transaction rows** (source −, destination +): «двойная запись» с жёсткими ограничениями (withdrawal: 1 источник → N расходных; deposit: N источников → 1 актив; transfer: 1→1). Splits живут внутри журнала, сумма splits = итог журнала. Урок: **упрощённая 2-legged модель быстро упирается в потолок** (зарплата с удержаниями не выражается одним документом) — для Axioma только полноценный multi-leg journal.
- **Budgets = envelope-модель**: таблица `budget_limits` (budget_id, start_date, end_date, amount, currency) — лимит per-период per-валюта; потрачено/осталось — деривируется. Чистый, компактный паттерн для бюджетов AiFina.
- **Разделение осей классификации**: category (природа траты) ≠ budget (лимит) ≠ tags (произвольные фасеты) — три ортогональные оси, не сваленные в одну. Берём как принцип.
- **Rule engine данными**: rule groups → rules (ordered) → triggers (strict/any) + actions (set category/budget/tags, изменить счёт, конвертировать тип), stop-processing. Прецедент декларативной автокатегоризации — прямо ложится на AI-категоризацию AiFina (AI предлагает — движок правил применяет).
- Piggy banks: soft-бакеты поверх счёта, сумма аллокаций ≤ реального баланса.

### 5.2 Medusa.js tax module [22]

Компактная современная модель: **TaxRegion** (иерархия parent→child: страна → провинция, наследование + combinable-ставки) → **TaxRate** (несколько на регион, default + flags: tax-inclusive и т.п.) → **TaxRateRule** (`reference` + `reference_id`, напр. product_type=X → спец-ставка). Плюс **provider per region** — runtime-расчёт делегируем плагину (свой или Avalara).

Урок: разделение «декларативный контент (region/rate/rule)» vs «вычислитель (provider-плагин)» — хорошая рамка для Axioma: контент-пакеты + расчётный движок в finance-модуле + возможность подменить вычислитель плагином.

---

## 6. Доставка налогового контента: прецеденты «регуляторный контент как данные»

| Система | Механизм | Темпоральность | Уроки |
|:---|:---|:---|:---|
| Odoo l10n | Модуль кода+CSV, ставится/обновляется как код | Нет; апдейт может ломать живые данные | Контент нельзя мешать с кодом движка; апдейт = миграция с регрессом [7][9] |
| ERPNext regional | JSON CoA + fixtures + код-хуки per-country | Нет | Чисто данными не обошлись — предусмотреть страновые хуки, но узкие [10][15] |
| **Avalara / Vertex / Sovos** | **Tax content as a subscription**: API реального времени ИЛИ batch content feeds (rate tables, jurisdiction maps, taxability matrices) с delta-фидами/чейндж-логами | **Да: effective-from/to на каждой ставке и правиле, future-dated записи публикуются заранее** | Эталон нашей модели «облачная подписка на налоговый контент» [23] |
| Avalara и др.: юрисдикции | Многоуровневая модель country→state→county→city→special district, геокодирование до «rooftop accuracy», версионируемые границы | Да (границы тоже темпоральны) | «Зоны актуальности» = отдельная темпоральная сущность-справочник [23] |

Архитектурный паттерн вендоров (подтверждён): ingest законодательства → нормализация в каноническую схему {юрисдикция, период действия, scope, ссылка на норму} → версионирование + time-travel → доставка API/фиды/дельты [23]. Это ровно «регуляторный CDC-стрим» — модель для облачного контент-сервиса AiFina/AiResto (RegHub-совместимо: контент-пакеты как артефакты дистрибуции).

---

## 7. Грунтовка требования: реальная вариативность РФ

Российская специфика подтверждает необходимость зон и темпоральности (2025–2026) [24]:

- **УСН**: федеральные 6/15%, регионы снижают до 1–6% / 5–15%; разброс «доходы» между регионами до 6× (Мск. обл. 1% vs без льгот 6%); с 2026 право региона снижать ставку привязано к правительственному перечню видов деятельности (425-ФЗ, расп. 4176-р) + условия входа (70–80% профильной выручки, лимиты дохода, аккредитации).
- **ПСН**: потенциальный доход дифференцируется **по муниципальным образованиям** (ст. 346.43 НК) — та же деятельность в райцентре и селе отличается в разы.
- **Торговый сбор**: только Москва, ставки по видам торговли **и административным округам**, ежегодная индексация дефлятором (2026: ×2,165).
- **Налоговые каникулы**: 0% для новых ИП — только где принят региональный закон, разные ОКВЭД/сроки/лимиты, рамка до 31.12.2026.

⇒ Модель правила обязана поддерживать минимум: `юрисдикция (страна→субъект→муниципалитет→спец-зона ТОР/ОЭЗ) × налоговый режим × вид деятельности (ОКВЭД-селектор) × условия применимости (доля выручки, лимиты, статус) × период действия`. «Средние по стране» ставки системно ошибочны [24].

### Битемпоральный паттерн (best practice под это требование) [25]

Двe независимые оси времени:
- **business/valid time** (`valid_from`/`valid_to`) — когда правило юридически действует;
- **system/transaction time** (`sys_from`/`sys_to`) — когда система об этом узнала (законы принимают задним числом!).

Практики: `[from, to)` полуинтервалы; sentinel `9999-12-31` вместо NULL; **никаких флагов `is_current`** — текущесть деривируется; exclusion constraint на непересечение периодов по натуральному ключу (в PG — GiST по daterange; в SQLite — проверка в движке: `[VERIFIED V2 2026-07-07 — в SQLite действительно нет exclusion constraints и range-типов, эмулировать триггером/кодом приложения]`); юрисдикции сами темпоральны (границы меняются); правки только append (закрыть `sys_to` старой версии, вставить новую); расчётный прогон фиксирует timestamp и версии использованных правил → воспроизводимость «как считали тогда». Прецеденты: SAP condition records (validity dates + нормализация перекрытий), payroll effective dating [25].

---

## 8. Итоговая таблица: паттерн → источник → берём/не берём → почему

| # | Паттерн | Источник | Вердикт | Почему |
|:--|:---|:---|:---|:---|
| 1 | Налог как декларативная конфигурация: amount_type (percent/fixed/division/group), price_include, каскад-флаги, children + sequence | Odoo account.tax | ✅ **Берём** | Покрывает НДС-в-цене, каскады, составные налоги данными без кода; проверено 15+ лет |
| 2 | Repartition lines: распределение базы/налога по счетам + теги отчётности, раздельно invoice/refund | Odoo | ✅ **Берём** | Проводки и налоговая отчётность конфигурируются данными; теги = строки декларации |
| 3 | Fiscal position как «фильтр по зоне + подстановка налога/счёта» | Odoo, Tryton Tax Rule | ✅ Берём с усилением | Идея верна; усиливаем датами действия (Tryton) и полноценным справочником юрисдикций (Avalara) |
| 4 | Ссылка документа на мутабельный налог без снапшота | Odoo | ❌ **Отвергаем** | Главный анти-паттерн: правка ставки тихо меняет историю; вместо этого — версии правил + снапшот применённого расчёта в JournalEntry |
| 5 | Локализация = контент-пакет данных (CSV/JSON), отдельный от движка | Odoo l10n (v17+), ERPNext regional CoA | ✅ Берём, но контент ≠ код | Odoo сам мигрировал к «данные в файлах»; у нас контент-пакеты версионируются и доставляются как данные (RegHub), никогда не исполняются |
| 6 | Апдейт локализации как установка кода, мутирующего живой учёт | Odoo l10n | ❌ Отвергаем | Прод-инциденты (удаление счетов со ссылками); у нас апдейт контента = append новых версий правил, старые нетронуты |
| 7 | Темпоральные налоги: date range на Tax + ActivePeriodMixin + «append новую запись, не редактируй» | **Tryton** | ✅ **Берём как ядро** | Единственная OSS-ERP с честной темпоральностью; расширяем до битемпоральности (законы задним числом) |
| 8 | Битемпоральность (valid time + system time), `[from,to)`, без is_current, exclusion constraints | Fowler, SAP condition records, XTDB [25] | ✅ Берём для tax_rule/jurisdiction | РФ-реальность: правки задним числом; воспроизводимость «как считали на дату прогона» |
| 9 | Иерархия юрисдикций как отдельная темпоральная сущность (country→region→municipality→special zone) | Avalara jurisdiction model, Medusa TaxRegion | ✅ **Берём** | «Зоны актуальности» = справочник с parent_id + периодами; правила вешаются на самый специфичный узел, fallback вверх по дереву |
| 10 | Tax content as a subscription: effective-dated фиды, future-dated записи заранее, delta/changelog | Avalara/Vertex/Sovos | ✅ Берём как модель облачного сервиса | Прецедент монетизации: «регуляторный контент по подписке» — фича AiFina/AiResto и канал RegHub |
| 11 | Условия применимости правила как декларативный селектор (вид деятельности, статус, лимиты, доля выручки) | ERPNext Tax Rule/Category, Medusa TaxRateRule (reference/reference_id), РФ-реальность | ✅ Берём | УСН-льготы и ПСН невыразимы одной ставкой; селектор = данные, вычислитель — в движке |
| 12 | Append-only журнал = единственный канон; балансы только деривируемые проекции (пересобираемые) | beancount/hledger, QLDB | ✅ **Берём** (усиливает принятое решение) | Ликвидирует класс багов «агрегат разошёлся»; проекции disposable; + hash-chain для tamper-evidence |
| 13 | Balance assertions (сверка «на дату D баланс = X» как данные) | beancount | ✅ Берём | Встроенная сверка с банком/инвентаризацией; дешёвый механизм доверия для МСБ |
| 14 | open/close счёта с датой (темпоральный план счетов) | beancount, Tryton | ✅ Берём | CoA тоже живёт во времени; запрет проводок вне периода жизни счёта |
| 15 | Cancel + Amend (отмена документа задним числом) | ERPNext | ❌ **Отвергаем** | Ломает закрытые периоды и аудит; у нас только сторно (решение уже зафиксировано) |
| 16 | Online-пересчёт отчётов по сырому леджеру без агрегатов | ERPNext GL | ❌ Отвергаем | O(N) на каждый отчёт, минуты на отчёт при росте; вместо — материализованные проекции с инвалидацией от журнала |
| 17 | 2-legged журнал с ограничениями типов (withdrawal/deposit/transfer) | Firefly III | ❌ Отвергаем | Не выражает зарплату/эквайринг/расщепление платежа; только multi-leg двойная запись |
| 18 | Envelope-бюджеты: budget_limits (budget, period, amount, currency), spent — деривируется | Firefly III | ✅ Берём для AiFina | Компактно, темпорально по построению, проверено |
| 19 | Ортогональные оси классификации: category ≠ budget ≠ tags | Firefly III | ✅ Берём | Не смешивать природу/лимит/фасеты в одном поле; AI-категоризация вешается на каждую ось независимо |
| 20 | Декларативный rule engine (triggers/actions, ordered groups, stop-processing) для автокатегоризации | Firefly III | ✅ Берём | AI (через MCP) генерирует правила-данные, движок применяет детерминированно — вписывается в tier-политику MCC |
| 21 | Кастомные поля = реальные колонки + реестр метаданных (не EAV) | Odoo ir.model.fields | ⚠️ Частично | Для Drift/SQLite runtime-DDL болезненно; для Axioma лучше: типизированный extension-слой (JSON-колонка + декларации типов в метаданных + генерируемые индексы) — «serialized sparse»-компромисс Odoo как ориентир. Решение — на этапе схемы |
| 22 | Метадата-оверлей (Custom Field + Property Setter + fixtures) | ERPNext/Frappe | ⚠️ Частично | Берём идею «кастомизации версионируются и раскатываются как данные (fixtures)»; отвергаем эмерджентную схему из 4 источников — один явный реестр расширений |
| 23 | Классический EAV | (анти-паттерн, общепризнан) | ❌ Отвергаем | Нет типобезопасности, N+1, нечитаемые запросы; оба лидера (Odoo/ERPNext) его избегают |
| 24 | Nested set (lft/rgt) для дерева CoA | ERPNext | ❌ Отвергаем | Дорогая реструктуризация живого дерева; брать closure table или materialized path (+ темпоральность узлов) |
| 25 | Провайдер-плагин расчёта налога per-зона (декларативный контент отдельно от вычислителя) | Medusa | ✅ Берём | Контент-пакеты + встроенный вычислитель finance-модуля + возможность подмены через плагин AxiomaContext |
| 26 | Страновые код-хуки (regional_overrides) | ERPNext | ⚠️ Ограниченно | Признать честно: 100% «локализации данными» не бывает (e-invoicing, спец-округления); но хуки — только в плагинах через AxiomaContext, узкие контракты, не патчи ядра |

---

## 9. Решения, влияющие на дизайн БД Axioma (синтез)

1. **Ядро налоговой модели**: `jurisdiction` (темпоральное дерево: страна→субъект→муниципалитет→спец-зона) + `tax_rule` (битемпоральная: valid_from/to + sys_from/to, non-overlap по натуральному ключу) + декларативный селектор применимости (режим, ОКВЭД, статус, лимиты) + расчётная конфигурация в духе Odoo (amount_type, каскад-флаги, repartition→счета/теги).
2. **Иммутабельность применённого расчёта**: JournalEntry хранит **снапшот** применённых правил (id версии правила + фактические параметры) — история не зависит от будущих правок контента. Прямой ответ на боль Odoo #196816.
3. **Контент-пакеты**: налоговый/регуляторный контент — версионируемые data-пакеты (append-only версии правил), доставка по облачной подписке с delta-фидами и future-dated записями (модель Avalara), дистрибуция через RegHub. Контент никогда не исполняется как код; страновые вычислительные особенности — только узкие плагин-хуки.
4. **Проекции**: балансы/остатки/отчёты — только деривируемые материализованные проекции от журнала, disposable и пересобираемые; + balance assertions и hash-chain журнала.
5. **Расширяемость**: не EAV и не runtime-DDL; типизированный extension-слой (JSON + реестр деклараций типов + генерируемые индексы), кастомизации версионируются как данные (идея fixtures). Тонкости — в задаче проектирования схемы.
6. **CoA**: closure table / materialized path вместо nested set; счета с датами open/close.

---

## Источники

1. https://www.odoo.com/documentation/18.0/sv/developer/reference/standard_modules/account/account_tax.html — Odoo 18 account.tax reference
2. https://www.odoo.com/documentation/18.0/sv/developer/reference/standard_modules/account/account_tax_repartition.html — Odoo 18 repartition lines
3. https://github.com/odoo/odoo/blob/18.0/addons/account/models/account_tax.py — исходник account_tax.py
4. https://app.primacyinfotech.com/blog/our-blog-1/taxation-odoo-180-documentation-primacy-infotech-17 — обзор налогообложения Odoo 18
5. https://mergebot.odoo.com/odoo/odoo/pull/222172 — PR по tax engine (repartition/refund)
6. https://www.odoo.com/documentation/18.0/sv/developer/reference/standard_modules/account/account_fiscal_position.html — Odoo 18 fiscal position reference
7. Odoo 17/18 chart template refactor: developer docs (models/template_xx.py, data/template/*.csv) — синтез Perplexity по официальной документации Odoo 17/18 (страница загрузки локализаций)
8. https://github.com/odoo/odoo/issues/44705 + https://www.odoo.com/forum/help-1/add-custom-fieldcolumn-using-api-call-in-odoo-136608 — ir.model.fields / кастомные поля
9. https://github.com/odoo/odoo/issues/196816 (пересчёт posted invoices при смене ставки), https://www.reddit.com/r/Odoo/comments/1h7as3d/tax_rate_change_in_country_how_to_reflect_in_odoo/ , https://apps.odoo.com/apps/modules/16.0/account_tax_change , https://github.com/odoo/odoo/issues/42726 — боли темпоральности/l10n
10. https://deepwiki.com/frappe/erpnext/2.3-chart-of-accounts-and-tax-setup — ERPNext CoA & tax setup
11. https://prilk.frappe.cloud/docs/erpnext/tax-templates — ERPNext tax templates
12. https://docs.frappe.io/erpnext/user/manual/en/tax-category — Tax Category
13. https://docs.frappe.io/erpnext/regional/regional-chart-of-accounts — региональные CoA
14. https://cloud.casesolved.co.uk/docs/guidelines-for-contributing-regional-localisation — гайд локализаций ERPNext
15. https://www.linkedin.com/pulse/understanding-erpnext-tax-calculation-developers-guide-fawaz-alhafiz-e2rxf — пайплайн расчёта налогов ERPNext + regional_overrides
16. https://docs.frappe.io/framework/user/en/basics/doctypes/customize — Frappe Customize Form / Custom Field / Property Setter / fixtures
17. https://discuss.frappe.io/t/most-report-in-erpnext-takes-about-5-to-minutes-to-run-when-database-in-1-year-old/162379 , https://github.com/frappe/erpnext/issues/47652 , https://github.com/frappe/erpnext/issues/6954 , https://github.com/frappe/erpnext/issues/4829 , https://discuss.frappe.io/t/tax-calculations-based-on-item-tax-template/158422 , https://www.convergenix.ng/post/why-many-finance-teams-struggle-with-erpnext-and-how-it-hurts-their-financial-reporting — боли ERPNext
18. https://docs.tryton.org/7.0/modules-account/design/tax.html — Tryton tax design (date range on tax)
19. https://docs.tryton.org/7.6/modules-account/reference.html — Tryton account reference (PeriodMixin/ActivePeriodMixin)
20. https://www.ciotechcentral.com/how-does-amazon-qldb-handle-transaction-processing-and-validation-and-what-are-the-benefits-of-this-approach/ — append-only journal (QLDB) + синтез принципов beancount/hledger (официальные докы beancount/hledger)
21. https://docs.firefly-iii.org/explanation/financial-concepts/transactions/ , https://docs.firefly-iii.org/how-to/firefly-iii/features/rules/ , https://databasesample.com/database/firefly-iii-database , https://docs.firefly-iii.org/how-to/firefly-iii/finances/piggy-banks/ — модель Firefly III
22. https://docs.medusajs.com/resources/commerce-modules/tax/tax-region , https://docs.medusajs.com/resources/commerce-modules/tax/tax-rates-and-rules — Medusa tax module
23. https://developer.avalara.com/products/avalara-tax-content/ , https://www.avalara.com/us/en/products/sales-and-use-tax.html , https://www.vertexinc.com/resources/resource-library/numbers-2024-us-sales-tax-rates-and-rules-changes , https://tax.com/indirect-tax/ratepoint/ , https://www.taxwire.com/tax-engine-api — tax content as a service
24. https://sberbusiness.live/publications/izmeneniye-nalogov-v-2026-godu , https://buh.ru/news/vprave-li-regionalnye-vlasti-ustanavlivat-raznye-stoimosti-patentov-dlya-kazhdogo-rayona.html , https://aktbuh.ru/pravo/sbor-za-torgovliu-v-moskve-2026-defliator-minekonomrazvitiia-i-raschet-po-koeffitsientu , https://fintop.expert/blog/finansy/nalogovye-kanikuly-dlya-ip-v-2026-kak-poluchit-i-ne-upustit-lgoty/ — вариативность налогов РФ по регионам/муниципалитетам
25. https://martinfowler.com/articles/bitemporal-history.html , https://xtdb.com/blog/building-a-bitemp-index-1-taxonomy , https://help.sap.com/docs/SAP_ERP/7185b98d5aac4a4399328fadbbe43ec3/0d8dc95360267214e10000000a174cb4.html , https://userapps.support.sap.com/sap/support/knowledge/en/2499153 — битемпоральность / SAP condition records

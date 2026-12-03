---
title: "U8 — Мульти-страновость, мультивалютность, i18n: глобальные ERP-паттерны"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, i18n, l10n, multi-currency, multi-country, ias21, iso4217, iso6523, odoo, erpnext, sap, fiscalization]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U8_multi_country_i18n.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U8_multi_country_i18n.md"
archive_git_blob: ce36e3becb7b7ab9a14a4c5a2aee6bda84698440
---

# U8. Мульти-страновость, мультивалютность, мультиязычность — state of art

> Research для Фазы 07 (Internationalization). Три параллельных RAG-прохода (Perplexity,
> 2026-07-07): (A) мультивалютный учёт, (B) i18n/l10n в ERP и Flutter, (C) страновые
> локализации зрелых ERP. Несущие факты — с источниками; невыясненное — `[UNVERIFIED]`.

## TL;DR

1. **Наш `.atcp`-паттерн валидирован индустрией.** Odoo (`l10n_xx` = CSV-данные), ERPNext
   (COA = JSON-файлы, regional apps), SAP (local version = конфигурация) — все сходятся:
   ядро = страно-нейтральный engine, страна = **пакет данных**, зависящий от ядра, не наоборот.
   `.atcp` — то же самое с усилением (подпись TUF + версии + rules-as-data вместо glue-кода).
2. **Мультистрановость в одной инсталляции:** модель Odoo/ERPNext — **org scoped на одну
   страну** (`company.country_id` драйвит country pack), разные страны в одной БД через
   `company_id`-изоляцию. Анти-паттерн — SAP B1 (одна БД = одна страна).
3. **Валюты (IAS 21/ASC 830):** три уровня — transaction (документ) / **functional (per
   юрлицо — факт экономики, не выбор)** / presentation (отчёт). Нога журнала хранит **обе**
   суммы (transaction + functional); баланс Σд=Σк проверяется в functional. Практика
   NetSuite/Workday/Acumatica.
4. **ISO 4217 minor units:** экспонента (JPY=0, USD=2, BHD=3) — свойство **валюты, не Money**:
   Money = `{amount:int, currency:code}`, экспонента из справочника валют. Canonical-источник —
   SIX List One XML (`CcyMnrUnts`). Процессоры отклоняются от ISO (Adyen ISK) → слой override.
5. **Курсы:** ключ `(from, to, rate_type, effective_date)` + method(M/D); rate types
   SPOT/CLOSING/HISTORICAL/AVERAGE; хранить только прямые пары к базе, кросс — triangulation
   в runtime. Realized FX (при оплате) ≠ unrealized (на отчётную дату) — разные счета.
6. **Allocation:** largest remainder (Fowler/Betterment «penny-precise»), Σчастей = totalу
   бит-в-бит; rounding-режим — per-domain (tax=half-up, ledger/fx=half-even), точность — per-currency.
7. **Locale = ТРИ ортогональные оси:** `ui_language` (язык интерфейса) / `format_locale`
   (форматы чисел/дат/валют, BCP 47) / `jurisdiction` (страна права — НЕ поле BCP 47).
   Кейс: англоязычный бухгалтер в РФ — en / ru-RU / RU. Валюта учёта — четвёртая
   независимая настройка (functional per org).
8. **i18n данных (справочники):** индустрия ушла к **JSONB locale-map в строке сущности** —
   Odoo 16+ удалил центральную `ir.translation` ради устранения JOIN'ов; сорт/поиск — через
   functional/generated-индексы на язык. Translation-table — fallback для слабых JSON-СУБД.
   UI-статика — ARB/gettext, отдельно от данных.
9. **Flutter i18n:** gen-l10n + ARB + intl (`NumberFormat.currency(locale, name, decimalDigits)`);
   plural/gender = ICU MessageFormat (вложенные plural — ограничение gen-l10n); **динамическая
   поставка локалей из модуля** — кастомный `LocalizationsDelegate.load()` (данные, не код).
   RTL — сильная встроенная поддержка (`Directionality`, `EdgeInsetsDirectional` авто-флип).
10. **RTL/CJK:** закладывать **структурно сейчас** (directional API вместо left/right — почти
    бесплатно при дисциплине с первого дня), **шипить потом** (mirroring-полировка, bidi
    edge-cases). CJK (шрифты-гиганты, kinsoku line-breaking, вертикаль) — отдельный крупный
    откладываемый слой, в MVP-бандл не тащить.
11. **Идентификаторы сторон:** core-ERP страдают от fixed-колонок (Odoo лепит INN/KPP per
    локализация); interop-мир (Peppol/UBL/ISO 20022) решил канонически — **registry
    `(party, scheme, value)` по ISO/IEC 6523 ICD**. ИНН = `scheme=RU_INN`, не колонка.
    Классификаторы деятельности — тем же паттерном: ISIC как pivot, ОКВЭД/NACE/NAICS через
    crosswalk-таблицы (many-to-many, best-fit).
12. **Фискализация:** паттерн «страновой адаптер за общим интерфейсом» подтверждён
    (fiskaltrust: agnostic Queue + country SCU-драйверы; efsta). **Fiscalization (чек,
    онлайн-касса) ≠ e-invoicing (ЭДО, Peppol) — два раздельных слоя.**
13. **Календарь:** SAP 3-слойный эталон — PublicHoliday → HolidayCalendar per jurisdiction
    (ISO 3166-1/-2) → WorkingCalendar; праздники = контент страны, не хардкод.

---

## A. Мультивалютный учёт (детально)

### A.1 Модель валют

| Уровень | Определение | Природа |
|:---|:---|:---|
| Transaction | валюта документа/платежа | факт документа |
| **Functional** | валюта первичной экономической среды юрлица (IAS 21.9–11: валюта цен продаж, регуляторной среды, затрат; вторичные — финансирование, удержание поступлений) | **факт, не выбор**; per юрлицо; может меняться проспективно |
| Presentation | валюта представления отчётности | свободный выбор |

- Книги балансируются в functional; measurement — в ней (IFRS: ifrs.org/ias-21; KPMG Handbook
  Foreign Currency; RSM functional currency determination).
- Нога журнала в зрелых ERP: `{transaction ccy, transaction amount, rate, functional amount}`
  (Workday company vs transaction currency; NetSuite entered+converted). Без transaction-суммы
  невозможны realized/unrealized FX и сверка инвойс↔платёж.
- IAS 21 amendment «Lack of Exchangeability» — эффективен с 2025 (EY IFRS Developments 220).

### A.2 ISO 4217 / Money

- Minor unit = base-10 экспонента: 0 (JPY/KRW/PYG), 2 (USD/EUR), 3 (BHD/KWD/OMR/JOD)
  (en.wikipedia.org/wiki/ISO_4217; iso.org/iso-4217-currency-codes.html).
- Maintenance agency — SIX Financial Information; **List One XML** (`Ccy`, `CcyNbr`,
  `CcyMnrUnts`): six-group.com/…/list-one.xml `[UNVERIFIED — DAM-путь может смещаться]`.
- Money VO = amount(int minor units) + currency code; экспонента — из CurrencySpecification
  (Fowler EAA Money; moderntreasury.com «floats don't work»).

### A.3 Курсы и переоценка

- Таблица: `(currency_from, currency_to, rate_type, effective_date) PK`, `rate`, `method(M/D)`,
  `source` (Oracle EPM; SAP TCURR-триангуляция через EUR; NetSuite base-per-foreign).
- Rate types: initial recognition — SPOT даты транзакции; монетарные статьи на отчётную дату —
  CLOSING; non-monetary at cost — HISTORICAL (не переоцениваются); P&L — AVERAGE (iasplus/IAS 21;
  Moore Global).
- Unrealized (close) → P&L unrealized FX (кроме net investment → OCI/CTA); realized (settlement)
  → P&L realized FX. Раздельные счета.

### A.4 Rounding/allocation

- Точность per-currency (`amount_rounding_precision` в Dynamics/NetSuite currencies).
- Half-even (banker's) — internal/ledger/FX; half-up — customer-facing/налоги; режим —
  контекст домена, кодифицировать + тесты (xbosoft multi-currency testing).
- Largest remainder allocation: floor до minor units → residual → раздача по max remainder,
  детерминированный tie-break (Betterment penny-precise; Fowler allocation proof).

### A.5 Антипаттерны (топ)

Money без currency · сравнение/Σ разных валют без нормализации · float · **single implicit
base в имени колонки** (наш `rub_amount_minor` — учебный случай) · смешение storage/presentation
precision · конверсия без rate/date/source (потеря audit trail) · игнор realized vs unrealized.

---

## B. i18n / l10n (детально)

### B.1 Переводы данных

- **(a) Translation table** `(entity, lang, field, value)` — SQL-сорт/поиск дёшев, JOIN на
  каждое чтение (Oracle multilingual schema design; Odoo ≤15 `ir.translation`).
- **(b) JSONB locale-map в строке** — Odoo 16+ (удалил `ir.translation`: «устранить дорогие
  JOIN»); functional-индексы `((name->>'ru_RU'))` per активный язык; риск в слабых JSON-СУБД
  (dasolo.ai odoo-translated-field-guide; odoo.com forum model-irtranslation).
- **(c) ARB/gettext** — только статика UI, не per-record данные (odoo.com developer/howtos/translations).

### B.2 Три оси locale

BCP 47 (RFC 5646) = `language[-script][-region]` — идентификатор форматирования/языка; данные —
CLDR. **Юрисдикция — не поле BCP 47**, отдельное регуляторное измерение (w3.org/TR/ltli;
learn.microsoft locales-and-languages). Оси ортогональны: ui_language ≠ format_locale ≠
jurisdiction (кейс: en-интерфейс + ru-RU-форматы + юрисдикция RU).

### B.3 Flutter

- gen-l10n + ARB + intl; `NumberFormat.currency({locale, name, symbol, decimalDigits})`;
  ICU plural/select (вложенные — ограничения gen-l10n, flutter/flutter#86906).
- Динамические локали модулей: кастомный `LocalizationsDelegate.load()` — runtime-IO ARB/JSON
  из ассетов/БД; merge в `localizationsDelegates` (docs.flutter.dev/ui/internationalization).
- RTL: `Directionality` авто из locale; `EdgeInsetsDirectional`/`AlignmentDirectional`/
  start-end — авто-зеркалирование; directional-иконки флипаются сами.

### B.4 RTL/CJK

- RTL ломает: hard-coded left/right, bidi-микс (числа/URL в араб. тексте), направленные
  иконки/анимации/жесты; UAX #9 решает только text-level, UI-mirroring — слой приложения
  (unicode.org/tr9; m3.material.io bidirectionality).
- Рекомендация: **structural-ready сейчас** (дисциплина directional API ≈ бесплатно),
  mirroring-шип позже; retrofit = дорогой patchwork (simplelocalize RTL guide).
- CJK: pan-CJK шрифты (Noto CJK) — размер/Han-unification/lang-теги; kinsoku line-breaking;
  вертикаль = «вторая система раскладки». Отдельный откладываемый слой.

### B.5 Деньги в UI

- Decimals — из ISO 4217 (не из locale!); позиция символа/сепараторы/негативы — из
  CLDR-паттернов locale (`¤#,##0.00`); accounting-формат (скобки) для финтаблиц
  (cldr.unicode.org number-currency-formats).
- Неоднозначные символы ($ = USD/CAD/AUD; kr = SEK/NOK/DKK) → в мультивалютной среде
  предпочитать ISO-код (`USD 100`) (Oracle i18n guidelines).
- Разные валюты в одной таблице: right-align + tabular + код валюты на значение или
  отдельной колонкой; НЕ форсить одинаковые decimals.

---

## C. Страновые локализации ERP (детально)

### C.1 Odoo — эталон country-pack-as-data

- `l10n_xx` = CSV-шаблоны (`account.account`, tax groups, fiscal positions) + тонкий glue;
  зависит от generic `account`, не наоборот (odoo.com developer/howtos/accounting_localization).
- **Statutory reports — отдельный модуль `l10n_XX_reports`** (офиц. правило); e-invoicing —
  третий (`l10n_mx` / `l10n_mx_reports` / `l10n_mx_edi`).
- Мультистрановость: «each company … can use different fiscal localization modules» —
  одна БД, страны per company (`res.company.country_id` драйвит выбор пакета).

### C.2 ERPNext / SAP B1

- ERPNext: regional module (`erpnext.regional.[country]`) + country-apps с fixtures;
  COA = JSON-файлы `verified/`; Company scoped на страну; «одна Company на страну» —
  рекомендуемый паттерн.
- SAP B1: local version привязан к company **database** — одна БД = одна страна
  (анти-паттерн для нас; community.sap.com B1 localizations).
- SAP ECC/S4: COA 3 типов — operating / country (statutory, маппинг через alternative
  account number) / group (консолидация) — ценно для мульти-страновой отчётности.

### C.3 Идентификаторы: registry-паттерн

- Peppol BIS/UBL/ISO 20022: party identifier = **value + schemeID из ISO/IEC 6523 ICD**
  (`0208:0123456789`); VAT — с country-префиксом (docs.peppol.eu/poacc/billing/3.0;
  tickstar party-identifiers).
- Core-ERP fixed-колонки (Odoo `vat`+`company_registry`+INN/KPP/OGRN per локализация;
  SAP Tax Number 1/2 + typed identification tab) — маппятся в registry без потерь.
- Классификаторы: ISIC (UN) = pivot; NACE = ISIC на 2-зн. уровне; NAICS↔ISIC crosswalk
  (ONS/UN/Eurostat correspondence tables, many-to-many best-fit); OpenCorporates хранит
  `(code, scheme)` + ISIC-канон. ОКВЭД построен на NACE Rev.1 → ОКВЭД→NACE→ISIC
  `[UNVERIFIED — конкретика ОКВЭД↔NACE crosswalk]`.

### C.4 Календарь

SAP: PublicHoliday → HolidayCalendar per jurisdiction (country/state/city) → FactoryCalendar
(week-pattern + ссылка); ERPNext Holiday List (country+subdivision, python-`holidays`);
workalendar — registry по ISO 3166-1/-2. РФ-переносы = override-записи контента.

### C.5 Фискализация

- fiskaltrust (open-source middleware, эталон): единый POS-API на всех рынках; receipt с
  jurisdiction-agnostic case-полями (`ftReceiptCase`/`ftChargeItemCase`/`ftPayItemCase`);
  два слоя — **Queue (agnostic ядро)** + **SCU (страновой/девайсный драйвер)**: DE TSE,
  AT RKSV, … (github.com/fiskaltrust/middleware; docs.fiskaltrust.cloud).
- Ландшафт без универсального стандарта: hardware-принтеры (PL/BG), OFD-онлайн (RU 54-ФЗ),
  TSE/TSS (DE), certified software (PT/FR), SAF-T (OECD), e-invoicing (Peppol/SDI/ViDA)
  (en.wikipedia.org/wiki/Fiscalization).
- **Fiscalization ≠ e-invoicing** (Pavic): чек-уровень/устройства/offline-fallback vs
  invoice lifecycle/Peppol/ЭДО — держать раздельными слоями; SAF-T — третий адаптер
  на reporting.

---

## Верификация

Каждый из трёх проходов выполнялся с live-RAG (Perplexity native MCP, 2026-07-07), несущие
факты подтверждены первоисточниками (IFRS/IAS Plus/KPMG; ISO/SIX; Odoo/Frappe/SAP docs;
Peppol BIS; fiskaltrust repo; CLDR/Unicode; Flutter docs). Остаточные `[UNVERIFIED]`:
(1) точный DAM-URL SIX List One (путь смещается — резолвить со страницы data-standards);
(2) привязка версии intl к конкретному Flutter SDK; (3) crosswalk ОКВЭД↔NACE (направление
верно — ОКВЭД родом из NACE Rev.1, конкретные таблицы соответствия добыть при контент-инжиниринге
второй страны); (4) Nager.Date API-эндпоинт (из памяти модели). Ни один не несущий для решений Фазы 07.

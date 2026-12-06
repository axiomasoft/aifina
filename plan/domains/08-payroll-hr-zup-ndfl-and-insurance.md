# Домен 08: Зарплата, Кадры (ЗУП), НДФЛ 2026+, Страховые взносы и Зарплатная тайна

> **Статус:** `AiFina 2.0 Domain Specification` (синхронизировано с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [Spec v2/02](../specs/v2/02-universal-tax-engine-and-packs.md))
> **Замороженные решения:** `ADR-047 .. ADR-051` ([07-payroll-hr-zup-and-ndfl.md](../decisions/07-payroll-hr-zup-and-ndfl.md)), `ADR-001 .. ADR-005` ([01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md)), `ADR-017 .. ADR-020` ([03-metadata-ledger-and-zero-reposting.md](../decisions/03-metadata-ledger-and-zero-reposting.md)), реестр [DECISIONS.md](../DECISIONS.md).
> **Сквозные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [S02-e2e-accounting-tax-and-ecosystem-flows.md](../specs/S02-e2e-accounting-tax-and-ecosystem-flows.md), [S03-contracts-rest-wire-mcp-atcp-and-finbridge.md](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md), [S04-access-personas-sod-and-3plane-licensing.md](../specs/S04-access-personas-sod-and-3plane-licensing.md), [S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md).
> **Инварианты:** `0 float/double` (`aifina-ci L01`), `0` страновых токенов в `crates/aifina-tax` (`L03`), `0` `UPDATE/DELETE` темпоральных/финансовых регистров, Префиксные ULID (`pty_...`, `pay_...`), `INV-SEM-2`, `FORCE ROW LEVEL SECURITY`.

---

## §1. Владение модулей и безмиграционный рост (M1 Core Lite → Phase 11 Conf ZUP)

Архитектура домена исключает разрыв между упрощённой зарплатой в бухгалтерии (аналог 1С:БП 3.0) и отдельным ЗУП (аналог 1С:ЗУП 3.1), обеспечивая переход с 1–30 сотрудников до холдинга с **`0` DDL-миграций** (`ADR-047`).

### 1.1. Матрица владения модулями

| Модуль / Крейт | Физический путь и фаза | Зона владения | Лицензирование и ограничения |
| :--- | :--- | :--- | :--- |
| **`configs/payroll` (Stage 1 — Lite)** | `configs/payroll/` (режим `payroll_lite`, чистый Rust `#![forbid(unsafe_code)]`, **M1 Core / Phase 03**, поверх `crates/aifina-{org, parties, ledger, tax}`) | Кадровое ядро (`hr_person`, `hr_employment`, `hr_department`, `hr_position`, `hr_order`, `hr_efs1_outbox`), расчёт окладов, аванса за 1–15 число, разовых премий, ГПХ, выплат самозанятым (НПД со стоп-гейтом API ФНС и 24-мес. мораторием ст. 6 ФЗ-422) и идемпотентный импорт `ОтражениеЗарплатыВБухучете` из 1С:ЗУП 3.1 | Входит в базовый слот `slot = 'app:accounting'` (`EntitlementPort` в `crates/aifina-ports`); с первого дня пишет в целевую схему `pay_calc_register` |
| **`configs/payroll` (Stage 2 — Full ZUP)** | `configs/payroll/` (канон `conf-payroll-hr`, **Phase 11**, Уровень 8 DAG, `.afpkg`: Rust + Studio 2.0 YAML) | Полный ЗУП: матрица вытеснения `.atcp`, сменные/вахтовые графики и суммированный учёт, СОУТ и северный стаж, `AverageEarningsCalculator` (ПП № 540 / № 922), `RetroCalculationEngine` (ст. 137 ТК РФ), СЭДО СФР, двухконтурный резерв `96.01` и `GarnishmentWaterfallEngine` | Активируется слотом `slot = 'conf:payroll_zup'` в `Tariffler` / `.axlic` с **`0` `ALTER TABLE`** поверх истории Stage 1 |
| **`crates/aifina-tax`** (Universal Tax Core) | `crates/aifina-rs/crates/aifina-tax/` (Уровень 3 DAG, `#![forbid(unsafe_code)]`, [Spec v2/02](../specs/v2/02-universal-tax-engine-and-packs.md)) | Универсальные шкалы (`MarginalSchedule`, `SplitBaseSchedule`, `WindowedSliceSchedule`), накопители `tax_threshold_state` / `tax_payer_state`, битемпоральный резолвер правил, рантайм Google CEL (`cel-interpreter`), крипто-загрузчик `.atcp` v2 (SHA-256 + Ed25519) | **`0` страновых токенов, ставок, лимитов ЕПБ/МРОТ и КБК в ядре (`aifina-ci L03`)**; рациональные ставки `(rate_num, rate_den)` + явный `RoundingMode` (без `Default`); полный `EvaluationTrace` |
| **`packs/ru`** (RU Statutory Pack) | `packs/ru/{atcp, wasm, connector}` (вне Core SDK, Уровень 8 DAG) | `ru.atcp`: версионированные `PayComponentSpec` (матрица вытеснения и DAG надбавок), шкалы НДФЛ/СВ 2026–2027, перечень ОКВЭД № 4125-р, МРОТ/ЕПБ, ПМ, производственный календарь и блокирующие КС на Google CEL; `packs/ru.wasm`: сборка XML `6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1` и банковских реестров ЭОИ `3.6 / 3.7`; `packs/ru/connector`: СЭДО СФР / ТКС / КриптоПро `CryptoProvider` + МЧД 003 через Outbox и `HumanActorProof` | 4-ролевая TUF-проверка Ed25519 + RFC 8785 JCS в Cloud, On-Prem и Air-Gap; WASI 0.2 sync с batch prefetch в `aifina-wasm-host` (`Wasmtime >= 49.0.3 / 51.x`) |
| **`crates/aifina-authz`** | `crates/aifina-rs/crates/aifina-authz/` (Уровень 1 DAG, `#![forbid(unsafe_code)]`) | Контур `sensitivity = 'executive_payroll'` (`ai_forbidden = true`), `authz_resource_grant` и синхронный `AuditReadObligation` в таблицу `authz_read_audit` | Fail-closed инвариант `Δ1`: запись аудита фиксируется строго до возврата строк ведомости; `0` бизнес-логики в тонких UI-клиентах (`apps/aifina-client`, `apps/aifina-web`) |
| **`crates/aifina-xml-xsd` + `crates/aifina-parser-sandbox`** | `crates/aifina-rs/crates/{aifina-xml-xsd, aifina-parser-sandbox}/` | Тонкая обёртка `<= 200 LOC` над `libxml2` (`NONET`, `0` `DTD`/`NOENT`, `encoding_rs`) внутри `aifina-parser-sandbox` (`bwrap`/`sandbox-exec`/`JobObject`) + shadow CI `uppsala >= 0.12.1` | Офлайн XSD-валидация XML `6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1` и ЭОИ `3.6 / 3.7`; блокирующие КС исполняются в `crates/aifina-tax` через Google CEL из `ru.atcp` |

### 1.2. Единый регистр `pay_calc_register` и матрица вытеснения `.atcp` (`Stage 1 ⊂ Stage 2`)

Все таблицы `hr_*` и `pay_*` ([04-studio-ai-seams-and-configurations-tables.md](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)) разворачиваются в **M1 Core** под защитой `ENABLE` + `FORCE ROW LEVEL SECURITY` по `org_id`. Регистр расчёта `pay_calc_register` имеет двумерную ось времени **`in_period_month × for_period_month`**:
- `in_period_month` (`'YYYY-MM'`) — период регистрации прогона `pay_run`; `for_period_month` (`[for_start_date, for_end_date]`) — период действия начисления; `base_rksn_category` (`'MAIN' | 'STATUTORY_RK' | 'STATUTORY_SN' | 'AVG_RKSN_2006'`); `amount_minor` (`INT64` / `BIGINT`, на проводе строго `{"currency":"RUB","minor":"..."}`).
- На **Stage 1 (`configs/payroll` Lite)** движок работает в режиме `in_period_month == for_period_month`, `is_retro_delta = false`. При включении **Stage 2 (`slot = 'conf:payroll_zup'`)** без миграции схемы активируются декларативная матрица вытеснения `.atcp` (`PayComponentSpec`: приоритет ЭЛН/БиР `100` > Отпуск `80` > Командировка `50` > Оклад `10` + DAG надбавок `NORTHERN_RK`, `NORTHERN_SN`) и `RetroCalculationEngine`, читающий уже накопленную с первого дня 12-месячную историю.

```mermaid
flowchart LR
    subgraph Inputs["Кадры и Табель"]
        HR["hr_person (Temporal) != hr_employment + hr_order"]
        T13["pay_timesheet_t13 (Календарь .atcp / FlexCRM Attendance)"]
        ZUP1C["Внешняя 1С:ЗУП 3.1 (ОтражениеЗарплатыВБухучете)"]
    end

    subgraph Gate["EntitlementPort (aifina-ports)"]
        LIC{"slot == conf:payroll_zup?"}
    end

    subgraph Calc["Единая схема БД (0 DDL-миграций, Rust Core)"]
        Lite["configs/payroll Stage 1 Lite (M1): in_period == for_period"]
        Full["configs/payroll Stage 2 ZUP (Phase 11): Вытеснение .atcp + Retro + СЭДО"]
        Reg["pay_calc_register (in_period_month x for_period_month)"]
        Tax["aifina-tax + packs/ru: Кассовый НДФЛ + СВ (WindowedSliceSchedule)"]
    end

    HR --> T13 --> LIC
    LIC -->|"False"| Lite --> Reg
    LIC -->|"True"| Full --> Reg
    Reg --> Tax --> GL["aifina-ledger: Счёт 70 SUMMARY (k >= 3)"]
    ZUP1C --> GL
```

---

## §2. Кадровое ядро, Штатное расписание, ЕФС-1 и `FlexCRM Attendance` (`ADR-047`)

### 2.1. Разделение `hr_person` ≠ `hr_employment` и GiST-контроль ставок ШР

1. **`hr_person` (`TemporalRepository` в `aifina-store-pg` / `aifina-store-sqlite`, дедупликация физлица):** использует Префиксный ULID `pty_01J...`, защищена ограничением **`UNIQUE (org_id, pii_subject_id)`** и слепым индексом СНИЛС/ИНН в `pii_vault_blind_index` (исключая дублирование карточки и незаконный сброс годового лимита вычетов `450 000 ₽`, ступеней НДФЛ и ЕПБ `2 979 000 ₽` при повторном найме в течение года или параллельном ГПХ). Хранит статус резидентства (`RESIDENT_RF`, `NONRES_EAEU`, `NONRES_REMOTE_TD`, `NONRES_HQS`, `NONRES_PATENT`, `NONRES_OTHER`, `FOREIGN_AGENT`), статус ЗЛ (`ГРАЖД_РФ`, `ВПНР`, `ВЖНР`, `МДИГ`) и флаг `is_eio_director`.
2. **`hr_employment` и рабочий год отпуска `hr_leave_working_year`:** конкретный договор и рабочее место (`PRIMARY`, `INTERNAL_CONCURRENT`, `EXTERNAL_CONCURRENT`, `FIXED_TERM`, `GPH_WORK_SERVICE`, `GPH_AUTHOR`, `NPD_CONTRACTOR`, `EIO_WITHOUT_CONTRACT`), доля ставки `fte_fraction_bps`, подразделение `hr_department` (`kpp`, `oktmo`, `rk_statutory_bps`, `sn_statutory_max_bps`), позиция `hr_position`, группа `pay_confidentiality_group` и индивидуальные границы рабочего года отпуска **`hr_leave_working_year`** (`[work_year_start, work_year_end)` со сдвигом при отпусках за свой счёт свыше 14 к.д. по ст. 121 ТК РФ).
3. **Штатное расписание (Т-3) с вилками и GiST-контролем:** темпоральная позиция `hr_position` задаёт `okz_code` (`XXXX.X` для ЕФС-1), класс СОУТ `sout_class` (`1, 2, 3.1..3.4, 4` — доп. взносы ст. 428 НК РФ `2%..8%` и доплата ст. 147 ТК РФ `>= 4%`), вилку `[min_salary_minor, max_salary_minor]` и лимит ставок `fte_limit_bps`. В PG 19 таблица занятости `hr_position_occupancy` защищена `EXCLUDE USING gist` на `daterange(valid_from, valid_to, '[)')` и триггером $\sum \text{fte\_fraction\_bps}(t) \le \text{fte\_limit\_bps}(t)$ (в SQLite — триггер `ERR_STAFFING_FTE_EXCEEDED`).

### 2.2. Очередь `hr_efs1_outbox` и приём батчей `FlexCRM Attendance` (Т-13)

- **Гарантированная очередь СФР `hr_efs1_outbox`:** фиксация `hr_order.status = 'SIGNED'` в той же транзакции БД эмитирует событие Подраздела 1.1 ЕФС-1 с расчётом `due_at` по `ref_production_calendar`: **не позднее `23:59:59` следующего рабочего дня** для `HIRE`, `TERMINATION`, `SUSPEND`, `RESUME`, `GPH_START`, `GPH_END` и **до 25-го числа следующего месяца** для `TRANSFER` (`НЕПД`/`НЕПН`) и `ETK_CHOICE` (отменённые с 2026 г. коды `ДИСТ`/`НДОМ` исключены; для ГПХ обязателен признак травматизма `gph_trauma_insured`: `ДГПХС` vs `ДГПХ`).
- **Табель Т-13 и шов `FlexCRM Attendance` ([04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md](../specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md), [02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md](../specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md)):** консьюмер принимает подписанные (`RFC 8785 JCS`) батчи `att_payroll_export_batches` (`target_system = 'aifina'`, `half_month_scope IN ('FIRST_HALF_1_15', 'FULL_MONTH')`, `revision_no`, коды Т-13 `Я, Н, РВ, С, ОТ, Б, К`) в `pay_timesheet_t13` (без `FlexCRM` табель заполняется по графику `ref_working_week`). Приход `revision_no > prev` за закрытый месяц на Stage 2 автоматически инициирует задачу ретро-перерасчёта.

---

## §3. Средний заработок, ЭЛН СЭДО СФР, Резерв `96.01`, Ретро и Удержания 229-ФЗ (`ADR-047`, `ADR-048`, `ADR-051`)

### 3.1. Движок среднего заработка (ПП РФ № 922 в ред. ПП РФ № 540) и код `2006` РК/СН

`AverageEarningsCalculator` ведёт расчёт за 12 предшествующих месяцев в точной целочисленной / рациональной арифметике (`RationalRate` и `i128` масштаб `10^8` для индексации окладов `K_idx = Oklad_new / Oklad_old` и неполных месяцев, `0` `f64`, финальное явное **`RoundingMode::HalfUp`** до копейки):
1. **Отпуска и КНО (ст. 127 ТК РФ):** знаменатель полного месяца — **`29.3`**, неполного — $D_m = \text{round}(29.3 \times \text{CalDaysWorked}_m / \text{CalDaysInMonth}_m, 4)$. В стаже КНО остаток `< 15` дн. отбрасывается, `>= 15` дн. округляется до месяца, при 11–12 мес. работы полагается полная годовая норма дней без округления `2.3333...` вниз.
2. **Командировки и выходные пособия (ПП РФ № 540):** база (с учётом денежных поощрений по ПП № 540 и Постановлению КС РФ № 47-П) делится на отработанные **рабочие дни (часы)**, а **выходное пособие** исчисляется умножением СДЗ (СЧЗ) на **среднемесячное число рабочих дней (часов) в году** (`WorkDaysInYear / 12` из `.atcp`).
3. **Выделение доли РК и СН (код `2006` по п. 6.2 ст. 210 НК РФ с 2026 г.):** в северных регионах каждый расчёт среднего заработка (отпускные `2012`, КНО `2013`, командировки `2000`, 3 дня ЭЛН `2300`) вычисляет долю законодательных РК/СН $\text{share}_{\text{rksn}} = \text{Base}_{12\text{m, statutory\_rksn}} / \text{Base}_{12\text{m, total}}$ и создаёт две записи в `pay_calc_register`: выделенную долю с кодом **`2006`** (база `RES_RKSN_2STEP`) и основную часть `Total - Amount_2006` (база `RES_MAIN_5STEP`; сверхнормативные надбавки идут строго в основную базу).

### 3.2. Автомат СЭДО СФР ЭЛН (`10910..32210`) и двухконтурный резерв отпусков `96.01`

- **Проактивный ЭЛН СЭДО СФР (`packs/ru/connector` + `EgressPort` / `Proxyma` ГОСТ mTLS + `CryptoProvider`):** пятизначные сообщения ГИС ЕЦП — уведомление ЭЛН **`10910`** → входящий запрос **`10010`** + предзаполнение **`32210`** (таймер SLA **3 рабочих дня**, ч. 3 ст. 15.2 ФЗ-255) → запрос заработка 2 лет **`32010` → `32110`** → ответ страхователя **`10110`** (УКЭП/МЧД, `HumanActorProof`) → протокол **`10510`**. По кодам заболевания/травмы работника (`01`/`02`) начисляются **первые 3 дня за счёт работодателя** (с 4-го дня и по уходу `09`/БиР/травме на производстве платит напрямую СФР): база за 2 года с отсечением по ЕПБ каждого года (`2 225 000 + 2 759 000 ₽` в 2026 г. → макс. СДЗ **`6 827,40 ₽/день`**; `2 759 000 + 2 979 000 ₽` в 2027 г. → **`7 860,27 ₽/день`**) `/ 730 × % стажа` (`100%/80%/60%`), пол `МРОТ × РК × fte_fraction`, без СВ (ст. 422 НК РФ), с НДФЛ (`2300` + доля `2006`).
- **Двухконтурный резерв отпусков на счёте `96.01` (`CumulativeTargetPoster` и `15.1%` сверх ЕПБ):** на конец месяца в **РСБУ (ПБУ 8/2010)** обязательство рассчитывается индивидуально по сотруднику и его рабочему году `hr_leave_working_year`: $\text{RemDays}_i \times \text{СДЗ}_i \times (1 + \text{EffContribRate}_i)$, где $\text{EffContribRate}_i$ включает ставку взносов **сверх ЕПБ (`15.1%` на тарифе `01` / `7.6%` на ИТ `06`)**, и проводится через `CumulativeTargetPoster` (`Дт 20/25/26/44 Кт 96.01`). В **НУ (ст. 324.1 НК РФ)** резерв начисляется нормативным процентом от ФОТ до годового лимита с инвентаризацией `31.12`; счёт `96.01` имеет `balance_nature = 'LIABILITY'` (`CV_BU > CV_NU` порождает **ОНА `09`** по `ADR-024`), а фактические отпускные и страховые взносы списываются в дебет резерва `Дт 96.01 Кт 70` и **`Дт 96.01 Кт 69.09 / 69.11`** до его исчерпания.

```mermaid
stateDiagram-v2
    state "10910: Открытие / продление / закрытие ЭЛН" as M10910
    state "10010 + 32210: Запрос СФР (старт SLA 3 раб. дня)" as M10010
    state "32010 -> 32110: Запрос заработка 2 лет в СФР" as M32010
    state "Расчёт 3 дней работодателя (код 2300 + 2006)" as MCALC
    state "10110: Ответ страхователя (УКЭП / МЧД)" as M10110
    state "10510: Принят СФР (выплата СФР с 4-го дня)" as M10510

    [*] --> M10910
    M10910 --> M10010
    M10010 --> M32010
    M32010 --> MCALC
    M10010 --> MCALC
    MCALC --> M10110
    M10110 --> M10510
    M10510 --> MCALC : "Отказ ФЛК"
    M10510 --> [*]
```

### 3.3. `RetroCalculationEngine` (ст. 137 ТК РФ) и `GarnishmentWaterfallEngine` (229-ФЗ)

1. **Ретро-перерасчёты, идемпотентность вытеснения и гейт ст. 137 ТК РФ (`70.retro_advance`):** строки закрытых `in_period_month < p_curr` иммутабельны (`AxiomaNoTemporalUpdate`), а идемпотентность вытеснения защищена `EXCLUDE USING gist` по `(org_id, employment_id, priority_band, daterange(for_start_date, for_end_date, '[]')) WHERE (NOT is_retro_delta)` в PG 19 (и триггером в SQLite) плюс `UNIQUE (org_id, displaces_entry_id, in_period_month)`. `RetroCalculationEngine` пишет разницу $\Delta = V_{\text{new}}(p_{\text{old}}) - V_{\text{prev}}(p_{\text{old}})$ в открытый `p_curr` (`is_retro_delta = true`), блокируя одностороннее удержание переплаты без КЭДО-согласия (ч. 4 ст. 137 ТК РФ) и относя непокрытый остаток на **`70.retro_advance`**.
2. **Водопад удержаний `GarnishmentWaterfallEngine` (потолки ст. 138 ТК РФ на каждую выплату + `pay_garnishment_ledger` ст. 99 229-ФЗ):** под транзакционной блокировкой физлица `pg_advisory_xact_lock(org_id || ':garn:' || person_id)` на **каждой отдельной выплате `PayEvent`** (аванс и расчёт по отдельности!) исключаются иммунные доходы ст. 101, удерживается кассовый + отложенный натуральный НДФЛ (`<= 50%` выплаты, п. 4 ст. 226 НК РФ), проверяется остаток долга каждого листа в **`pay_garnishment_ledger`** (`min(headroom, remaining_debt_minor)`) и соблюдаются лимиты как от текущей выплаты $\text{Net}_{\text{event}}$, так и от месячного $\text{Net}_{\text{MTD}}$:
   - **Очередь 1 (`<= 70%` выплаты и MTD, БЕЗ сохранения ПМ по ч. 3.1 ст. 99 229-ФЗ):** алименты на детей и возмещение вреда удерживаются уже с аванса до `0.70 × Net` без защиты ПМ (пропорционально по ст. 111; автоиндексация по ст. 117 СК РФ от ПМ `.atcp`).
   - **Очереди 2–4 (`<= 50%` выплаты и MTD + защита ПМ по ч. 5.1 ст. 99 229-ФЗ):** при `preserve_subsistence_pm = true` сохраняется $\text{PM}_{\text{prot}} = \max(\text{PM}_{\text{fed}}, \text{PM}_{\text{reg}})$, удержание ограничено одновременно `<= 0.50 * Net_event - W_Q1_event` и `<= Net_MTD - W_Q1_MTD - PM_prot`.
   - **Удержания работодателя (`<= 20%` текущей выплаты `Net_event`, ст. 138 ТК РФ, строго в пределах остатка лимита) и реестры банка (№ 762-П / ЭОИ 3.7):** ведомости разделяются по кодам вида дохода `1..5` (поле `20`), в поле `24` проставляется `//ВЗС//руб-коп//`, в XML ЭОИ `3.6/3.7` заполняются `КодВидаДохода` и `<СуммаВзысканная>`, а перевод ФССП (`Дт 70 Кт 76.41 -> 51`) контролируется по SLA **`<= 3` рабочих дней** (ст. 98 229-ФЗ).

---

## §4. Налоговый контур ЗУП 2026+: Кассовый НДФЛ, Страховые взносы и Отчётность (`ADR-049`, `ADR-050`)

### 4.1. Строго кассовый НДФЛ, 3 налоговые базы, вычеты до 450k ₽ и окна ЕНС

1. **Транши `hr_pay_period_tranche` (месяц начисления ≠ дата выплаты) и `pay_pit_deduction_ledger`:** таблица **`hr_pay_period_tranche`** разводит месяц начисления взносов (`for_period_month`, благодаря чему порог МСП `> 1.5 × МРОТ = 40 639,50 ₽` в `WindowedSliceSchedule` считается строго за каждый календарный месяц начисления, а не по сумме выплат в один день) и кассовую дату дохода НДФЛ (`payout_date`, п. 1 ст. 223 НК РФ). Перед частичной выплатой ($k = P_{\text{actual}} / P_{\text{planned}}$) разнознаковые ретро-дельты сальдируются внутри каждой `pit_base_group` (исключая отрицательные строки 6-НДФЛ), а при пробое порога `450 000 ₽` второй выплатой месяца append-only регистр **`pay_pit_deduction_ledger`** выпускает отрицательную сторно-запись вычета (`-deduction_mtd`) с атомарным доудержанием НДФЛ по YTD. Натуральные доходы и матвыгода удерживаются через `pay_pit_deferred_withholding` не более **`50%`** денежной выплаты (п. 4 ст. 226 НК РФ).
2. **Три налоговые базы резидента в `tax_payer_state` (`MarginalSchedule`, YTD округление до полных рублей п. 6 ст. 52 НК РФ):**

| Налоговая база (`tax_payer_state`) | Доходы | Прогрессивная шкала 2026 г. | КБК ФНС 2026 г. | Вычеты (ст. 218–220 НК РФ) |
| :--- | :--- | :--- | :--- | :--- |
| **1. Основная база** (`pit.res.main.net_base`) | Оклад, премии, ГПХ, основная часть среднего и 3 дней ЭЛН | **5 ступеней:** `13%` (`<= 2.4M`), `15%` (`2.4–5M`), `18%` (`5–20M`), `20%` (`20–50M`), `22%` (`> 50M ₽`) | `18210102010011000110`, `..02080..`, `..02150..`, `..02160..`, `..02170..` | Детские вычеты (`1.4k / 2.8k / 6k / +12k ₽`) до порога **`450 000 ₽`** строго по `pit.res.main.gross` (**без** РК/СН и дивидендов) |
| **2. Северная РК/СН** (`pit.res.rksn.net_base`, п. 6.2 ст. 210 НК РФ) | Законодательные РК/СН + выделенная доля среднего (код **`2006`**) | **2 ступени:** `13%` (`<= 5M ₽`), `15%` (`> 5M ₽`) | `18210102210011000110`, `18210102230011000110` | Принимает неиспользованный пул вычетов $\max(0, \text{Ded}_{\text{YTD}} - \text{MainGross}_{\text{YTD}})$ |
| **3. Дивиденды** (`pit.res.div.base`, п. 1.1 ст. 224 НК РФ) | Дивиденды (код `1010`) | **2 ступени (2026):** `13%` (`<= 2.4M`), `15%` (`> 2.4M ₽`) *(переключение `.atcp` в 2027 г.)* | `18210102130011000110`, `18210102140011000110` | Вычеты запрещены (`0 ₽`, п. 3 ст. 210 НК РФ) |

*(Для нерезидентов: `13–22%` без вычетов для ЕАЭС, дистанционных ТД, ВКС, патента; `30%` для прочих и иноагентов; перерасчёт 183 дня со стр. `180` 6-НДФЛ).*

3. **Два окна Уведомлений ЕНС и декабрьский код `34/13`:**
   - **Окно 1 (`1–22` число):** коды `21/01..03 .. 34/01..03` → уведомление до **25-го**, уплата ЕНП до **28-го** числа текущего месяца.
   - **Окно 2 (`23–конец` месяца, янв–ноя):** коды `21/11..13 .. 34/11..12` → уведомление до **3-го**, уплата до **5-го** числа следующего месяца.
   - **Декабрь (`23–31` декабря):** код **`34/13`** → уведомление и уплата ЕНП не позднее **последнего рабочего дня года** (`30.12.2026`), плюс досрочные уведомления п. 9 ст. 58 НК РФ.

### 4.2. Страховые взносы 2026+ и отчётность `6-НДФЛ` / `РСВ` / `ПСВ` / `ЕФС-1`

Константы 2026 г. в `.atcp`: ЕПБ = **`2 979 000 ₽`**, МРОТ = **`27 093 ₽`**, `1.5 × МРОТ` = **`40 639,50 ₽`** *(2027 г.: ЕПБ `3 311 000 ₽`, МРОТ `28 935 ₽`)*.
1. **`WindowedSliceSchedule` и тариф МСП № 4125-р (`32` / `ПВ`):** с 2026 г. ставка МСП **`15% > 1.5 × МРОТ` (`40 639,50 ₽`)** доступна только по приоритетным ОКВЭД **перечня Правительства РФ № 4125-р** при доле дохода `>= 70%` (код тарифа **`32`**, категория **`ПВ`**; обработка № 3689-р — код `30`/`ПО` `7.6%`, проверка через предикаты Google CEL из `ru.atcp`; при утрате доли `70%` по итогам квартала взносы автоматически пересчитываются с 1 января по тарифу `01` с генерацией уточнённых РСВ). Универсальный `WindowedSliceSchedule` в `crates/aifina-tax` (`0` страновых токенов!) композирует младший горизонт `MONTH` и старший кумулятивный горизонт `YEAR`, отдавая остаток годового потолка нижнему срезу первым (в `packs/ru` — `40 639,50 ₽` и ЕПБ `2 979 000 ₽`, КС `СВ 1.152`):

```rust
// crates/aifina-tax/src/schedule.rs (#![forbid(unsafe_code)], 0 country tokens!)
pub struct WindowedSliceSchedule {
    pub rule_id: TaxRuleId,
    pub window_threshold_param_ref: String,      // Из .atcp (в packs/ru: 4_063_950 коп. в 2026 г.)
    pub below_window_schedule: SplitBaseSchedule,// Двухступенчатая шкала по годовому потолку (30% / 15.1%)
    pub above_window_schedule: Box<RateSchedule>,// Льготная ставка сверх среза (15% код 32 / 7.6% код 30)
    pub mtd_accumulator_key: String,             // Месячный накопитель из tax_threshold_state
    pub ytd_accumulator_key: String,             // Годовой кумулятивный накопитель
    pub min_monthly_floor_param_ref: Option<String>, // Минимальный месячный пол (в packs/ru: МРОТ ЕИО)
    pub rounding_mode: RoundingMode,             // Строго явный (NO Default!)
}
// Телескопическая декомпозиция в 4 корзины отчётности (в packs/ru РСВ: B_01_in, B_01_over, B_32_in, B_32_over)
```
2. **ИТ-тариф (`06` / `ОДИТ`), вменённый МРОТ директора и `69.11`:** для аккредитованных ИТ-компаний действуют **`15%` до ЕПБ и `7.6%` сверх ЕПБ** (радиоэлектроника `22`/`ЭКБ` — `7.6% / 0%`). По директору (`is_eio_director = true`, абз. 2 п. 1 ст. 421 НК РФ) при базе месяца ниже МРОТ автоматически доначисляются взносы с `27 093 ₽` проводкой **`Дт 26 (91.02) Кт 69.09` без счёта `70`**, с отражением `27 093 ₽` в стр. `070` ПСВ и стр. `140/150` Р3 РСВ. Взносы на травматизм **`69.11`** (`0.2%–8.5%`) в 2026 г. платятся напрямую в СФР до **15-го числа мимо ЕНС `68.90`** (с переключением `.atcp` в ЕНП с 2027 г.).
3. **Сборка XML в `packs/ru.wasm`, валидация XSD в `crates/aifina-xml-xsd` и контрольные соотношения Google CEL в `crates/aifina-tax` ([02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)):** до выпуска XML `packs/ru.wasm` формирует пакет через `compile-return`, `crates/aifina-xml-xsd` (`libxml2 <= 200 LOC` с `NONET`, `0` `DTD`/`NOENT` внутри `aifina-parser-sandbox` + shadow `uppsala >= 0.12.1`) проверяет государственные XSD, а `crates/aifina-tax` исполняет блокирующие контрольные соотношения (правила Google CEL из `packs/ru/atcp/control_ratios.json`): **`6-НДФЛ`** (`7.5`, `1.40–1.45`, код `2006`), **`РСВ` + Прил. 3.1 / `ПСВ`** (КС `СВ 0.2–0.4` № БС-36-11/1367@: `Р1 стр. 061 === Σ Р3 стр. 170` до копейки; `СВ 1.152`; `ПСВ 070 === РСВ Р3 140`) и **`ЕФС-1`** (Подразделы 1.1, 1.2, Раздел 2).

---

## §5. Защита зарплатной тайны и 152-ФЗ / 125-ФЗ (`ADR-051`)

1. **Двухключевой `hr_pii_vault` (`DEK_OP` vs `DEK_ARCH` 50/75 лет):** в `fin_journal_line` и `pay_*` пишется только обезличенный Префиксный ULID `person_id` (`pty_01J...`, `0` байт открытых ПДн). Контейнер `hr_pii_vault` (`XChaCha20-Poly1305`) разделяет операционные ПДн под ключом **`DEK_OP`** (телефон, email, карта — уничтожаются через **crypto-shredding** по ст. 21 152-ФЗ без `UPDATE` Главной книги) и архивные ПДн под ключом **`DEK_ARCH`** (ФИО, СНИЛС, ИНН, ТД — запечатываются в `ARCHIVED_LOCKED_125FZ` на **50/75 лет** по ст. 22.1 125-ФЗ со слепым поиском СНИЛС через `HMAC_SHA256`).
2. **Сводный постинг счёта `70` (`k >= 3` + `<= 50%` доминирования), `is_sensitive` FLS и `AuditReadObligation` ([S04-access-personas-sod-and-3plane-licensing.md](../specs/S04-access-personas-sod-and-3plane-licensing.md), [02-sod-rules-is-sensitive-and-partner-conveyor.md](../specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md)):** проводки зарплаты идут в `fin_journal_line` сводно (`SUMMARY`, `party_id = NULL`), а при `is_executive_secret = true`, числе лиц в отделе **`< 3` (`k >= 3`)** **ИЛИ** доле одного лица **`> 50%`** ФОТ отдела (`max_person_amount * 2 > group_total`) автоматически укрупняются на счёт `26` уровня `org_id`. Пофамильные регистры `pay_gl_subledger_link` помечены `is_sensitive = true` (`sensitivity = 'executive_payroll'`, `ai_forbidden = true`) и доступны только `owner` / `hr_payroll` / `chief_accountant` (по `authz_resource_grant`) с синхронной fail-closed записью **`AuditReadObligation`** в таблицу **`authz_read_audit`** до выдачи строк.

```mermaid
flowchart LR
    subgraph Vault["Контур ПДн и ЗУП"]
        PII["hr_pii_vault: DEK_OP (152-ФЗ shred) vs DEK_ARCH (50/75 лет 125-ФЗ)"]
        PAY["pay_calc_register + pay_gl_subledger_link (is_sensitive = true)"]
    end

    subgraph Authz["Контур aifina-authz"]
        PDP{"PDP: role + authz_resource_grant"}
        AUD["authz_read_audit: AuditReadObligation ДО возврата строк"]
    end

    subgraph GL["Главная книга (aifina-ledger)"]
        SUMM["fin_journal_line: Счёт 70 SUMMARY (party_id = NULL, k >= 3, 0 ПДн)"]
    end

    PII --> PAY
    PAY --> SUMM
    PAY --> PDP -->|"Allow"| AUD --> Reader["owner / hr_payroll"]
```

---

## §6. Сводный реестр таблиц домена, CI-гейты и фазы поставки

### 6.1. Канонические таблицы схемы `hr_*` и `pay_*` ([S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md))

| Физическая таблица | Ключ и режим темпоральности / иммутабельности | Роль в домене и политика безопасности |
| :--- | :--- | :--- |
| **`hr_person`**, **`hr_pii_vault`** (`pii_vault_*`) | Префиксный ULID (`pty_...`) PK; `UNIQUE (org_id, pii_subject_id)`; `TemporalColumns`; `CORE_STATUTORY_DEK` + `OPT_OPERATIONAL_DEK` | Дедуплицированная единица консолидации НДФЛ/СВ; двухключевое шифрование `XChaCha20-Poly1305` (152-ФЗ shred vs 125-ФЗ 50/75 лет) + слепой `HMAC_SHA256` СНИЛС |
| **`hr_department`**, **`hr_position`**, **`hr_position_occupancy`** | `TemporalColumns` + GiST `EXCLUDE` на `daterange` (PG 19) / триггер SQLite | КПП/ОКТМО, нормативы `rk_statutory_bps`/`sn_statutory_max_bps`, ОКЗ, класс СОУТ, вилки окладов и защита от превышения лимита ставок ШР |
| **`hr_employment`**, **`hr_leave_working_year`**, **`hr_order`**, **`hr_efs1_outbox`** | Префиксный ULID PK; рабочий год отпуска `[work_year_start, work_year_end)`; транзакционный `hr_efs1_outbox` | Договоры ТД/ГПХ/НПД/ЕИО, сдвиг стажа при отпусках за свой счёт `> 14` дн. (ст. 121 ТК РФ), контроль SLA СФР (след. рабочий день / 25-е число) |
| **`pay_timesheet_t13`** | `UNIQUE (org_id, employment_id, work_date, revision_no)` | Подневный табель Т-13 из календаря `.atcp` или подписанных батчей `FlexCRM Attendance` (`att_payroll_export_batches`) |
| **`pay_calc_register`**, **`hr_pay_period_tranche`** | Append-only + GiST `EXCLUDE` вытеснения; транш `for_period_month × payout_date` | Единый регистр начислений, идемпотентность вытеснения, развязка месяца взносов и даты выплаты НДФЛ, гейт ст. 137 ТК РФ (`70.retro_advance`) |
| **`pay_pit_ledger`**, **`pay_pit_deduction_ledger`**, **`pay_pit_deferred_withholding`**, **`pay_contrib_ledger`** | Append-only по событию `PayEvent` / `pay_run` | Кассовый НДФЛ, знаковый сторно-возврат вычетов при пробое `450k ₽`, потолок `50%` натурального НДФЛ, корзины РСВ и вменённый МРОТ ЕИО |
| **`pay_garnishment_order`**, **`pay_garnishment_ledger`**, **`pay_gl_subledger_link`** | `is_sensitive = true`, `sensitivity = 'executive_payroll'`, lock `person_id` | Исполнительные листы и журнал остатка долга ФССП (`70%` без ПМ / `50%` с ПМ / `20%` ст. 138 ТК на выплату) + сводный счёт `70` (`k >= 3` и `<= 50%`) |

### 6.2. Верификация и дорожная карта фаз ([S05-formal-invariants-golden-tax-and-upstream-prs.md](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md))

- **CI-гейты (`crates/aifina-ci` + `tools/bin/aifina-gate.sh`):** линты `L01` (`0 float/double`), `L03` (`0` страновых токенов в `crates/aifina-tax`), запрет `UPDATE/DELETE` на темпоральных/финансовых таблицах и `AUTOINCREMENT`; эталонный корпус золотых налоговых векторов 2026–2027 гг. (`tools/statutory_harness/`: пересечение порога `450 000 ₽` внутри месяца, бифуркация северных отпускных на код `2006`, переход через ЕПБ `2 979 000 ₽` на тарифе МСП `32`/`ПВ`, авансовые алименты без ПМ и очереди 2–4 с ПМ, окно декабря `34/13`); офлайн XSD в `crates/aifina-xml-xsd` (`libxml2 <= 200 LOC` в `aifina-parser-sandbox` + shadow `uppsala`) + вычислитель КС Google CEL в `crates/aifina-tax` по правилам `packs/ru`.
- **Фазы поставки:** **Phase 03–04 / M1 Core** (`configs/payroll` Stage 1 Lite в Rust, `crates/aifina-org` `hr_pii_vault`, универсальный `WindowedSliceSchedule` в `crates/aifina-tax`, сводный счёт `70` с `AuditReadObligation`, 100% паритет кассового НДФЛ и СВ 2026+ через `packs/ru`, приём `FlexCRM Attendance` и `ОтражениеЗарплатыВБухучете` из 1С:ЗУП) → **Phase 05–06** (`6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1` в `packs/ru.wasm` + `crates/aifina-xml-xsd`) → **Phase 11** (`configs/payroll` Stage 2 Full ZUP: матрица вытеснения `.atcp`, `AverageEarningsCalculator` ПП № 540, `RetroCalculationEngine`, СЭДО СФР ЭЛН в `packs/ru/connector`, резерв `96.01` и полный каскад 229-ФЗ).

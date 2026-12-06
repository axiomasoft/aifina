# Кластер решений 04: Универсальный `aifina-tax`, Страновой Пакет `packs/ru` 2026+, ФСБУ, Regulatory Cloud (`.atcp` v2) и ЕНС (ADR-025 .. ADR-032)

> **Статус документа:** `Finalized Architecture Decisions (AiFina 2.0 — Universal Tax Core + Country Packs)`
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/02-universal-tax-engine-and-packs.md`](../specs/v2/02-universal-tax-engine-and-packs.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
> **Главный архитектурный инвариант:** **`crates/aifina-tax` содержит `0` страновых колонок, `0` веток `if country == "RU"`, `0` страновых токенов (`ФНС`, `КНД`, `УСН`, `ОСНО`, `КУДиР`, `ЕНС`, `76.АВ`, `68.90`, хардкода ставок и КБК).** Вся специфика РФ 2026–2029 изолирована в **`packs/ru`** (`ru.atcp` + `packs/ru.wasm` + `packs/ru/connector`), а чистота ядра подтверждается **Golden Parity Gate (`packs/ru` + `packs/ae`)** в `P4.5`.
> **Разрешаемые развилки, коллизии и риски:** `DF-07`, `DF-08`, `DF-09`, `C-12`, `C-13`, `C-19`, `UV-6`.

---

## ADR-025: Универсальный 10-табличный `aifina-tax` и НДС РФ 2026+ в `packs/ru` (425-ФЗ 22%, ПП № 26 строка 5б, переход 2025↔2026, правило 5% и налоговый агент)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
С `2026-01-01` Федеральный закон от 28.11.2025 № 425-ФЗ установил основную ставку НДС **22%** (расчётная `22/122`), сохранив `10%`, `10/110`, `0%` и спецставки УСН `5%`, `7%`, `5/105`, `7/107`. Постановление Правительства РФ от 23.01.2026 № 26 ввело с `2026-04-01` строку **5б** счёта-фактуры и графы **7а, 11а, 14а, 17а** Книг покупок и продаж (№ 1137), а Приказ ФНС от 18.12.2025 № ЕД-7-3/1227@ обновил формат декларации по НДС до версии **5.12**. Одновременно ядро AiFina 2.0 должно быть на 100% универсальным для мультистрановых холдингов (`RU + KZ + AE + EU`).

### Decision
1. **Трёхслойная архитектура `crates/aifina-tax` (10 универсальных таблиц, 7 методов `TaxEngine`) + `packs/ru` + `packs/ae`:**
   - **Слой 1 (`crates/aifina-tax`, `#![forbid(unsafe_code)]`, 0% страновых токенов):** 10 универсальных таблиц с полным паритетом PG 19 (`FORCE RLS`, `TEXT COLLATE "C"`) и SQLite `>= 3.54 STRICT` (`tax_jurisdiction`, `tax_pack_install`, `tax_regime`, `tax_filing_unit` с `parent_filing_unit_id`, `tax_rule` с рациональными `(rate_num, rate_den)` + **явный `rounding_mode` БЕЗ `DEFAULT`** + `condition_cel`, `tax_period_lock` с `FILED_LOCKED` и `pack_sha256`/`rule_snapshot_hash`, `tax_event` с `context_snapshot_jcs`, WORM `tax_ledger_entry`, `tax_entry_tag` и `tax_threshold_state`), 7 публичных методов трейта **`TaxEngine`** (`install_pack`, `provision_filing_unit`, `quote`, `commit`, `reverse`, `compile_return`, `evaluate_thresholds`), рантайм **Google CEL (`cel-interpreter`)** и триггеры `trg_tax_ledger_block_locked` / `trg_tax_ledger_worm`.
   - **Слой 2 (`packs/ru/atcp/ru.atcp`):** подписанный SHA-256 + Ed25519 пакет данных, содержащий все ставки НДС РФ в рациональном виде (`22/100`, `22/122`, `10/100`, `10/110`, `7/100`, `7/107`, `5/100`, `5/105`, `0/1`, архивные `20/100`, `18/100`, `20/120` с `valid_to = '2026-01-01'`), явные `rounding_mode` (`HALF_UP` для строк, `WHOLE_UNIT_HALF_UP` для полных рублей Раздела 3 по п. 6 ст. 52 НК РФ), CoA-профиль РСБУ (`76.АВ`, `76.ВА`, `19.*`, `68.02`), теги строк деклараций `tax_entry_tag` (`RU:VAT:S3:L010:TAX`), каталог КВО `01..61` (включая `52..55` ВСМ и `56..61` медные полуфабрикаты) и контрольные соотношения на Google CEL. Расчётная ставка `22/122` исполняется одной точной операцией `div_rounded(gross_minor * 22, 122, RoundingMode::HalfUp)` в `i128` без `float`.
   - **Слой 3A (`packs/ru/wasm/packs/ru.wasm`):** чистый детерминированный WASI 0.2 модуль (`contracts/wit/aifina-tax.wit`, строго **batch prefetch**, 0 N+1 коллбэков, 0 сети/диска) для сложных периодических алгоритмов (правило 5% ст. 170, сборка многофайлового XML КНД 1151001 v5.12).
   - **Golden Parity Gate (`P4.5`):** сквозной тест холдинга **`packs/ru` + `packs/ae`** (ОАЭ: 7 эмиратов, VAT 5% + RCM Box 3/10 + CT 0%/9% + SBR 3M AED до 2029) на одном инстансе `crates/aifina-tax` + CI-регекс запрета страновых токенов в `crates/aifina-tax/src/**` (`L03`).

2. **Сходимость ККТ ФФД 1.2, многоставочные книги и автоматика строки 5б УПД 5.03 / перехода `2025 <-> 2026` (`packs/ru`):**
   - В фискальном контуре `packs/ru` (Приказ ФНС № ЕД-7-20/1050@) поддерживаются коды тега `1199`: `7` (`5%`), `8` (`7%`), `9` (`5/105`), `10` (`7/107`), `11` (`22%`), `12` (`22/122`). `FiscalToInvoiceReconciler` для розницы B2C (КВО `26`) переносит точный итог тега `1200`, а при сводном B2B УПД допускает математическое расхождение `ABS(VAT_receipt - VAT_upd) <= N_lines` копеек без чека коррекции.
   - В УПД 5.03 и Книгах № 1137 (`tax_vat_sales_book_line`, `tax_vat_purchase_book_line`, `tax_vat_invoice_journal`) суммы ведутся в `i64` копейках, многоставочные СФ/УПД (`22% + 10% + 0%`) раскладываются в `tax_vat_book_line_rate` (`rate_code`, `base_minor`, `vat_minor`), а список КВО хранится массивом `kvo_codes[]`. Копеечная разница округления Раздела 3 до полных рублей по п. 6 ст. 52 НК РФ (`ABS(delta) <= 50` коп.) на закрытии квартала списывается `68.02 <-> 91.01/91.02`.
   - Партионный регистр авансов `tax_vat_advance_ledger` (`RECEIVED_76AV` / `ISSUED_76VA`) синхронизирован с `SettlementAllocationEngine` (`ADR-021`): реквизиты зачтённых авансовых СФ автоматически записываются в **строку 5б** (`СопрДокФХЖ`) УПД 5.03 и в **графу 11а** Книги продаж (КВО `01`), а отгрузочного СФ — в **графу 7а** Книги покупок продавца при вычете с `76.АВ` (КВО `22`). Для ИП выводятся ОГРНИП и дата присвоения.
   - Переход `2025 <-> 2026` (Письма ФНС № СД-4-3/11802@ и № СД-4-3/20667@):
     - аванс 2025 г. (`20/120`) + доплата `2%` в 2026 г.: доплата налога (`RATE_TOPUP_2026`, КСФ к авансовому СФ 2025 г., `Дт 76.АВ Кт 68.02 = +Delta_V`, КВО `02`), при отгрузке `22%` и вычет `V_2025 + Delta_V` в ноль;
     - аванс 2025 г. (`20/120`) + отгрузка в 2026 г. без доплаты: из цены выделяется `22/122`, а с `76.АВ` вычитается ровно `V_2025`;
     - возврат / УКД / ИСФ в 2026 г. к отгрузкам 2025 г.: через `TaxContext.tax_point_date = shipment_date_2025` резолвится архивная ставка **`20%`**, а восстановление у покупателя попадает в графы **14а и 17а** Книги продаж.

3. **3-летнее окно вычетов (`tax_vat_deduction_cap`), правило 5% (`tax_vat_170_proportion_snap`, ст. 170 НК РФ) и налоговый агент:**
   - Субсчета `19.01` (ОС) и `19.02` (НМА) несут инвариант `no_partial_split = 1` (перенос в пределах 3 лет разрешён, дробление вычета одного ОС/НМА по разным кварталам блокируется). По `19.03`/`19.04` кумулятивный регистр **`tax_vat_deduction_cap`** (`SUM(claimed_vat_minor) <= invoice_vat_minor`) исключает превышение 100% вычета. По `76.АВ`, `76.ВА`, `76.НА` и УКД 3-летний перенос запрещён.
   - **Раздельный учёт НДС (`packs/ru.wasm`, WORM-снимок `tax_vat_170_proportion_snap`):** приходные строки маркируются `TAXABLE`, `EXEMPT` (`TO_COST`) или `MIXED` (`DISTRIBUTABLE`). В конце квартала вычисляется `R_exp_ppm = div_rounded((Exp_direct_exempt + Exp_shared_exempt) * 1_000_000, Exp_total, RoundingMode::HalfUp)`: при `R_exp_ppm <= 50_000` (5%-барьер абз. 7 п. 4 ст. 170 НК РФ) 100% `MIXED` идёт к вычету (`68.02`); при пробое (`> 50_000`) пул `MIXED` распределяется через `MoneyAllocation`, а невозмещаемая доля списывается `Дт 20/26/44/41/08 Кт 19.xx` (для `20/26/44` с `nu_amount_minor = base_amount_minor` и `tax_diff_code = 'VAT_NON_RECOVERABLE_170'`).
   - **Налоговый агент (ст. 161, 174.2 НК РФ):** исполняется всеми плательщиками (включая УСН со ст. 145 и `5%`/`7%`): аренда госимущества и услуги/ПО иностранцев — `76.НА`/`68.32` по оплате (КВО `06`, эл. услуги — КВО `45`), вторсырьё и медные полуфабрикаты (п. 8 ст. 161 НК РФ) — парные КВО `41..44` и `58..61`.

### Real-Code Verification / Constraints
- Все 10 таблиц, 7 методов `TaxEngine`, WIT `aifina:tax@1.0.0` и CI-регекс чистоты нормативно закреплены в [`specs/v2/02-universal-tax-engine-and-packs.md`](../specs/v2/02-universal-tax-engine-and-packs.md).

### Rejected Alternatives
- **Хардкод российских таблиц/ставок/счетов (`76.АВ`, `68.90`) внутри `crates/aifina-tax`:** отвергнуто — ломает мультиюрисдикционность и блокируется CI-правилом `L03`.
- **N+1 host-вызовы БД из `packs/ru.wasm`:** отвергнуты — хост передаёт готовый batch-снимок периода в один вызов `run-period-procedure`.

### Affected Modules & Phases
- `crates/aifina-tax`, `crates/aifina-wasm-host`, `packs/ru` (`ru.atcp`, `packs/ru.wasm`), `packs/ae`.
- Фазы: `P4.1–P4.5` (универсальный `aifina-tax` + `packs/ru` + `packs/ae` Golden Parity Gate), `P6`, `P9`.

---

## ADR-026: УСН 2026–2029 (425-ФЗ порог 20М, заморозка 228-ФЗ на 2027–2029 гг., ставки НДС 5%/7%, предохранители онбординга и решётка КУДиР в `packs/ru.wasm`)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Порог доходов для освобождения от НДС по ст. 145 НК РФ на УСН с `01.01.2026` на уровне **20 млн ₽** введён **425-ФЗ от 28.11.2025**, а **228-ФЗ от 04.07.2026** заморозил этот порог **`20 млн ₽` на `2027–2029` гг.** (перенеся `15 млн ₽` на 2030 г. и `10 млн ₽` на 2031 г.; пакеты `.atcp` весны 2026 опираются на 425-ФЗ, пакеты с июля 2026 фиксируют пролонгацию 228-ФЗ без анахронизмов в `legal_source_ref`). Закон № 425-ФЗ также открыл перечень расходов УСН 15% по гл. 25 НК РФ (пп. 45 п. 1 ст. 346.16 НК РФ) и разрешил однократный переход с `5%/7%` на `22%` в течение первых 4 кварталов. Главная инженерная развилка `DF-07` — учёт расходов КУДиР без перепроведения базы с 1 января и категориальный (а не слепой) подход к 3 условиям.

### Decision
1. **Темпоральный автомат порогов (`tax_threshold_state` в `aifina-tax`) и предохранитель онбординга РФ (`packs/ru`):**
   - Пороги `20М / 272.5М / 490.5М` индексируются коэффициентом-дефлятором из `ru.atcp` (`1.090` в 2026 г. — `272.50M` для `5%`, `490.50M` для `7%`/УСН; `1.153` в 2027 г. — `288.25M` и `518.85M`, ОС `<= 218.0M`/`230.6M`, штат `<= 130` чел.).
   - **Критическая страховка онбординга (`provision_filing_unit` `< 1 с` из локального кэша `ru.atcp`):** UI **не имеет права** без проверки фактов оборота просто включать «УСН 15% + НДС 5%» — при доходе `< 20 млн ₽` освобождение от НДС по ст. 145 НК РФ носит **автоматический характер**; выбор между `22%` (`FULL_CREDIT`) и `5%/7%` (`NO_CREDIT`) открывается только при подтверждённом превышении порога.
   - Якорь перехода из `ru.atcp`: пробой `20М` (освобождение -> `5%` или `22%`) и `272.5М` (`5% -> 7%`, абз. 2 п. 8 ст. 164 НК РФ): **`NEXT_MONTH_START`**; пробой `490.5М` (слёт с УСН на ОСНО `22%`, п. 4 ст. 346.13 НК РФ): **`CURRENT_MONTH_START`** (догоняющая дельта без мутации прошлых проводок).
   - Пониженные региональные ставки УСН (`1..6%` / `5..15%`) проверяются по Перечню № 4176-р и 3-летнему антимиграционному карантину (п. 2 ст. 346.21 НК РФ). Фиксированные взносы ИП (`57 390 ₽` в 2026 г., `61 154 ₽` в 2027 г.) уменьшают УСН «Доходы» по начислению, а 1% свыше `300 000 ₽` отслеживается через `ip_1pct_unclaimed_minor`.

2. **Категорийная коммутативная `i128`-решётка КУДиР УСН 15% в `packs/ru.wasm` (`DF-07`, 0 перепроведений):**
   - **Категорийное применение условий (`v2/02 §5`):** правило 3 условий (`оприходование ∩ оплата ∩ реализация`) применяется **строго к товарам для перепродажи**, а не ко всем расходам (услуги и материалы списываются по своим CEL-предикатам из `ru.atcp`, основные средства — по графику `50% / 30% / 20%` для СПИ 3–15 лет).
   - Для товаров для перепродажи партионный контур разделён на `tax_usn_goods_lot`, append-only журнал **`tax_usn_lot_event`** (`RECEIPT`, `SUPPLIER_PAYMENT`, `SUPPLIER_REFUND`, `LOT_COST_ADJUST_RETRO`, `BUYER_SALE`, `BUYER_RETURN`, `SHORTAGE_WRITEOFF`, `LOT_VAT_REGIME_CUT`) и иммутабельные ревизии **`tax_usn_kudir_lot_lattice`** (`0 UPDATE`), эмиттирующие знаковые дельты в `tax_ledger_entry` / `tax_usn_kudir_entry`.
   - Параметры партии `k`: количество `Q_rec` (`10^6`), нетто-стоимость `C_net` (коп.), невозмещаемый входной НДС `V_in` (на освобождении и `5%/7%` — `SEPARATE_KUDIR_LINE`, на `22%` — `0`) и валовая стоимость `G_tot = C_net + V_in`. На каждой ревизии `P_eff = min(P_cum, G_tot)`, `S_net = max(0, S_sold - S_returned)` (`0 <= S_net + Q_written_off <= Q_rec`). Накопленный расход вычисляется в **`i128` (`0 float`, диапазон `10^24 << i128::MAX`)**:
     - если `P_eff * Q_rec <= G_tot * S_net` (лимитирует оплата):
       `R_net(k) = div_rounded(C_net * P_eff, G_tot, RoundingMode::HalfUp)`
       `R_vat(k) = div_rounded(V_in * P_eff, G_tot, RoundingMode::HalfUp)`
     - иначе (лимитирует реализация):
       `R_net(k) = div_rounded(C_net * S_net, Q_rec, RoundingMode::HalfUp)`
       `R_vat(k) = div_rounded(V_in * S_net, Q_rec, RoundingMode::HalfUp)`
   - В Графу 5 КУДиР записываются знаковые дельты `Delta_net = R_net(k) - R_net_prev(k)` и `Delta_vat = R_vat(k) - R_vat_prev(k)` (**раздельными строками** `GOODS_COST` пп. 23 и `INPUT_VAT` пп. 8 п. 1 ст. 346.16 НК РФ).
   - **Краевые события без перепроведения:** `LOT_COST_ADJUST_RETRO` (ретро-скидка/УКД -> отрицательная дельта Графы 5 + перенос переплаты в аванс), `BUYER_RETURN` / `SHORTAGE_WRITEOFF` (уменьшение `S_net` / потолка `Q_rec - Q_written_off`) и **`LOT_VAT_REGIME_CUT`** (п. 8 ст. 145 и п. 6 ст. 346.25 НК РФ: при переходе на `22%` остаток `V_rem_22 = V_in - R_vat_prev` вырезается из `V_in` на `19.03` без двойного вычета; при переходе на `5%/7%` остаётся в `V_in` для КУДиР по пп. 8 п. 2 ст. 170 НК РФ).

```mermaid
flowchart LR
    LOT["tax_usn_goods_lot (Q_rec, C_net, V_in, G_tot)"] --> LATTICE["packs/ru.wasm i128 Lattice: P_eff * Q_rec vs G_tot * S_net"]
    PAY["Оплата поставщику (+Delta P_k)"] --> LATTICE
    SALE["Отгрузка / Возврат покупателя (+-Delta S_k)"] --> LATTICE
    LATTICE --> DELTA["Telescopic Delta: R_curr - R_prev"]
    DELTA --> K1["КУДиР Графа 5 Строка 1: GOODS_COST (пп. 23)"]
    DELTA --> K2["КУДиР Графа 5 Строка 2: INPUT_VAT (пп. 8 на УСН 5%/7%)"]
```

### Real-Code Verification / Constraints
- Все счётчики порогов хранятся в универсальной таблице `tax_threshold_state` (`crates/aifina-tax`), правила/дефляторы — в `packs/ru/atcp/ru.atcp`, а алгоритм КУДиР — в `packs/ru.wasm` (batch prefetch).

### Rejected Alternatives
- **Мутабельный автомат статусов партий в стиле 1С:** отвергнут из-за зависимости от порядка проведения и необходимости перепроведения с 1 января.
- **Применение 3 условий ко всем расходам (включая услуги и ОС):** отвергнуто как методологическая ошибка.

### Affected Modules & Phases
- `crates/aifina-tax` (`tax_threshold_state`, `provision_filing_unit`), `packs/ru` (`ru.atcp`, `packs/ru.wasm`).
- Фазы: `P4.1–P4.5`, `P6`, `P10`.

---

## ADR-027: ОСНО 25%, АУСН (8%/20% API банков до 7-го числа), ПСН (кросс-лимит 20М→15М→10М) и Туристический налог (`packs/ru`)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Для полного покрытия режимов РФ в 2026–2029 гг. поверх универсального `crates/aifina-tax` пакет `packs/ru` обязан поддерживать: (1) ОСНО **25%** (`8%` ФБ + `17%` РБ, ИТ `5% + 0%`, убытки `<= 50%` до 2030 г.), (2) **АУСН** (`8%/20%`, 17-ФЗ, протокол 1.3.3) с банковской разметкой до 7-го числа, (3) **ПСН** со ступенчатым снижением кросс-лимита `20М -> 15М -> 10М ₽` (который **не был заморожен** законом № 228-ФЗ!), и (4) муниципальный **Туристический налог** (гл. 33.1 НК РФ) с полом `100 ₽/сутки`.

### Decision
1. **ОСНО Налог на прибыль 25% и обособленные подразделения:**
   - Налоговая база гл. 25 НК РФ формируется по `nu_amount_minor` книги `RSBU` (`aifina-ledger`) с амортизационной премией `10%/30%` (п. 9 ст. 258 НК РФ), нормированием `Stage 4` и лимитом переноса убытков **`<= 50%`** до `2030-12-31` включительно (п. 2.1 ст. 283 НК РФ в ред. 425-ФЗ; для ИТ `5%` лимит `50%` не применяется).
   - Ставка в `ru.atcp` раскладывается на `8/100` ФБ + `17/100` РБ (ИТ `5/100 + 0/1`). При обособленных подразделениях (`tax_filing_unit` с `parent_filing_unit_id`, Прил. 5 к Листу 02 `1151006` v5.13/5.14) региональная база распределяется методом Хамильтона (`aifina-core::MoneyAllocation`).
2. **АУСН (`8%` Доходы / `20%` Д-Р, мин. `3%`, лимит `60 млн ₽`, протокол 1.3.3):**
   - `AusnBankMarkupService` (`packs/ru/connector` + `aifina-treasury`) классифицирует выписки и чеки ККТ и синхронизирует разметку по OpenAPI уполномоченных банков строго **до `7-го` числа** (сверка с ФНС к `15-му`, уплата до `25-го`); единый тариф взносов `0%` (только фиксированный травматизм СФР из `ru.atcp`).
3. **ПСН (`6%` ПВД) и асимметричный кросс-лимит `УСН + ПСН` (`20М -> 15М -> 10М`):**
   - Регистр `tax_patent_registry` ведёт сроки и платежи (`1/3` в 90 дней, `2/3` до конца патента `>= 6` мес.), `PATENT_BOOK` и уменьшение на взносы.
   - Универсальный счётчик `tax_threshold_state` суммирует кассовые доходы **УСН + ПСН** против ступенчатого порога п. 6 ст. 346.45 НК РФ из `ru.atcp`: **`<= 20.00M ₽`** (2026), **`<= 15.00M ₽`** (2027), **`<= 10.00M ₽`** (с 2028). При пробое патент переходит в `LOST_RIGHT_RETRO_USN` с ретро-пересчётом с `valid_from` патента (`packs/ru.wasm`) и зачётом стоимости патента.
4. **Туристический налог (гл. 33.1 НК РФ, `min_amount_minor = 10000`), реестр покрытия `coverage_registry.json` и имущественные налоги ЮЛ:**
   - Правила `tax_rule` используют нативное поле `min_amount_minor = 10000` (100 ₽/сутки) на юрисдикции муниципалитета (напр. `RU-SPE`). В `ru.atcp` поставляется машиночитаемый **`catalogs/coverage_registry.json`** с 4 состояниями **`TerritoryTaxCoverageState`**:
     1. `VERIFIED_NOT_INTRODUCED` — проверено по НПА, налог не введён (`0 ₽`);
     2. `VERIFIED_RATE_ACTIVE` — ставка `rate_num / rate_den` (`<= 2%` в 2026, `<= 3%` в 2027, `<= 4%` в 2028, `<= 5%` с 2029); даже при `rate_num = 0` срабатывает императивный минимум **`100 ₽/сутки`** (`10_000 * N_days`, ст. 418.7 НК РФ, Письмо ФНС **`№ ЕА-4-3/1451@`**): `T_tour = max(div_rounded((G_stay - V_stay) * rate_num, rate_den, RoundingMode::HalfUp), 10_000 * N_days)`;
     3. `CONDITIONAL_EXEMPTION` — облачный CEL-предикат льготы + локальные доказательства `requiredEvidenceAttrs` в БД организации (без тихого обнуления при отсутствии подтверждения);
     4. `UNVERIFIED_NO_PACK_COVERAGE` — детерминированный `fail-closed` отказ `TaxCoverageNotVerified` с показом ОКТМО (строго без тихого `0 ₽`).
   - По транспортному, земельному и кадастровому налогу на имущество ЮЛ с `2027-01-01` (425-ФЗ) формируются проверочные начисления в `RSBU` под сроки `28.05`, `28.08`, `28.11`, `28.03` и сверка с Сообщениями ФНС без отменённых ЕНП-уведомлений.

### Real-Code Verification / Constraints
- Все 4 режима работают через универсальные таблицы `tax_jurisdiction`, `tax_regime`, `tax_filing_unit`, `tax_rule` (`rate_num`/`rate_den`/`min_amount_minor`/`condition_cel`) и `tax_threshold_state` (`crates/aifina-tax`) без единого странового поля в ядре.

### Rejected Alternatives
- **Применение замороженного порога `20 млн ₽` (228-ФЗ) к ПСН на 2027–2029 гг.:** отвергнуто как грубая юридическая ошибка.
- **Тихий `0 ₽` при отсутствии регионального оверлея ОКТМО:** отвергнуто (`UNVERIFIED_NO_PACK_COVERAGE` fail-closed).

### Affected Modules & Phases
- `crates/aifina-tax`, `crates/aifina-treasury`, `packs/ru` (`ru.atcp`, `packs/ru.wasm`, `packs/ru/connector`).
- Фазы: `P4.3–P4.5`, `P5`, `P6`.

---

## ADR-028: Полный контур ФСБУ 2025–2027 (`crates/aifina-assets` — ФСБУ 6/26/14 ревизии ОС, ФСБУ 25 дисконтирование ППА/ОА на `rust_decimal` без float, ФСБУ 5/28 инвентаризация, ФСБУ 4/2023 БФО)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Коллизия `C-12` требует полной математической и табличной поддержки обязательных стандартов **ФСБУ 6/2020**, **ФСБУ 26/2020**, **ФСБУ 14/2022**, **ФСБУ 25/2018** (аренда и лизинг с дисконтированием во всех тарифах без `float`!), **ФСБУ 28/2023** (инвентаризация) и **ФСБУ 4/2023** (новая БФО № 157н/159н и XSD `5.11` ГИР БО) без перепроведения прошлых лет.

### Decision
1. **Темпоральные ревизии ОС, капвложений и НМА (`ФСБУ 6/2020`, `26/2020`, `14/2022`) и нелинейные пулы НУ (`crates/aifina-assets`):**
   - Таблицы `fa_asset` (ID `ast_01J...`), `fa_asset_revision` (`EXCLUDE USING gist` по `[valid_from, valid_to)`), `fa_depreciation_entry` и `fa_nu_depreciation_pool`. Капвложения на счёте `08` (`08.03/08.04/08.05`) ведутся с аналитикой **`cip_cost_item_08`** (ФСБУ 26/2020). Малоценка БУ списывается в расходы с забалансовым контролем МОЛ (`LOW_VALUE_OFFBALANCE` через `000.OB`); в НУ порог `100 000 ₽` (ст. 256 НК РФ) с поддержкой линейного и **нелинейного метода по группам 1–10** (`fa_nu_depreciation_pool`, ст. 259.2 НК РФ).
   - Переоценка относится на **`83`** (`oci_83`), обесценение (IAS 36) — обособленно на **`02.03` / `05.03`** (`Дт 91.02 Кт 02.03`, п. 38–40 ФСБУ 6/2020). Пересмотр СПИ/ликвидационной стоимости `S_salv` (п. 37 ФСБУ 6/2020), модернизация или обесценение закрывает текущую ревизию через `supersede()` и открывает перспективную `r + 1` на оставшийся срок `M_rem` с телескопическим закрытием в `S_salv` с точностью `0` копеек.

2. **Точный десятичный движок аренды и лизинга `ФСБУ 25/2018` (`rust_decimal`, `0 f32/f64`, во всех тарифах):**
   - Поддерживаются все 3 режима в `fa_lease_contract` + `fa_lease_schedule_line`: `SHORT_OR_LOW_VALUE_EXPENSE` (до 12 мес. / `<= 300 000 ₽` / упрощённый учёт — `001`), `PPA_UNDISCOUNTED_SME` (п. 14 ФСБУ 25) и `FULL_DISCOUNTED`.
   - Приведённая стоимость `OA_0` вычисляется в точной десятичной арифметике **`rust_decimal`** (`crates/aifina-assets`, `0` `f32`/`f64`, `float_arithmetic = "deny"`!) от нетто-платежей без НДС по ставке `annual_discount_rate_nano` (`MONTHLY_NOMINAL`, `DAILY_ACT_365` или итерационный Ньютон-Рафсон `XIRR_EXACT`):
     `OA_0 = SUM_{t=1..N} round_half_up(P_net_t / (1 + i_period)^t)`, `PPA_0 (01.03) = OA_0 + Adv_pre + Direct_costs + Restoration_96`.
   - Учёт на `76.07`: `Кт 76.07.1` (валовый долг с % и НДС), `Дт 76.07.5` (неамортизированный дисконт), `Дт 76.07.9` (будущий НДС), `OA_net == Кт 76.07.1 - Дт 76.07.5 - Дт 76.07.9`; в периоде `N` остатки обнуляются до `0` копеек.
   - При модификации на месяце `m` (п. 21 ФСБУ 25/2018, вкл. изменение платежей из-за НДС `22%`) месяцы `1..m-1` не перепроводятся: открывается `revision_seq + 1`; при **сужении объёма аренды** на долю `p_red` сначала пропорционально списываются ППА (`01.03`/`02.02`) и `OA_old` с результатом прекращения в P&L на **`91.01`/`91.02`**, затем переоценивается остаток.

3. **Инвентаризация `ФСБУ 28/2023` (`aifina-assets` + `aifina-stock`) и БФО `ФСБУ 4/2023` (`aifina-analytics` + `packs/ru`):**
   - 4 шага ФСБУ 28/2023: (1) пересортица `Дт 41 Кт 41` только в `RSBU` при совпадении МОЛ/периода/наименования (в НУ полный внереализационный доход излишка, п. 20 ст. 250 НК РФ); (2) оценка излишков по аналогам/справедливой стоимости; (3) нормы естественной убыли из `ru.atcp` к остатку после пересортицы (`94 -> 20/44/90.02`), сверхнорматив на виновных (`73.02`) или `91.02`; (4) входной НДС по недостачам по умолчанию не восстанавливается (`restore_vat_on_shortage = false`, ВАС РФ № 3943/11).
   - Генератор БФО **ФСБУ 4/2023** (№ 157н в ред. № 159н, формат ФНС **5.11** Приказ № ЕД-1-1/326@) строит Баланс, ОФР, ОИК и ОДДС через `SemanticQuery { statutory_safe: true }`: капекс-авансы `60.02_ос/нма - 76.ВА` в `1150`/`1110`, 12-мес. доля `67` и `76.07` в `1510`/`1520`, симметричное знаковое округление до тысяч рублей **`HALF_AWAY_FROM_ZERO`** (`sign(x) * ((abs(x) + 50_000) / 100_000)`) и **иерархический балансировщик `Top-Down Tree Largest-Remainder`** с жёсткой заморозкой якорей **`1250 == 4500 ОДДС`** (единый `fin_cash_scope`), **`1300 == 3300 ОИК`** и **`Δ1370 == 2400 - дивиденды`**.

### Real-Code Verification / Constraints
- Все вычисления дисконтирования в `crates/aifina-assets` проходят с `#[forbid(unsafe_code)]` и `clippy::float_arithmetic = "deny"`; формулы строк ГИР БО (`1105..4500`, вкл. `2420`, `2530`, `3201`, `4114`) поставляются в `packs/ru/atcp/`.

### Rejected Alternatives
- **Ограничение ФСБУ 25 только старшими тарифами:** отвергнуто — доступно во всех тарифах.
- **Дисконтирование через `f64::powf`:** отвергнуто из-за запрета `float` и платформозависимых ошибок округления.
- **Наивное построчное округление Баланса без балансировки дерева:** отвергнуто (`Актив != Пассив` в ГИР БО).

### Affected Modules & Phases
- `crates/aifina-assets`, `crates/aifina-stock`, `crates/aifina-analytics`, `packs/ru`.
- Фазы: `P6` (`aifina-assets`), `P7` (`aifina-analytics` БФО), `P10` (`aifina-stock` ФСБУ 28).

---

## ADR-029: Спецификация `.atcp` v2, Google CEL (`cel-interpreter`), `libxml2` в `aifina-parser-sandbox` (+ shadow `uppsala`) и WIT `packs/<iso>.wasm`

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0 — Universal Tax + Reuse First)

### Context
Развилка `DF-08` и коллизия `C-13` требуют единого формата доставки регуляторного контента (ставки, пороги, планы счетов, схемы XSD, маппинги XML-деклараций, печатные макеты Typst, шрифты и Контрольные соотношения ФНС/СФР) без пересборки ядра, при соблюдении чистоты `.atcp` (декларативные данные + non-Turing-complete **Google CEL**), изоляции сложных алгоритмов в верифицированном `packs/<iso>.wasm` (WASI 0.2) и замене самописного XSD-валидатора (`-3 984 LOC`) на `libxml2` внутри `aifina-parser-sandbox`.

### Decision
1. **Ацикличный подписанный пакет `.atcp` v2 (`manifest.jcs.json` + `manifest.jcs.sig`), композиция `federal_base` + `regional_overlay` и 4-случайная матрица версий:**
   - Потоковый архив (`ParserLimits`: сжатый `<= 16 МБ`, распакованный `<= 64 МБ`, файлов `<= 2048`, глубина JSON `<= 24`) принимает строго декларативный белый список `{.json, .xsd, .typ, .ttf, .otf}`: `manifest.jcs.json` (RFC 8785 JCS) + отсоединённая подпись `manifest.jcs.sig` (PureEdDSA Ed25519 по 4-ролевому TUF-корню) с хешами всех файлов и опциональной ссылкой `wasm_module_sha256` на отдельно аттестованный модуль `packs/<iso>.wasm` (`aifina-wasm-host`, WASI 0.2, 0 I/O). Внутри `.atcp` запрещены `tuf/`, симлинки, `../`, скрипты и нативные `.so`/`.dll` (**ацикличность TUF + `.atcp-bundle`**).
   - Разделение на `federal_base` (`ru-federal-{year}`, до ~3 МБ) и `regional_overlay` (`ru-reg-{code}-{year}`, 50–150 КБ с `parentBaseVersionRange` и `extensionSlots`); при межрегиональном переезде клиент держит оба оверлея `(R_old, R_new)` на 3 года карантина ст. 346.21 НК РФ.
   - **4-случайная матрица установки в `tax_pack_install` (`0 DELETE` для воспроизводимости):** (1) `ver > installed` -> установка с прогоном `golden_tests` внутри `SAVEPOINT`; (2) `ver == installed` с тем же `content_sha256` -> `noopAlreadyInstalled`; (3) `ver == installed` с иным `content_sha256` -> `IntegrityConflictRejected`; (4) `ver < installed` -> `RollbackAttemptRejected`. Отзыв методологических ошибок — только новым пакетом `N+1` с `revocationAdvisory` (`RECOMPUTE_OPEN_DRAFTS_ONLY | STAGE_AMENDED_RETURN_AND_ALERT | INFO_PROVENANCE_ONLY`).

2. **Декларативные слои `.atcp` v2 и единый DSL Google CEL (`cel-interpreter` в `crates/aifina-tax`):**
   - `jurisdictions.json`, `regimes.json`, `rules.json` (каждое правило имеет `rate_num`, `rate_den`, явный `rounding_mode`, `condition_cel`, `legal_source_ref`), `coa_profile.json`, `catalogs/coverage_registry.json`, `calendars/*.json`, `onboarding_presets.json`, `templates/*.typ`, `fonts/*`, `golden_tests/*.json`.
   - **Многофайловые XML-комплекты (`forms/{agency}/{knd}_{vers}/mapping.json`, `files[]`):** декларативная проекция `tax_entry_tag` и `SemanticQuery { statutory_safe: true }` в `windows-1251` для ФНС (НДС `1151001` **v5.12** `MAIN_NO_NDS` + `NO_NDS.8..12` с `ПризнСвед="1"` по `diff_against_base_snapshot`; УСН `1152017` v5.08/5.09; Прибыль `1151006` v5.13/5.14; 6-НДФЛ `1151100`; РСВ `1151111` v5.08 с Прил. 3.1; ЕНП `1110355` v5.03; БФО `0710099` v5.11; СФР ЕФС-1; Росстат `metaForm`).
   - **Контрольные соотношения (КС) на Google CEL (`control_ratios.json`):** `crates/aifina-tax` исполняет non-Turing-complete side-effect-free выражения на **`cel-interpreter`** со встроенными чистыми функциями агрегации строк/тегов, межформенных сверок (`peer_cell`), сдвигов периодов и целочисленного масштаба в копейках (`FULL_RUB_HALF_UP -> round_half_up(minor, 100) * 100`, допуск `50` коп.). Правила делятся на `critical_refusal` (Приказы № ЕД-7-3/164@ и № ЕД-7-15/19@ — блокируют подписание при `ks_critical_refusal_count > 0`) и `audit_risk_warning` (Письмо № СД-36-3/1314@ под НДС 22% — предупреждение с `override_reason`).
   - **WORM-квитанция `tax_declaration_snapshot` (+ `tax_declaration_file`, `tax_ks_finding`):** запечатывает `filing_unit_id`, `period_code`, `base_snapshot_id`, `pack_sha256`, `rule_snapshot_hash`, `xsd_version`, `ks_ruleset_sha256` и `ks_critical_refusal_count`; транспортный статус живёт отдельно в `tks_docflow`.

3. **Промышленная XSD-валидация поверх `libxml2` (`<= 200 LOC`) внутри `crates/aifina-parser-sandbox` (+ shadow CI на `uppsala >= 0.12.1`):**
   - Самописный `xsd_offline_validator.rs` (`3 984 LOC`) **удалён** по Манифесту Reuse First.
   - Крейт **`crates/aifina-xml-xsd`** реализует трейт `XsdValidator` (`crates/aifina-ports`) тонкой обёрткой **`<= 200 LOC`** над **`libxml2`** (с патчами поверх `2.15.4`, `XML_PARSE_NONET`, **жёсткий запрет `XML_PARSE_NOENT`, `XML_PARSE_DTDLOAD` и `<!DOCTYPE>`**, пред-декодирование `windows-1251 -> UTF-8` через `encoding_rs 0.8`), исполняемой **строго внутри `crates/aifina-parser-sandbox`** (`bwrap --unshare-net --tmpfs /run` на Linux / `sandbox-exec` на macOS / Win32 `JobObject` на Windows — полная изоляция CVE-2025-49794/49796 и CVE-2026-6732/86144/137067/137072/137075).
   - В CI (`P6.3/P6.5` и `aifina-ci`) прогоняется обязательный дифференциальный shadow-тест `libxml2` против чисто-Rust валидатора **`uppsala >= 0.12.1`** на боевых XSD ФНС (УПД `5.03`, МЧД `003`, НДС `5.12`, БФО `5.11`, `ON_OTTRNDS 5.04`).

### Real-Code Verification / Constraints
- Формат `.atcp` v2, WIT `aifina:tax@1.0.0`, Google CEL и пины `libxml2`/`quick-xml >= 0.41.0`/`uppsala >= 0.12.1` закреплены в [`specs/v2/01`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) и [`specs/v2/02`](../specs/v2/02-universal-tax-engine-and-packs.md).

### Rejected Alternatives
- **Самописный XSD-валидатор `xsd_offline_validator.rs` (`3 984 LOC`) или кастомный язык выражений КС:** отвергнуты по Манифесту Reuse First в пользу `libxml2` в `aifina-parser-sandbox` и стандарта Google CEL.
- **Запуск `libxml2` напрямую в адресном пространстве `aifina-server` без песочницы:** отвергнут из-за C-уязвимостей парсера XML.

### Affected Modules & Phases
- `crates/aifina-tax`, `crates/aifina-xml-xsd`, `crates/aifina-parser-sandbox`, `crates/aifina-wasm-host`, `packs/ru`.
- Фазы: `P1.5` (Wave 0 снос `xsd_offline_validator.rs` + `libxml2` в `aifina-parser-sandbox`), `P4.1–P4.6` (`.atcp` v2 + CEL + `packs/ru.wasm`), `P6.3/P6.5` (shadow-тест `libxml2` vs `uppsala`).

---

## ADR-030: Clean-Room конвейер Law Watch Agent + Adversarial Verifier + 500-Profile Shadow Polygon + HITL

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Коллизия `C-19` и риск `UV-6` ставят две задачи: (1) юридически чисто отслеживать изменения НК РФ, ФСБУ и форматов ФНС/СФР без парсинга охраняемых авторским правом баз КонсультантПлюс / Гарант / 1С:ИТС, и (2) преодолеть потолок точности «сырых» LLM на отсылочных нормах и собрать стартовый `packs/ru` компактной командой без операционного тупика ключей TUF (`V-9`).

### Decision
1. **100% Clean-Room мониторинг 6 государственных первоисточников (пп. 1 п. 6 ст. 1259 ГК РФ):**
   - Домены коммерческих СПС заблокированы на egress-шлюзе `Proxyma`. Сбор ведётся исключительно из 6 госканалов с контролем деградации `regcloud_source_cursor`:
     1. REST API `publication.pravo.gov.ru` (`/api/BlockStatistics/daily`, `/api/PublicBlocks`, `/api/Document?eoNumber=...`, `2 req/s`);
     2. Краулер `sozd.duma.gov.ru/bill/{id}` и реестра `/oz` Комитета ГД по бюджету и налогам;
     3. `regulation.gov.ru` (проекты приказов на стадии ОРВ);
     4. Файловый реестр форматов ФНС `СФНД (SFND.TXT)` и XSD-архивы на `nalog.gov.ru`;
     5. ZIP-релизы Альбома форматов ЕЦП на `sfr.gov.ru/info/af/` и шаблоны `metaForm` на `rosstat.gov.ru/monitoring`;
     6. Открытые данные ГАР/ФИАС (`fias.nalog.ru/opendata/`) и классификаторы КБК (`budget.gov.ru`).
   - Консолидированные редакции НК РФ строятся структурным накатчиком в `KnowKit` со снапшотами `R0/R1/R2` до абзаца.

2. **Многоступенчатый конвейер верификации ИИ (`Extractor != Adversarial Verifier` + `500-Profile Shadow Polygon` + `Side-by-Side HITL`):**
   - **Stage 2 (Structural Amending-Law Parser):** разбирает клаузы изменений, подтягивает отсылочные нормы до глубины 2 из `KnowKit`, маркирует конструкции «за исключением» флагом `REQUIRE_EXCLUSION_PAIR_TEST` и подаёт атомарный контекст `1..4 КБ`.
   - **Stage 3a (Citation & Art. 5 NK RF Gate):** посимвольная сверка `verbatim_quote` с `KnowKit` и проверка `valid_from` по ст. 5 НК РФ (запрет обратной силы ухудшающих норм).
   - **Stage 3b (Cross-Family Adversarial Verification):** `Extractor Agent` генерирует JSON/CEL-патч `.atcp` v2, а изолированный `Adversarial Verifier` из **другого семейства LLM** (не видящий патч экстрактора!) синтезирует граничные `golden_tests` (`+-1` коп. и негативные на исключения). Несовпадение выставляет `disagreement_flag = true`.
   - **Stage 4 (500-Profile Shadow Polygon):** в песочнице `aifina-parser-sandbox` (`bwrap --unshare-net`) пакет проверяется через `ParserLimits` + `libxml2` XSD + `crates/aifina-tax` и прогоняется на **500 синтетических профилях ЮЛ/ИП** со сверкой бласт-радиуса (патч региона `X` не затрагивает ни один профиль региона `Y`).
   - **Stage 5 (Side-by-Side HITL & Circuit Breaker):** 4-колоночный UI ревью с очередями `A` (федеральные ставки/XSD/КС — 2 аудитора), `B` (регионы/КБК — 1 аудитор), `C` (календарь/ФИАС — 1 методолог); при доле отклонённых патчей `> 5%` на окне 20 задач автосинтез останавливается circuit-breaker'ом.

```mermaid
flowchart LR
    GOV["6 Госканалов НПА РФ (Clean-Room ст. 1259 ГК)"] --> DIFF["Stage 2: Атомарный Diff + Отсылки KnowKit"]
    DIFF --> EXT["Stage 3: Extractor LLM != Adversarial Verifier LLM"]
    EXT --> POLY["Stage 4: aifina-parser-sandbox + libxml2 + 500-Profile Polygon"]
    POLY --> HITL["Stage 5: Side-by-Side HITL (Queues A / B / C)"]
    HITL --> TUF["Stage 6: YubiKey Ed25519 TUF + Air-Gap .atcp-bundle"]
```

3. **Бюджет сборки `ru-federal-2026` и эволюция ключей TUF (`YubiKey 1-of-2 -> 2-of-3`):**
   - Стартовый релиз `ru-federal-2026.atcp` + 15 приоритетных региональных оверлеев и корпус `270+` Golden Statutory Tests собираются за **6 недель** силами **1.5 FTE** аудиторов (`152` аудит-часа; сопровождение `24–32 ч/мес`).
   - **TUF `V-9` + Air-Gap `TrustedImportClock`:** роль `root` (TTL 365 дн.) — `2-of-3` офлайн `YubiKey 5 FIPS (Ed25519)`. Делегированная `targets/ru-federal` (TTL 90 дн.) стартует на M1 с **`1-of-2` YubiKey** + 2 записи `APPROVE` в `regcloud_hitl_review`, мигрируя к **`2-of-3` YubiKey** на M2 без переустановки клиентов; `snapshot` (14 дн.) и `timestamp` (3 дн.) подписываются онлайн KMS/HSM во внешнем TUF-репозитории / `.atcp-bundle`. Для Air-Gap `OfflineBundleTufVerification` (`crates/aifina-tax`) проверяет свежесть относительно монотонных часов **`TrustedImportClock`** (`max_observed_utc`, окно носителя **`90 дней`** от `exportedAtUtc`, с сохранением бессрочной работы установленных пакетов по `INV-REGC-9`).
   - При ретроактивных законах, улучшающих положение плательщика (п. 4 ст. 5 НК РФ), закрытые периоды (`FILED_LOCKED`) не переписываются — генерируется типизированный **`AmendmentProposal`** с diff старого и нового `rule_snapshot_hash`.

### Real-Code Verification / Constraints
- Опирается на сервисы экосистемы Axioma (`KnowKit`, `Proxyma`, `Vaulter`) и Rust-верификаторы `crates/aifina-tax` / `crates/aifina-xml-xsd` / `crates/aifina-parser-sandbox`.

### Rejected Alternatives
- **Скрапинг КонсультантПлюс / Гарант / 1С:ИТС:** отвергнуто (ст. 1260, 1334 ГК РФ).
- **Единственная LLM без Adversarial Verifier и HITL:** отвергнуто из-за риска инверсии исключений.
- **Хранение приватного ключа `targets` на облачном сервере:** отвергнуто.

### Affected Modules & Phases
- `crates/aifina-tax` (`AtcpLoader`, `TrustedImportClock`), `packs/ru`, облачный конвейер `regcloud_pipeline`.
- Фазы: `P4`, `P8`, `P12`.

---

## ADR-031: Стратегия сдачи отчётности TaxSubmissionPort (`packs/ru/connector` Outbox, OEM Астрал + Контур.Экстерн + офлайн XML/PDF417, `HumanActorProof`, триггер 20k юрлиц)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Развилка `DF-09` требует юридически законной и отказоустойчивой архитектуры отправки отчётности в ФНС, СФР и Росстат во всех 3 контурах. Постановление Правительства РФ № 313 и Письмо ФСБ № С-2133 запрещают шифрование/подписание отчётности третьих лиц на сервере SaaS-вендора без лицензии ФСБ, а авария шлюза «1С-Отчётность» 12.10.2026 доказала недопустимость зависимости от единственного спецоператора ТКС.

### Decision
1. **Единый порт `TaxSubmissionPort` (`crates/aifina-ports`) + асинхронные адаптеры в `packs/ru/connector` (через `Outbox` и `HumanActorProof`):**
   - Метод `submit_signed_container` требует криптографически подтверждённый **`HumanActorProof`** (`0` авто-подписания и `0` сетевых вызовов внутри DB-транзакции проведения):
   - **Primary OEM адаптер (`AstralPlatformAdapter`):** `Astral.Platform` (API Отчётность + ЕНС + МЧД + УКЭП, ГОСТ TLS через `Proxyma`, long-polling).
   - **Secondary / Failover адаптер (`KonturExternAdapter`):** `Контур.Экстерн REST API v1.1` (`Drafts -> Check -> Prepare -> Send`, `urn:docflow:fns534-ion`) для холдингов и горячего failover.
   - **Autonomous Offline адаптер (`StandaloneXmlPdf417Adapter`):** 100% локальная выгрузка проверенного `libxml2` комплекта `.xml` (`windows-1251`) и машиночитаемых бланков с `PDF417` через `crates/aifina-render` (`Typst 0.15.1`).
2. **Лицензионный периметр ФСБ (ПП РФ № 313) и поддержка МЧД 2026+:**
   - В **Cloud SaaS** серверы `aifina-server` формируют и валидируют открытый XML, **никогда не получая закрытые ключи клиентов**: подписание УКЭП и расшифровка ТКС v7.3 (Приказ ФНС № ЕД-1-26/236@) выполняются локально у плательщика (`CryptoProvider` / КриптоПро Browser Plug-in в `apps/aifina-web` / PKCS#11 в `apps/aifina-client`) либо в сертифицированном облачном `КриптоПро DSS / HSM` спецоператора с 2FA («Госключ» / «Моя подпись ФНС»). В **On-Prem** криптооперации идут внутри контура юрлица для собственных нужд (п. 25 ПП № 313).
   - Поддерживаются **МЧД ФНС 5.03** (и legacy `5.02`), универсальная **МЧД 003 (`EMCHD_1`)** и **МЧД СФР 2.0**.
3. **Конечный автомат квитанций `tks_docflow`, таймеры ст. 23 / 88 / 93 / 93.1 НК РФ и триггер 20 000 юрлиц:**
   - `tks_docflow` владеет транспортным статусом (`SENT_PDO -> ACCEPTED_BY_FNS | ACCEPTED_CAMERAL_PENDING -> ENTERED_AIS_NALOG3 | REJECTED_BY_FNS`, цепочка `parent_docflow_id` без мутации `tax_declaration_snapshot`) и депонирует контейнеры через `FileCustodyPort` (`Vaulter` Legal Hold `>= 6 лет`).
   - По Требованию ФНС (`КНД 1165050` в `tks_demand`): сторожевой таймер **6 рабочих дней** на Квитанцию о приёме (п. 5.1 ст. 23 НК РФ — защита от ст. 76 НК РФ), затем **5 рабочих дней** для камеральных пояснений НДС (п. 3 ст. 88 НК РФ, `ON_OTTRNDS` v5.04 `КНД 1160200`) и встречных требований вне проверки (**ст. 93.1 п. 5 НК РФ**), либо **10 рабочих дней** при проверке по **ст. 93 п. 3 НК РФ** (с уведомлением о продлении `КНД 1125045`).
   - **Экономический триггер собственного ОЭД (Приказ № ЕД-7-26/546@ + лицензии ФСБ):** строго при достижении **20 000 активных платящих организаций** с модулем отчётности (ввод к `25 000+`).

### Real-Code Verification / Constraints
- `TaxSubmissionPort` объявлен в `crates/aifina-ports`, а все РФ-адаптеры изолированы в `packs/ru/connector` с исходящим транспортом через `EgressPort` (`Proxyma`) и `Outbox`.

### Rejected Alternatives
- **Собственный ОЭД + КриптоПро HSM до релиза `M1`:** отвергнуто из-за задержки 9–12 мес. и убыточности до 20k юрлиц.
- **Серверное подписание отчётности облачных клиентов ключом на сервере AiFina:** отвергнуто (ПП РФ № 313, ч. 1 ст. 13.13 КоАП РФ).

### Affected Modules & Phases
- `crates/aifina-ports` (`TaxSubmissionPort`), `crates/aifina-render`, `packs/ru/connector` (`AstralPlatformAdapter`, `KonturExternAdapter`, `StandaloneXmlPdf417Adapter`, `tks_docflow`, `tks_demand`).
- Фазы: `P4.7`, `P6.3`, `P12`.

---

## ADR-032: Трёхсубсчётная модель ЕНС (`68.90 / 68.90.R / 68.90.P`), 7 очередей / траншевые пени ст. 75 в `packs/ru.wasm` и 4-проходная автосверка

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0)

### Context
Ведение ЕНС в РФ требует точного учёта асимметрии сроков уведомлений `КНД 1110355` v5.03 и уплаты ЕНП, отложенного признания возмещения НДС и уточнёнок к уменьшению до завершения камеральной проверки (**подп. 3.1 п. 5 ст. 11.3 НК РФ**), расформировки резерва при недоимке (**п. 8 ст. 45 и ст. 78 НК РФ**), 7 очередей распределения п. 8 ст. 45 / пропорционального сплита п. 10 и кусочно-ступенчатых пеней по траншам (**ст. 75 НК РФ**) — при строгом запрете упоминания `68.90` внутри `crates/aifina-tax`.

### Decision
1. **Трёхсубсчётная модель ЕНС (`68.90` + `68.90.R` + `68.90.P` из `packs/ru/atcp/coa_profile.json`) и регистр `ens_ledger_6890`:**
   - **`68.90`** («ЕНС — свободное сальдо»): Дт — перечисления ЕНП (`Дт 68.90 Кт 51`), Кт — перенос совокупной обязанности строго **на дату срока уплаты НК РФ** (`Дт 68.xx / 69.09 Кт 68.90`; НДС — `3 x 1/3` на `28-е` числа; травматизм СФР `69.11` изолирован от ЕНС).
   - **`68.90.R`** («Резерв предстоящих платежей ЕНС») в разрезе `(КБК, КПП, ОКТМО, statutory_due_date)`: `Дт 68.90.R Кт 68.90` по `КНД 1150057` или досрочным уведомлениям. При недоимке по иному налогу алгоритм `packs/ru.wasm` исполняет **`RESERVE_CANCEL_ON_ARREARS`** (`Дт 68.90 Кт 68.90.R`, п. 8 ст. 45 / п. 6 ст. 78 НК РФ).
   - **`68.90.P`** («Ожидание камерального подтверждения», **`ACCEPTED_CAMERAL_PENDING`**, подп. 3.1 п. 5 ст. 11.3 НК РФ): НДС к возмещению (стр. `050` без ст. 176.1) и уменьшение по уточнёнкам (`НомерКорр > 0`) **жёстко исключены из свободной ликвидности `free_cash_b0`** до `CAMERAL_APPROVED -> Дт 68.90 Кт 68.90.P`. Тройной инвариант: `Saldo(68.90) == Free_Saldo_1160082`, `Saldo(68.90.R) == Reserved_Upcoming_1160082`, `Saldo(68.90.P) == Pending_Cameral`.

2. **Регистр уведомлений `ens_notification_line`, календарь 2026–2027 и алгоритм 7 очередей + 3-ступенчатых пеней в `packs/ru.wasm`:**
   - Строки `КНД 1110355` версионируются в **`ens_notification_line`** по `(kbk_20, oktmo, kpp, period_code)` через `supersedes_line_id`:
     - **НДФЛ агента (раздельно по КБК 5-ступ. базы, РК/СН и дивидендов):** `1..22` -> уведомление `25-го`, уплата `28-го`; `23..конец` (`янв–нояб`) -> уведомление `3-го`, уплата `5-го`; декабрь `23.12..31.12` (`34/13`) -> последний рабочий день года (`30.12.2026`, `30.12.2027`).
     - **Предварительные уведомления (с `01.09.2026` по 425-ФЗ)** и **CEL-защита Приказа № ЕД-7-15/19@:** блокировка подачи за 3-й месяц РСВ, НДС, годового УСН и периодов со сданной декларацией; легитимные отрицательные уведомления УСН; отключение имущественных уведомлений ЮЛ с I кв. 2027 г.
   - **Чистая WASM-процедура `packs/ru.wasm` (`run-period-procedure` с batch prefetch):** исполняет распределение платежей по **7 очередям п. 8 ст. 45 НК РФ** с пропорциональным сплитом п. 10 (через `MoneyAllocation`), ведёт транши `ens_arrears_tranche` (`1..30`, `31..90`, `91+`) и вычисляет ежедневные пени в `i128` по ключевой ставке ЦБ и темпоральной шкале из `ru.atcp` (базовая `1/300 -> 1/150 -> 1/300` п. 4 и спецрежим п. 5.1 ст. 75 НК РФ) с обнулением за дни положительного сальдо `68.90 + 68.90.R` (Письмо ФНС № БВ-4-7/14776), возвращая `ledger-delta` в универсальный `tax_ledger_entry` (`TREASURY_LIABILITY`, `TREASURY_PAYMENT`, `PENALTY_ACCRUAL`).

3. **Четырёхпроходный алгоритм автосверки `EnsReconciliationEngine` (`packs/ru/connector`, `КНД 1160082` + `КНД 1120502`):**
   - По расписанию (`29-е` и `6-е` число) через `TaxSubmissionPort` отправляется ИОН-запрос `КНД 1166101` (v5.07, `xml`) -> `КНД 1160082` (с 4 приложениями) и `КНД 1120502`:
     1. **Проход 1 (Инвариант сальдо на дату `T`):** `fns_free_saldo == local_6890` и `fns_reserved == local_6890r` -> `MATCHED_EXACT`.
     2. **Проход 2 (Двудольное точное связывание):** по `(direction, kbk_20, kpp, oktmo, statutory_due_date, signed_amount_minor)`.
     3. **Проход 3 (Классификация 5 первопричин):** `OKTMO_OR_KPP_MISMATCH`, `UNRECORDED_PENALTY_OR_FINE`, `PROPORTIONAL_FIFO_ALLOCATION`, `PAYMENT_IN_TRANSIT`, `UNDECLARED_FNS_ASSESSMENT`.
     4. **Проход 4 (Готовые проекты действий — `0` автомутаций ГК без человека):** черновик `Дт 91.02 (99.01) Кт 68.90` либо корректирующее двухстрочное `КНД 1110355` + **Акт сверки `КНД 1160070`** для оспаривания пеней.

```mermaid
flowchart TD
    ION["packs/ru/connector: КНД 1166101 v5.07 -> XML КНД 1160082 + КНД 1120502"] --> P1{"Проход 1: Сальдо 68.90 и 68.90.R == ФНС?"}
    P1 -->|"Да (0 коп.)"| OK["MATCHED_EXACT"]
    P1 -->|"Нет"| P2["Проход 2: Exact Bipartite Match (КБК, КПП, ОКТМО, Срок, Копейки)"]
    P2 --> P3["Проход 3: Классификация остатка (5 кодов первопричин)"]
    P3 --> P4["Проход 4: Проекты действий (Справка пеней 91.02 / Уточн. 1110355 / Акт 1160070)"]
```

### Real-Code Verification / Constraints
- `crates/aifina-tax` оперирует только универсальными `entry_kind` (`TREASURY_LIABILITY`, `TREASURY_PAYMENT`, `PENALTY_ACCRUAL`) и `gl_account_code` из `coa_profile.json`; коды `68.90*`, 7 очередей и формулы пеней полностью изолированы в `packs/ru`.

### Rejected Alternatives
- **Единый плоский счёт `68.90` без `68.90.R` и `68.90.P`:** отвергнуто — создаёт мнимые расхождения со Справкой `КНД 1160082` и завышает свободную ликвидность `free_cash_b0` на неподтверждённый камералкой НДС.
- **Перенос налогов на `68.90` датой конца месяца вместо срока уплаты:** отвергнуто — показывает фиктивную недоимку с 1-го по 27-е число.

### Affected Modules & Phases
- `crates/aifina-tax`, `crates/aifina-wasm-host`, `packs/ru` (`ru.atcp`, `packs/ru.wasm`, `packs/ru/connector`).
- Фазы: `P4.4`, `P4.7`, `P5`, `P6`, `P8` (AI ENS Reconciler).

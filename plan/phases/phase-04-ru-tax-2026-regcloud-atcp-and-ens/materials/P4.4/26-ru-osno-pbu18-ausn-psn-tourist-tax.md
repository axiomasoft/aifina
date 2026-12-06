# P4.4 · Материал #26 — `packs/ru.wasm`: ОСНО `25%` + 3-канальный ПБУ 18/02 № 121н, АУСН `8%/20%` (1.3.3), ПСН (`20M→15M→10M`) и Муниципальный турналог (`RU-SPE`)

> **Карточка задачи:** [`P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md`](../../P4.4-osno-25pct-ausn-psn-and-tourist-tax-engines.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)

---

## 1. Карта файлов, крейтов и точных пинов

`crates/aifina-rs/crates/aifina-tax/**` **не изменяется (`0` правок)**. В Rust-исходниках `packs/ru/wasm/src/{osno,ausn,psn,local_taxes}` соблюдается `AxiomaNoTaxLiterals`: запрещены литералы `1500000000`, `2000000000`, `2030-12-31` и любые `f32`/`f64` — ставки (`8/100`, `17/100`, `5/100`), лимит убытков (`5000/10000`), кросс-пороги ПСН и `min_amount_minor = 10000` турналога читаются из `packs/ru/atcp/`.

| Путь файла | Ответственность |
|---|---|
| `packs/ru/atcp/rules/osno_ausn_psn_local_rules.json` | Декларативные правила: ОСНО `8/100 + 17/100`, ИТ `5/100 + 0/100`, кап убытков `50%` до `2030-12-31`, АУСН `8/100` / `20/100` + мин. `3/100` + лимит `60M`, ПСН `6/100` + `20M→15M→10M`, турналог `RU-SPE` с `min_amount_minor = 10000` и CEL-выражением `max_minor(...)` |
| `packs/ru/wasm/src/osno/profit_tax_25_and_pbu18.rs` | Процедуры `RU_OSNO_PROFIT_25` (YTD база, амортпремия `10%/30%`, FIFO пул убытков `<= 50%`, aggregate-first `MoneyAllocation`) и `ru.cit.pbu18_balance_method` (`RU_OSNO_PBU18_121N`: 3 канала `PNL|OCI|EQUITY`) |
| `packs/ru/wasm/src/osno/branch_appendix5_allocator.rs` | Процедура `RU_OSNO_BRANCH_APP5`: алгоритм Хамильтона, доли в масштабе `10^7` (`10_000_000 = 100.00000%`), остаток на головное ОП |
| `packs/ru/wasm/src/ausn/monthly_settlement.rs` | Процедура `RU_AUSN_MONTHLY`: `8%/20%`, мин. `3%`, перенос убытков, протокол `1.3.3`, взнос СФР `69.11` (`1/12`) |
| `packs/ru/wasm/src/psn/patent_and_cross_limit.rs` | Процедура `RU_PSN_CROSS_LIMIT`: расчёт ПВД по дням, разбивка `1/3 + 2/3`, асимметричный кросс-лимит `20M→15M→10M`, ретро-слёт `LOST_RIGHT_RETRO_USN` |
| `packs/ru/wasm/src/local_taxes/tourist_and_property.rs` | Процедуры `RU_TOURIST_TAX` (4 состояния `TerritoryCoverageState`, `min_amount_minor = 10000`) и `RU_CORP_PROPERTY_VERIFY` (подавление `1110355` с `2027-Q1`) |
| `packs/ru/connector/src/regimes/osno_close_adapter.rs` | Реализация `CurrentProfitTaxClosePort` (`Stage 8` `MonthCloseDAG`) через `CumulativeTargetPoster` |
| `packs/ru/connector/src/regimes/ausn_bank_markup_outbox.rs` | Асинхронная отправка разметки банка по протоколу `1.3.3` до 7-го числа через `OutboxPort` -> `EgressPort` (`INV-NO-IO-IN-TX`) |
| `packs/ru/connector/migrations/{pg,sqlite}/0015_ru_osno_ausn_psn_patents_and_tourist_tax.sql` | `ru_tax_loss_pool`, `ru_ausn_monthly_settlement`, `ru_patent_registry` + Paired `FORCE RLS` / SQLite `STRICT` |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Балансовый ПБУ 18/02 № 121н (`ru.cit.pbu18_balance_method`, 3 канала `PNL|OCI|EQUITY`)
Приказ Минфина от 20.08.2026 № 121н (обязателен с отчётности за 2026 г., ИС-учет-70 от 23.09.2026): переоценка ОНА (`09`) и ОНО (`77`) при смене ставки (`20% -> 25%`) разносится строго в исходный канал операции (счета из `coa_profile.json`):
- **`PNL` → счёт `99` (`99.02.О`):** обесценение запасов/ОС (ФСБУ 5/6), оценочные резервы (ПБУ 8/2010), аренда (ФСБУ 25/2018), финвложения (ПБУ 19/02).
- **`OCI` → счёт `83`:** переоценка ОС (ФСБУ 6/2020) и НМА (ФСБУ 14/2022), курсовые разницы зарубежной деятельности (ПБУ 3/2006 п. 19).
- **`EQUITY` → счёт `84` (или `83`):** ретроспективный пересчёт смены учётной политики (ПБУ 1/2008 п. 15), исправление существенных ошибок прямо в капитале.

```rust
#![forbid(unsafe_code)]

use crate::math::{div_rounded_i128, parse_i64_str, parse_rounding_mode, RoundingMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Pbu18Channel {
    Pnl,
    Oci,
    Equity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BalanceItemKind {
    Asset,
    Liability,
    LossCarryforward, // п. 11 ПБУ 18/02: прямая ВВР
}

#[derive(Debug, Deserialize)]
pub struct Pbu18BalanceItem {
    pub item_id: String,
    pub kind: BalanceItemKind,
    pub origin_channel: Pbu18Channel,
    pub channel_account: String,         // из coa_profile ("99.02.О" | "83" | "84")
    pub opening_td_minor: String,        // >0 НВР (ОНО), <0 ВВР (ОНА)
    pub carrying_amount_minor: String,
    pub tax_base_minor: String,
    pub opening_ona_minor: String,       // сч. 09 >= 0
    pub opening_ono_minor: String,       // сч. 77 >= 0
}

#[derive(Debug, Deserialize)]
pub struct Pbu18BatchSnapshot {
    pub reporting_date: String,
    pub old_rate_num: i64,
    pub old_rate_den: i64,
    pub new_rate_num: i64,
    pub new_rate_den: i64,
    pub rounding_mode: String,
    pub accounting_profit_before_tax_minor: String,
    pub current_cit_declaration_minor: String,
    pub balance_items: Vec<Pbu18BalanceItem>,
}

#[derive(Debug, Serialize)]
pub struct Pbu18ChannelTotal {
    pub channel: Pbu18Channel,
    pub rate_change_net_minor: i64,      // эффект смены ставки (ΔОНА - ΔОНО)
    pub period_movement_net_minor: i64,  // текущее движение разницы по новой ставке
}

#[derive(Debug, Serialize)]
pub struct Pbu18BatchResult {
    pub closing_ona_total_minor: i64,
    pub closing_ono_total_minor: i64,
    pub total_delta_ona_minor: i64,
    pub total_delta_ono_minor: i64,
    pub channel_totals: Vec<Pbu18ChannelTotal>,
    pub permanent_tax_diff_pnl_minor: i64, // п. 25 ПБУ 18/02: ПНР/ПНД
}

/// Закон сохранения (T11_PBU18_121N_CONSERVATION):
/// total_delta_ona_minor - total_delta_ono_minor == sum(rate_change_net + period_movement_net) по 3 каналам.
pub fn evaluate_pbu18_balance_method(snap: &Pbu18BatchSnapshot) -> Result<Pbu18BatchResult, String> {
    let rm = parse_rounding_mode(&snap.rounding_mode)?;
    if snap.old_rate_den <= 0 || snap.new_rate_den <= 0 {
        return Err("rate_den must be > 0".into());
    }

    let mut ch_rate = [0_i64; 3]; // 0=PNL, 1=OCI, 2=EQUITY
    let mut ch_move = [0_i64; 3];
    let mut close_ona_sum = 0_i64;
    let mut close_ono_sum = 0_i64;
    let mut open_ona_sum = 0_i64;
    let mut open_ono_sum = 0_i64;

    for item in &snap.balance_items {
        let open_td = parse_i64_str(&item.opening_td_minor)?;
        let carrying = parse_i64_str(&item.carrying_amount_minor)?;
        let tax_base = parse_i64_str(&item.tax_base_minor)?;
        let open_ona = parse_i64_str(&item.opening_ona_minor)?;
        let open_ono = parse_i64_str(&item.opening_ono_minor)?;

        // Знаковая временная разница на отчётную дату: >0 => НВР (ОНО 77), <0 => ВВР (ОНА 09)
        let close_td = match item.kind {
            BalanceItemKind::Asset => carrying - tax_base,
            BalanceItemKind::Liability => tax_base - carrying,
            BalanceItemKind::LossCarryforward => -tax_base.abs(),
        };

        // 1. Входящий чистый отложенный налог (ONA - ONO) и его переоценка на новую ставку
        let open_net_dt = open_ona - open_ono;
        let revalued_open_net_dt = i64::try_from(div_rounded_i128(
            (-open_td as i128) * (snap.new_rate_num as i128),
            snap.new_rate_den as i128,
            rm,
        )?)
        .map_err(|_| "revalued_open overflow")?;
        let rate_change_net = revalued_open_net_dt - open_net_dt;

        // 2. Закрывающий отложенный налог по новой ставке
        let close_net_dt = i64::try_from(div_rounded_i128(
            (-close_td as i128) * (snap.new_rate_num as i128),
            snap.new_rate_den as i128,
            rm,
        )?)
        .map_err(|_| "close_net overflow")?;
        let period_move_net = close_net_dt - revalued_open_net_dt;

        let (close_ona, close_ono) = if close_net_dt >= 0 {
            (close_net_dt, 0)
        } else {
            (0, -close_net_dt)
        };

        open_ona_sum += open_ona;
        open_ono_sum += open_ono;
        close_ona_sum += close_ona;
        close_ono_sum += close_ono;

        let idx = match item.origin_channel {
            Pbu18Channel::Pnl => 0,
            Pbu18Channel::Oci => 1,
            Pbu18Channel::Equity => 2,
        };
        ch_rate[idx] += rate_change_net;
        ch_move[idx] += period_move_net;
    }

    let total_delta_ona = close_ona_sum - open_ona_sum;
    let total_delta_ono = close_ono_sum - open_ono_sum;
    let all_channels_net: i64 = (0..3).map(|i| ch_rate[i] + ch_move[i]).sum();
    if total_delta_ona - total_delta_ono != all_channels_net {
        return Err("PBU 18/02 3-channel conservation invariant violated".into());
    }

    let acc_profit = parse_i64_str(&snap.accounting_profit_before_tax_minor)?;
    let cur_cit = parse_i64_str(&snap.current_cit_declaration_minor)?;
    let conditional_cit = i64::try_from(div_rounded_i128(
        (acc_profit as i128) * (snap.new_rate_num as i128),
        snap.new_rate_den as i128,
        rm,
    )?)
    .map_err(|_| "conditional_cit overflow")?;
    // ПНР/ПНД (п. 25 ПБУ 18/02): current_cit - conditional_cit + deferred_tax_pnl_net
    let permanent_tax_diff_pnl_minor = cur_cit - conditional_cit + (ch_rate[0] + ch_move[0]);

    Ok(Pbu18BatchResult {
        closing_ona_total_minor: close_ona_sum,
        closing_ono_total_minor: close_ono_sum,
        total_delta_ona_minor: total_delta_ona,
        total_delta_ono_minor: total_delta_ono,
        channel_totals: vec![
            Pbu18ChannelTotal { channel: Pbu18Channel::Pnl,    rate_change_net_minor: ch_rate[0], period_movement_net_minor: ch_move[0] },
            Pbu18ChannelTotal { channel: Pbu18Channel::Oci,    rate_change_net_minor: ch_rate[1], period_movement_net_minor: ch_move[1] },
            Pbu18ChannelTotal { channel: Pbu18Channel::Equity, rate_change_net_minor: ch_rate[2], period_movement_net_minor: ch_move[2] },
        ],
        permanent_tax_diff_pnl_minor,
    })
}
```

### 2.2 `RU_OSNO_PROFIT_25` (FIFO убытки `<= 50%`, aggregate-first `MoneyAllocation` и Прил. 5 Хамильтона)
```rust
/// 1. Списание убытков прошлых лет (ст. 283 НК РФ в ред. 425-ФЗ):
///    если reporting_date <= loss_50pct_cap_until (из .atcp), max_deduction = div_rounded(base * cap_num, cap_den, HalfUp).
/// 2. Aggregate-first `MoneyAllocation`:
///    total_tax_rub = mul_rational(taxable_base, total_rate_num, total_rate_den, WholeUnitHalfUp) [25% или ИТ 5%]
///    fb_tax_rub    = mul_rational(taxable_base, fb_rate_num, fb_rate_den, WholeUnitHalfUp)       [8% или ИТ 5%]
///    rb_tax_rub    = total_tax_rub - fb_tax_rub                                                   [17% или ИТ 0%, 0 потерь рубля]
/// 3. Приложение 5 по ОП (`branch_appendix5_allocator.rs`):
///    Для каждого ОП i: raw_weight_i = (fot_i / total_fot + os_i / total_os) / 2 ->
///    точное распределение `10_000_000` (100.00000%) и `rb_tax_rub` методом наибольших остатков Гамильтона,
///    тай-брейк в пользу головного подразделения (is_head = true), затем лексикографически по КПП.
```

### 2.3 АУСН `8%/20%`, асимметричный кросс-лимит ПСН (`20M→15M→10M`) и Турналог (`RU-SPE`)
- **АУСН (`RU_AUSN_MONTHLY`):**
  - Валидация лимитов из `.atcp`: `ytd_income <= ausn_cap_minor` (`60M`), `avg_headcount <= 5`, `is_ausn_authorized_bank == true`, `branches_count == 0`.
  - Для `INCOME_MINUS_EXP_20`: `calc_tax = max_minor(mul_rational(max_minor(inc - exp - carried_loss, 0), 20, 100, "HALF_UP"), mul_rational(inc, 3, 100, "HALF_UP"))`.
  - Разметка операций (`TAXABLE_INC | TAXABLE_EXP | NON_TAXABLE`) отправляется через `OutboxPort` по протоколу ФНС **1.3.3** до 7-го числа следующего месяца (`INV-NO-IO-IN-TX`). Декларации УСН/6-НДФЛ/РСВ физически блокируются (`aifina.tax.declaration_exempt_on_ausn`).
- **ПСН (`RU_PSN_CROSS_LIMIT`):**
  - Стоимость патента: `div_rounded_i128(pvd_minor * rate_num * patent_days, rate_den * days_in_year, HalfUp)`; при сроке `<= 6` мес. — 1 платёж до `valid_to`, при `6..12` мес. — `1/3` за 90 дней и `2/3` до `valid_to`.
  - **Кросс-лимит `usn_cash_ytd + psn_cash_ytd` (п. 6 ст. 346.45 НК РФ):** `20M` (2026) → **`15M` (2027 — проверка и по 2026 г. при выдаче, и по 2027 г.!)** → `10M` (2028+). **Не путать с заморозкой `228-ФЗ` 20M для НДС на УСН!** При пробое: статус `LOST_RIGHT_RETRO_USN`, перенос `PATENT_INCOME_BOOK` в УСН с `valid_from` (`PATENT_START`) и зачёт уплаченного патента (п. 7 ст. 346.45 НК РФ).
- **Муниципальный туристический налог (`packs/ru/atcp/rules/osno_ausn_psn_local_rules.json`):**
```json
{
  "rule_code": "RU_SPE_TOURIST_TAX_2026",
  "jurisdiction_iso": "RU-SPE",
  "rule_kind": "RATE",
  "rate_num": 2,
  "rate_den": 100,
  "min_amount_minor": 10000,
  "rounding_mode": "HALF_UP",
  "condition_cel": "territory.coverage_state == 'VerifiedRateActive' && date_between(event.tax_point_date, '2026-01-01', '2026-12-31')",
  "tax_expr_cel": "max_minor(mul_rational(money_minor(event.stay_net_ex_vat_minor), rule.rate_num, rule.rate_den, 'HALF_UP'), rule.min_amount_minor * event.stay_days)",
  "legal_source_ref": "NK_RF_ART_418_7_LETTER_EA_4_3_1451"
}
```
> При `rate_num == 0` формула `max_minor(0, 10000 * stay_days)` детерминированно начисляет ровно `100.00 ₽ × stay_days` (ст. 418.7 НК РФ, Письмо ФНС № ЕА-4-3/1451@, включая санаторно-курортные путёвки).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 4 состояния `TerritoryCoverageState` и коды ошибок RFC 9457
| Состояние / Код ошибки | HTTP | Поведение | `hint` |
|---|---|---|---|
| `VerifiedNotIntroduced` | 200 | Налог = `0`, декларация `1153008` не формируется | Муниципалитет подтверждённо не вводил турналог |
| `VerifiedRateActive` | 200 | `max_minor(calc, min_amount_minor * stay_days)` (потолки `2%/3%/4%/5%` по годам) | В 2026 дата начисления — полный расчёт; с 2027 — дата выезда |
| `ConditionalExemption` -> `aifina.tax.exemption_evidence_required` | 422 | При пустом `exemption_evidence_doc_ref` fail-closed отказ (запрещено тихое `0 ₽`) | Приложите подтверждающий документ льготы по ст. 418.4 НК РФ |
| `UnverifiedNoPackCoverage` -> `aifina.tax.territory_unverified_no_pack_coverage` | 422 | Объект в непокрытом регионе (напр. Регион `25` без оверлея) — **строгий fail-closed!** | Установите региональный оверлей `.atcp` или подтвердите ставку вручную |
| `aifina.tax.declaration_exempt_on_ausn` | 422 | Попытка сгенерировать декларацию УСН, 6-НДФЛ или РСВ для режима АУСН | Плательщики АУСН освобождены от подачи этих деклараций |
| `aifina.tax.ausn_bank_not_authorized` | 422 | Счёт в банке вне реестра уполномоченных банков АУСН | Переведите расчёты в уполномоченный банк из справочника `.atcp` |
| `aifina.tax.psn_cross_limit_breached` | 422 | `usn_cash_ytd + psn_cash_ytd > psn_cap` (20M/15M/10M) | Патент переведён в `LOST_RIGHT_RETRO_USN`, доход переложен с `PATENT_START` |

### 3.2 Инварианты
- **Имущественные налоги ЮЛ с `2027-Q1`:** подавление генерации `КНД 1110355` по флагу `.atcp` (425-ФЗ), сохранение проверочного расчёта и сверки с Сообщениями ФНС (`28.05`, `28.08`, `28.11`, `28.03`).
- **`INV-NO-IO-IN-TX`:** разметка АУСН `1.3.3` никогда не отправляется синхронно в транзакции БД — только через `OutboxPort`.

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `osno_ausn_psn_tourist::osno_25_loss_50pct_pbu18_121n_and_app5` | База `10M ₽`, убыток `8M ₽`; 3 позиции ПБУ 18/02 (`PNL`/`OCI`/`EQUITY`, 20%→25%); Головное + 2 ОП; ИТ-компания | Списано `5M ₽` (остаток `3M` в ОНА `09`), налог `1.25M ₽` (`400k` ФБ + `850k` РБ); `ΔОНА-ΔОНО == PNL+OCI+EQUITY`; Прил. 5 `== 10_000_000`; ИТ -> `5%` ФБ + `0%` РБ |
| `osno_ausn_psn_tourist::psn_asymmetry_2027_15m_vs_usn_20m` | Доход 2026 г. `16.5M ₽`; пробой `15M` внутри 2027 г. | УСН в 2027 сохраняет освобождение НДС (`16.5M <= 20M`), но патент ПСН на 2027 заблокирован (`16.5M > 15M`); пробой -> `LOST_RIGHT_RETRO_USN` с зачётом патента |
| `osno_ausn_psn_tourist::tourist_tax_all_4_coverage_states` | `3 660 ₽/сут.` с НДС 22% (`2%`); `rate=0` за 3 сут.; люкс `12 200 ₽`; `ConditionalExemption` без док.; Регион `25` | `100 ₽` пол; `300 ₽` при `rate=0`; `200 ₽` люкс; `aifina.tax.exemption_evidence_required`; `aifina.tax.territory_unverified_no_pack_coverage` |
| `regimes_property::prop_p4_4_01_app5_and_pbu18_conservation` | `proptest`: 500 конфигураций `1..25` ОП; 1 000 портфелей ПБУ 18/02 | `sum(shares) == 10_000_000`, `sum(rb_kpp) == rb_total`; 3-канальное тождество ПБУ 18/02 до 0 коп. |
| `regimes_rls_and_negative::ausn_exempt_and_rls_14_mutants` | Генерация РСВ на АУСН; неуполномоченный банк; `M01..M14` на `ru_ausn_*`, `ru_patent_*`, `ru_tax_loss_*` | `aifina.tax.declaration_exempt_on_ausn`; `14/14` мутантов RLS убиты |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
! rg -n '\b(f32|f64)\b|1500000000|2000000000|2030-12-31' packs/ru/wasm/src/osno packs/ru/wasm/src/psn
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo test --manifest-path packs/ru/wasm/Cargo.toml -- osno ausn psn local_taxes
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-pack-ru-connector
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- ru_ausn_ ru_patent_ ru_tax_loss_
```

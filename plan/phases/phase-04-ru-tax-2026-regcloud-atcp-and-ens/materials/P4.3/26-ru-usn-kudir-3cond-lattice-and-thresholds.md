# P4.3 · Материал #26 — `packs/ru.wasm`: `ru.kudir.evaluate_lattice` (коммутативная 3-условная решётка КУДиР `USN-MON-04`), пороговый счётчик УСН (`20M/272.5M/490.5M`), спецставки `5%/7%` и карантин переезда

> **Карточка задачи:** [`P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md`](../../P4.3-usn-20m-5-7pct-and-commutative-kudir-3cond-lattice.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`atcp-v2-manifest.schema.json`](../../../../examples/schemas/atcp-v2-manifest.schema.json)

---

## 1. Карта файлов, крейтов и точных пинов

`crates/aifina-rs/crates/aifina-tax/**` **не модифицируется (`0` правок)**. В Rust-исходниках `packs/ru/{wasm,connector}/src/usn/` запрещены захардкоженные суммы и даты (`2000000000`, `27250000000`, `49050000000`, `57390`, любые `f32`/`f64`) — все лимиты, дефляторы, ставки и `relocationQuarantineYears` поставляются декларативно через `packs/ru/atcp/`.

| Путь файла | Ответственность |
|---|---|
| `packs/ru/atcp/rules/usn_2026_2029_rules.json` | Режимы `RU_USN_INCOME`, `RU_USN_PROFIT`, `RU_VAT_USN_5`, `RU_VAT_USN_7` (`NO_CREDIT`), пороги `20M / 272.5M / 490.5M`, дефляторы `2026: 1.090` / `2027: 1.153`, ставки `5/100`, `5/105`, `7/100`, `7/107`, категорийные предикаты КУДиР, график ОС `50/30/20`, `RoundingMode::HALF_UP` |
| `packs/ru/atcp/onboarding_presets.json` | CEL-предикаты eligibility для `TaxEngine::provision_filing_unit`: fail-closed запрет включения НДС `5%/7%` при обороте `< 20 млн ₽` |
| `packs/ru/atcp/catalogs/usn_okved_4176r_and_ip_contrib.json` | Перечень Правительства РФ № 4176-р, фиксированные взносы ИП, `relocation_quarantine_years = 3` |
| `packs/ru/wasm/src/usn/kudir_category_lattice.rs` | Процедура `ru.kudir.evaluate_lattice` (alias `RU_USN_KUDIR_LATTICE`): 3-условная коммутативная `i128`-решётка товаров (`USN-MON-04`), 2-условная ветка услуг/материалов, график ОС `50%/30%/20%` (СПИ `3..15` лет) и `10` лет (`>15` лет) |
| `packs/ru/wasm/src/usn/threshold_state_machine.rs` | Процедура `RU_USN_THRESHOLD_EVAL`: `NEXT_MONTH_START` (`20M -> 5%`, `272.5M -> 7%`), `CURRENT_MONTH_START` (`490.5M -> ОСНО`), `LOT_VAT_REGIME_CUT`, 12Q-замок + 4Q-окно отказа, 3-летний карантин переезда |
| `packs/ru/wasm/src/usn/tax_and_ip_contributions.rs` | Процедура `RU_USN_TAX_AND_IP_CALC`: Q1/H1/9M/Year, минимальный налог `1%`, вычет взносов ИП и работников (`<= 50%`) |
| `packs/ru/connector/src/usn/kudir_lattice_coordinator.rs` | Batch prefetch из `ru_usn_lot_event`/`ru_usn_kudir_lot_lattice` в `packs/ru.wasm`, запись в `ru_usn_kudir_entry`, `TaxEngine::commit` и `tax_threshold_state` |
| `packs/ru/connector/src/usn/onboarding_guard_service.rs` | Интеграция `provision_filing_unit` с `onboarding_presets.json` (`< 1 с` локальный fast path) |
| `packs/ru/connector/migrations/{pg,sqlite}/0014_ru_usn_20m_thresholds_and_kudir_lattice.sql` | `ru_usn_lot_event`, `ru_usn_kudir_lot_lattice`, `ru_usn_kudir_entry` + Paired `FORCE RLS` / SQLite `STRICT` |

### 1.1 Нормативная траектория порогов УСН 2026–2029 (в `packs/ru/atcp/`, без хардкода в Rust)
| Год | Коэфф.-дефлятор | Порог освобождения от НДС (ст. 145) | Верхний предел спецставки НДС `5%` | Предел права на УСН (`7%` / ОСНО) | Правовая база |
|---|---|---|---|---|---|
| **2026** | `1.090` | `20 000 000 ₽` (`2_000_000_000` коп.) | `272 500 000 ₽` (`250M × 1.090`) | `490 500 000 ₽` (`450M × 1.090`) | `425-ФЗ` (`2025-11-28`) + `176-ФЗ` (`2024-07-12`), пакет `2026.4.1` |
| **2027** | `1.153` | `20 000 000 ₽` (заморожено) | `288 250 000 ₽` (`250M × 1.153`) | `518 850 000 ₽` (`450M × 1.153`) | `228-ФЗ` (`2026-07-04`), строго пакет `2026.8.0+` |
| **2028–2029** | из `.atcp` | `20 000 000 ₽` (до `2029-12-31`) | `250M × deflator` | `450M × deflator` | `228-ФЗ` (`2026-07-04`) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Коммутативная 3-условная `i128`-решётка `ru.kudir.evaluate_lattice` (`packs/ru/wasm/src/usn/kudir_category_lattice.rs`)
Целевой SLA в `packs/ru.wasm`: **`< 1.4 мс`** на 5 000 партий, память **`< 4 MiB`**, `0` float-опкодов `wasmparser`.

```rust
#![forbid(unsafe_code)]

use crate::math::{div_rounded_i128, parse_i128_str, parse_i64_str, parse_rounding_mode, RoundingMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VatKudirMode {
    SeparateKudirLine,      // EXEMPT | SPECIAL_5 | SPECIAL_7 (пп. 8 п. 1 ст. 346.16 НК РФ)
    ExcludedDeductible22,   // GENERAL_22_10 (вычет НДС, в КУДиР не включается)
}

/// Состояние товарной партии в `ru_usn_kudir_lot_lattice` (передаётся в batch_snapshot_jcs).
/// `root_cost_lot_id` наследуется неизменным при внутренних перемещениях 41.01 -> 45.01 (FBO).
#[derive(Debug, Clone, Deserialize)]
pub struct GoodsLotLatticeState {
    pub lot_lattice_id: String,
    pub root_cost_lot_id: String,
    pub is_received_in_stock: bool,
    pub qty_rec_scaled: String,          // i128 (QtyMicro 10^6 или QtyScaled11 10^11 — масштаб единый в партии)
    pub cost_net_minor: String,          // i64 >= 0
    pub input_vat_minor: String,         // i64 >= 0
    pub vat_kudir_mode: VatKudirMode,
    pub paid_cum_minor: String,          // i64 (0..=cost_net + input_vat)
    pub sold_qty_cum_scaled: String,     // i128 >= 0
    pub written_off_qty_scaled: String,  // i128 >= 0; sold + written_off <= qty_rec
    pub recognized_net_cum_minor: String,
    pub recognized_vat_cum_minor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KudirLatticeDelta {
    pub lot_lattice_id: String,
    /// Телескопическая дельта себестоимости товара -> отдельная строка Графы 5 `GOODS_COST_PP23`
    pub delta_goods_cost_pp23_minor: i64,
    /// Телескопическая дельта входного НДС -> отдельная строка Графы 5 `INPUT_VAT_PP8`
    pub delta_input_vat_pp8_minor: i64,
    pub new_recognized_net_cum_minor: i64,
    pub new_recognized_vat_cum_minor: i64,
}

/// Категория 1 (`GOODS_RESALE`, `USN-MON-04`): 100% коммутативная i128-решётка 3 условий
/// (`is_received_in_stock` ∩ `paid_cum_minor` ∩ `sold_qty_cum_scaled`).
/// Любая перестановка событий даёт побайтово тождественные суммы `GOODS_COST_PP23` и `INPUT_VAT_PP8`.
pub fn evaluate_goods_resale_lattice(
    lot: &GoodsLotLatticeState,
    rm: RoundingMode,
) -> Result<KudirLatticeDelta, String> {
    let qty_rec = parse_i128_str(&lot.qty_rec_scaled)?;
    let sold_qty = parse_i128_str(&lot.sold_qty_cum_scaled)?;
    let written_off = parse_i128_str(&lot.written_off_qty_scaled)?;
    let cost_net = parse_i64_str(&lot.cost_net_minor)?;
    let input_vat = parse_i64_str(&lot.input_vat_minor)?;
    let paid_cum = parse_i64_str(&lot.paid_cum_minor)?;
    let rec_net = parse_i64_str(&lot.recognized_net_cum_minor)?;
    let rec_vat = parse_i64_str(&lot.recognized_vat_cum_minor)?;

    if qty_rec <= 0 || sold_qty < 0 || written_off < 0 || sold_qty + written_off > qty_rec {
        return Err("lot quantity invariant violated".into());
    }
    let gross_tot = cost_net
        .checked_add(input_vat)
        .ok_or("gross_tot overflow")?;
    if cost_net < 0 || input_vat < 0 || paid_cum < 0 || paid_cum > gross_tot {
        return Err("lot monetary invariant violated".into());
    }

    let (target_net, target_vat): (i64, i64) = if !lot.is_received_in_stock || gross_tot == 0 {
        (0, 0)
    } else if paid_cum == gross_tot && sold_qty == qty_rec {
        // Терминальная 100% точка: строго 0 копеек дрейфа
        let vat_t = match lot.vat_kudir_mode {
            VatKudirMode::SeparateKudirLine => input_vat,
            VatKudirMode::ExcludedDeductible22 => 0,
        };
        (cost_net, vat_t)
    } else {
        // Точное i128 перекрёстное сравнение долей оплаты и реализации:
        // paid_cum / gross_tot <= sold_qty / qty_rec  <=>  paid_cum * qty_rec <= gross_tot * sold_qty
        let lhs = (paid_cum as i128)
            .checked_mul(qty_rec)
            .ok_or("lhs i128 overflow")?;
        let rhs = (gross_tot as i128)
            .checked_mul(sold_qty)
            .ok_or("rhs i128 overflow")?;

        let (num, den) = if lhs <= rhs {
            (paid_cum as i128, gross_tot as i128) // лимитирует оплата поставщику
        } else {
            (sold_qty, qty_rec)                   // лимитирует отгрузка покупателю
        };

        let net_t = i64::try_from(div_rounded_i128((cost_net as i128) * num, den, rm)?)
            .map_err(|_| "target_net overflow")?;
        let vat_t = match lot.vat_kudir_mode {
            VatKudirMode::SeparateKudirLine => {
                i64::try_from(div_rounded_i128((input_vat as i128) * num, den, rm)?)
                    .map_err(|_| "target_vat overflow")?
            }
            VatKudirMode::ExcludedDeductible22 => 0,
        };
        (net_t, vat_t)
    };

    // Телескопические дельты (при возврате покупателя или ретро-УКД дельта < 0 — сторно датой события!)
    let delta_net = target_net.checked_sub(rec_net).ok_or("delta_net overflow")?;
    let delta_vat = target_vat.checked_sub(rec_vat).ok_or("delta_vat overflow")?;

    Ok(KudirLatticeDelta {
        lot_lattice_id: lot.lot_lattice_id.clone(),
        delta_goods_cost_pp23_minor: delta_net,
        delta_input_vat_pp8_minor: delta_vat,
        new_recognized_net_cum_minor: target_net,
        new_recognized_vat_cum_minor: target_vat,
    })
}

/// Категория 2 (`SERVICE_MAT_EXPENSE`, 2 условия: принятие/оказание ∩ оплата, БЕЗ требования перепродажи).
pub fn evaluate_service_or_material_2cond(
    accepted_date: &str,
    paid_date: Option<&str>,
    net_cost_minor: i64,
    input_vat_minor: i64,
    vat_mode: VatKudirMode,
) -> Option<(String, i64, i64)> {
    let paid = paid_date?;
    let recognition_date = if accepted_date >= paid { accepted_date } else { paid };
    let vat_exp = match vat_mode {
        VatKudirMode::SeparateKudirLine => input_vat_minor,
        VatKudirMode::ExcludedDeductible22 => 0,
    };
    Some((recognition_date.to_owned(), net_cost_minor, vat_exp))
}

/// Категория 3 (`FA_QUARTERLY_SHARE`, п. 3 ст. 346.16 НК РФ):
/// - Приобретено на УСН: равными долями по оставшимся кварталам года (Q..=4) в пределах оплаченных сумм.
/// - Переходящее ОС (до УСН): СПИ <= 36 мес -> 100% за 1 год; СПИ 37..=180 мес -> 50% / 30% / 20%
///   (равными квартальными долями 1/4 годовой доли, остаток копеек в Q4); СПИ > 180 мес -> 1/10 в год (10 лет).
/// - Раннее выбытие (< 3 лет для СПИ <= 15 лет; < 10 лет для СПИ > 15 лет) -> `recapture_required = true`.
pub fn allocate_pre_usn_fa_50_30_20(
    residual_minor: i64,
    year_index_1_based: u8, // 1 | 2 | 3
    quarter_1_based: u8,    // 1..=4
    rm: RoundingMode,
) -> Result<i64, String> {
    // Годовые веса 50/30/20 с гарантией точной суммы за 3 года == residual_minor (0 потерянных копеек)
    let y1 = i64::try_from(div_rounded_i128((residual_minor as i128) * 50, 100, rm)?)
        .map_err(|_| "y1 overflow")?;
    let y2 = i64::try_from(div_rounded_i128((residual_minor as i128) * 30, 100, rm)?)
        .map_err(|_| "y2 overflow")?;
    let y3 = residual_minor - y1 - y2; // точное замыкание 100%

    let year_total = match year_index_1_based {
        1 => y1,
        2 => y2,
        3 => y3,
        _ => return Ok(0),
    };
    let q_base = year_total / 4;
    let q_rem = year_total - q_base * 4;
    Ok(if quarter_1_based == 4 { q_base + q_rem } else { q_base })
}
```

### 2.2 Пороговый автомат `RU_USN_THRESHOLD_EVAL`, онбординг `< 20M`, 12Q-мораторий и карантин переезда
```rust
// packs/ru/atcp/onboarding_presets.json (CEL-предикат eligibility в `provision_filing_unit`)
// Автоматическое освобождение ст. 145 НК РФ: выбор RU_VAT_USN_5 / RU_VAT_USN_7 заблокирован при доходе < порога!
{
  "preset_code": "RU_USN_15_WITH_VAT_5",
  "regime_codes": ["RU_USN_PROFIT", "RU_VAT_USN_5"],
  "eligibility_cel": "facts.prior_year_income_minor > threshold.vat_exemption_cap_minor || facts.current_year_income_minor > threshold.vat_exemption_cap_minor",
  "rejection_error_code": "aifina.tax.usn_vat_exemption_automatic_below_threshold",
  "legal_source_ref": "NK_RF_ART_145_P1_425FZ_228FZ"
}
```

```rust
// packs/ru/wasm/src/usn/threshold_state_machine.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionAnchor {
    NextMonthStart,    // 20M -> 5%/7%/22%; 272.5M -> 7%
    CurrentMonthStart, // 490.5M / ОС / численность -> утрата УСН -> ОСНО с 1-го числа месяца пробоя (п. 4 ст. 346.13)
}

#[derive(Debug, Clone, Deserialize)]
pub struct UsnThresholdEvalInput {
    pub tax_year: i32,
    pub event_date: String,                  // YYYY-MM-DD
    pub ytd_income_ex_vat_minor: String,     // строго очищено от исходящего НДС (п. 1 ст. 248, п. 1 ст. 346.15)
    pub current_vat_mode: String,            // "EXEMPT_145" | "USN_VAT_5" | "USN_VAT_7" | "GENERAL_22"
    pub chosen_post_breach_vat: String,      // "USN_VAT_5" | "GENERAL_22"
    pub vat_exemption_cap_minor: String,     // из .atcp (20M)
    pub vat_5pct_upper_cap_minor: String,    // из .atcp (272.5M в 2026 / 288.25M в 2027)
    pub usn_hard_cap_minor: String,          // из .atcp (490.5M в 2026 / 518.85M в 2027)
    pub consecutive_special_vat_quarters: u8,
    pub is_first_time_special_vat_user: bool,
    pub relocation_year: Option<i32>,
    pub relocation_quarantine_years: i32,    // из .atcp manifest.relocationQuarantineYears (3 для RU)
    pub prev_region_rate_bps: i64,
    pub new_region_rate_bps: i64,
    pub okved_in_4176r_list: bool,
}

/// Проверка 12-квартального моратория (3 года) + 4-квартального окна первого отказа (425-ФЗ)
pub fn can_exit_special_vat_rate(
    consecutive_quarters: u8,
    is_first_time_user: bool,
    requested_exit_to_general_22: bool,
) -> Result<(), &'static str> {
    if !requested_exit_to_general_22 {
        return Ok(());
    }
    if consecutive_quarters >= 12 || (is_first_time_user && consecutive_quarters <= 4) {
        Ok(())
    } else {
        Err("aifina.tax.usn_special_vat_lock_12q")
    }
}

/// Антимиграционный карантин (п. 2 ст. 346.21 НК РФ): 3 налоговых периода при переезде в регион с более низкой ставкой.
pub fn resolve_effective_usn_rate_bps(inp: &UsnThresholdEvalInput) -> i64 {
    let mut candidate = if inp.okved_in_4176r_list {
        inp.new_region_rate_bps
    } else {
        inp.prev_region_rate_bps.max(inp.new_region_rate_bps)
    };
    if let Some(reloc_yr) = inp.relocation_year {
        if inp.tax_year < reloc_yr + inp.relocation_quarantine_years
            && candidate < inp.prev_region_rate_bps
        {
            candidate = inp.prev_region_rate_bps; // принудительно R_old
        }
    }
    candidate
}
```

### 2.3 Событие `LOT_VAT_REGIME_CUT` (п. 8 ст. 145 НК РФ)
При переходе с `EXEMPT_145` на общую ставку `22%` (`FULL_CREDIT`) с `NEXT_MONTH_START`:
- Для каждой открытой партии в `ru_usn_kudir_lot_lattice` вычисляется нереализованный остаток `qty_unsold = qty_rec - sold_qty_cum - written_off_qty`.
- Эмитируется событие `LOT_VAT_REGIME_CUT`: переключает `vat_kudir_mode` на `ExcludedDeductible22` и переносит непризнанный входной НДС остатка в право на вычет Книги покупок без задвоения с КУДиР.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457
| Код ошибки | HTTP | Условие | `hint` |
|---|---|---|---|
| `aifina.tax.usn_vat_exemption_automatic_below_threshold` | 422 | Попытка активировать `RU_VAT_USN_5`/`RU_VAT_USN_7` при доходе `< vat_exemption_cap_minor` (`20 млн ₽`) | Освобождение от НДС по ст. 145 НК РФ носит автоматический характер; спецставки доступны только после превышения лимита |
| `aifina.tax.usn_special_vat_lock_12q` | 422 | Попытка отказаться от `5%/7%` на кварталах `5..11` (вне окна первых 4Q и до истечения 12Q) | Спецставка НДС фиксируется на 12 последовательных кварталов (кроме однократного перехода в первые 4Q) |
| `aifina.tax.usn_lot_invariant_violation` | 422 | `sold_qty + written_off_qty > qty_rec` или `paid_cum > cost_net + input_vat` | Проверьте хронологию возвратов/недостач в `ru_usn_lot_event` |
| `aifina.tax.usn_fa_early_disposal_recapture` | 409 | Выбытие ОС раньше 3 лет (СПИ `<= 15` лет) или 10 лет (СПИ `> 15` лет) | Сформируйте `AmendmentProposal` с пересчётом амортизации по гл. 25 НК РФ |

### 3.2 Инварианты целостности
- **Раздельные строки Графы 5 КУДиР:** `GOODS_COST_PP23` и `INPUT_VAT_PP8` никогда не схлопываются в одну строку при `SeparateKudirLine`.
- **Чистый доход для `tax_threshold_state`:** при накоплении порога `20M / 272.5M / 490.5M` из поступающей выручки предварительно исключается исходящий НДС (`5/105`, `7/107`, `22/122`).
- **Неизменяемость истории:** при пробое `20M / 272.5M / 490.5M` старые `tax_filing_unit` и `fin_journal_entry` не перезаписываются — выполняется `supersede` с новой датой начала действия, а при `CURRENT_MONTH_START` ставятся задачи на выпуск догоняющих ИСФ.
- **Хронологическая чистота НПА (`D6-2`):** в мартовском пакете `2026.4.1` ссылка на `228-ФЗ` (`2026-07-04`) запрещена; заморозка `20M` на `2027–2029` включается исключительно в дельте `2026.8.0+`.

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `e2e_09_usn_20m_and_kudir_lattice::onboarding_guard_blocks_vat5_below_20m` | `prior_year = 12_000_000 ₽`, запрос `RU_USN_15_WITH_VAT_5` vs `24_000_000 ₽` | `< 20M` -> `422 aifina.tax.usn_vat_exemption_automatic_below_threshold`; `24M` -> активирован `< 1 с` |
| `e2e_09_usn_20m_and_kudir_lattice::threshold_anchors_20m_272m_490m_and_228fz` | Пробой `20M` (`22.10.2026`), `272.5M`, `490.5M` (`12.12.2026`); пакет `2026.8.0` в `2027` | `20M` -> `01.11` (`5%`), `272.5M` -> `NEXT_MONTH_START` (`7%`), `490.5M` -> **`01.12` (`CURRENT_MONTH_START` ОСНО)**; в `2027` порог остаётся `20M` |
| `e2e_09_usn_20m_and_kudir_lattice::kudir_24_permutations_and_categories` | `3! = 6` и `24` перестановки оплат/отгрузок/возвратов (`USN-2026-LAT-014`); услуги; ОС СПИ 5 лет до УСН | `GOODS_COST_PP23 == 10_000_000`, `INPUT_VAT_PP8 == 2_200_000` (0 дрейфа); услуги списываются по 2 условиям; ОС строго `50%/30%/20%` с суммой `== residual_minor` |
| `kudir_commutativity_property::prop_p4_3_01_full_permutation_invariance` | `proptest`: 1 000 случайных партий `(Q_rec, C_net, V_in)` и перестановок событий | Идентичные суммы `GOODS_COST_PP23` и `INPUT_VAT_PP8` на SQLite `STRICT` и PG 19; в 100% точке ровно `(C_net, V_in)` |
| `usn_rls_and_quarantine_negative::quarantine_3y_lock_12q_and_rls` | Переезд в регион `1%` на 2-й год (`R_old=6%`); выход из `5%` на Q6; `M01..M14` | Применено `6%`; `aifina.tax.usn_special_vat_lock_12q`; `14/14` мутантов RLS убиты |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
! rg -n '\b(f32|f64)\b|2000000000|27250000000|49050000000|57390' packs/ru/wasm/src/usn packs/ru/connector/src/usn
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo test --manifest-path packs/ru/wasm/Cargo.toml -- usn
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-pack-ru-connector
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- ru_usn_
```

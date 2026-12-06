# P4.2 · Материал #26 — `packs/ru.wasm`: `ru.vat.art170_5pct`, переходные авансы 2025→2026 (`20/120` vs `22/122`, строка 5б, `76.АВ`) и `Wasmtime =51.0.1` `wide_arithmetic`

> **Карточка задачи:** [`P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md`](../../P4.2-vat-22pct-engine-transition-5b-books-and-5pct-ppm.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)

---

## 1. Карта файлов, крейтов и точных пинов

`crates/aifina-rs/crates/aifina-tax/**` **не изменяется ни на 1 байт**. Вся РФ-специфика НДС живёт строго в `packs/ru/{atcp,wasm,connector}` с соблюдением закона `AxiomaNoTaxLiterals` (в Rust-исходниках `packs/ru/{wasm,connector}/src/vat/` запрещены литералы `122`, `107`, `105`, `50000` и любые `f32`/`f64` — все ставки, пороги и счета `76.АВ`/`68.02`/`19.xx` поступают из `packs/ru/atcp/` через `batch_snapshot_jcs`).

| Путь файла | Ответственность |
|---|---|
| `packs/ru/atcp/rules/vat_2026_rules.json` | Рациональные ставки (`22/100`, `22/122`, `10/100`, `10/110`, `5/100`, `5/105`, `7/100`, `7/107`, `0/1`, архивные `20/100`, `20/120` `valid_to = 2025-12-31`), `RoundingMode::HALF_UP`, предикаты CEL, теги `RU:VAT:*` |
| `packs/ru/atcp/catalogs/vat_kvo_and_kkt1199.json` | Справочник КВО `01..61`, коды тега ККТ `1199` (ФФД 1.2), порог `barrier_ppm = 50_000` (5.00% ст. 170) |
| `packs/ru/atcp/coa_profile.json` | Маппинг счетов РСБУ: `68.02`, `68.32`, `76.АВ`, `76.ВА`, `76.НА`, `19.01..19.04`, `91.01/91.02` |
| `packs/ru/wasm/Cargo.toml` | `wasm32-wasip2` pure-compute компонент (`#![forbid(unsafe_code)]`, `wit-bindgen`, `serde`, `serde_json`, `0` I/O, `0` float-опкодов `wasmparser`) |
| `packs/ru/wasm/src/lib.rs` | Экспорт `aifina:tax@1.0.0` `world country-tax-pack` (`run-period-procedure`, `compile-return`, `streaming`) |
| `packs/ru/wasm/src/vat/separate_5pct_ppm.rs` | Процедура `ru.vat.art170_5pct` (alias `RU_VAT_SEPARATE_5PCT`): точный барьер 5.00% по расходам (`i128` cross-mul + `ppm` + `10^9`), изоляция прямых освобождённых расходов, месячная пропорция ОС/НМА 1-го/2-го месяца |
| `packs/ru/wasm/src/vat/transition_2025_2026.rs` | Процедура `RU_VAT_TRANSITION`: все 4 переходных кейса `2025 <-> 2026` (доплата 2% `RATE_TOPUP_KSF`, твёрдая цена без доплаты, постоплата, УКД/возврат по `tax_point_date_override`) |
| `packs/ru/wasm/src/vat/tax_agent_161.rs` | Налоговый агент ст. 161 / 174.2 НК РФ (включая УСН `5%/7%` и освобождение ст. 145) |
| `packs/ru/wasm/src/vat/fiscal_reconciler.rs` | Сверка чеков ККТ ФФД 1.2 (теги `1199`/`1200`) с УПД (`<= line_count` копеек допуска в сводных B2B УПД) |
| `packs/ru/connector/src/vat/advance_vat_76_coordinator.rs` | Реализация `AdvanceVatCoordinatorPort`: строка `5б`, графы `11а`/`7а`, закрытие `76.АВ` ровно в `0` |
| `packs/ru/connector/src/vat/vat_books_1137_service.rs` | Книги Покупок/Продаж ПП РФ № 26, 4-датная отсечка (правило 25-го числа), `ru_vat_deduction_cap`, замок `no_partial_split` ОС/НМА |
| `packs/ru/connector/migrations/{pg,sqlite}/0013_ru_vat_2026_books_pp26_and_separate.sql` | Операционные таблицы `ru_vat_invoice`, `ru_vat_purchase_book`, `ru_vat_sales_book`, `ru_vat_book_line_rate`, `ru_vat_deduction_cap`, `ru_vat_advance_ledger`, `ru_vat_separate_prop` + Paired `FORCE RLS` / `STRICT` |

### 1.1 Профиль производительности `Wasmtime =51.0.1` + `wide_arithmetic`
Из бенчмарков `i128`-плотной арифметики (libsodium / Wasmtime 2026, `image1.png` из Neon):
- Базовый Wasmtime без `wide_arithmetic`: **2.41×** к native `x86_64`.
- **`Wasmtime =51.0.1` + `Config::wasm_wide_arithmetic(true)`**: **1.46×** к native `x86_64` — ускорение `1.65×` на `i128` перекрёстных произведениях `ppm`/`10^9`.
- Целевой бюджет процедуры `ru.vat.art170_5pct` на 2 000 позициях счёта 19: **`< 0.4 мс`** CPU, **`< 1.5 MiB`** RAM (в пределах потолка `64 MiB` и SLA `< 5 мс`, `0` N+1 вызовов хоста).

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Batch Prefetch JCS контракт и процедура `ru.vat.art170_5pct` (`packs/ru/wasm/src/vat/separate_5pct_ppm.rs`)
Все денежные поля на границе JCS сериализуются **строго как десятичные ASCII-строки** (`"400000000"`).

```json
{
  "schema_version": "ru.vat.art170.v2",
  "period": "2026-Q2",
  "deduction_mode": "PROPORTIONAL_CREDIT",
  "barrier_ppm": 50000,
  "ppm_scale": 1000000,
  "share_nano_scale": 1000000000,
  "rounding_mode": "HALF_UP",
  "coa_profile": {
    "vat_payable": "68.02",
    "vat_input_overhead": "19.04",
    "vat_input_os": "19.01",
    "cost_adjustment_default": "26"
  },
  "policy": {
    "apply_5pct_rule": true,
    "overhead_expense_split_by_shipment": false,
    "os_monthly_proportion": true
  },
  "quarterly_expenses_ex_vat": {
    "direct_taxable_minor": "400000000",
    "direct_exempt_minor": "25000000",
    "general_overhead_minor": "75000000"
  },
  "quarterly_shipments_ex_vat": {
    "taxable_rf_and_art148_minor": "620000000",
    "exempt_art149_minor": "45000000",
    "monthly_breakdown": [
      { "month": 1, "taxable_minor": "200000000", "exempt_minor": "10000000" },
      { "month": 2, "taxable_minor": "210000000", "exempt_minor": "15000000" },
      { "month": 3, "taxable_minor": "210000000", "exempt_minor": "20000000" }
    ]
  },
  "account19_items": [
    { "entry_id": "doc_01J00000000000000000000001", "pool": "DIRECT_TAXABLE", "month_in_quarter": 1, "is_os_nma": false, "vat_minor": "88000000", "target_cost_account": "41.01" },
    { "entry_id": "doc_01J00000000000000000000002", "pool": "DIRECT_EXEMPT",  "month_in_quarter": 2, "is_os_nma": false, "vat_minor": "5500000",  "target_cost_account": "20.01" },
    { "entry_id": "doc_01J00000000000000000000003", "pool": "SHARED_OVERHEAD","month_in_quarter": 1, "is_os_nma": true,  "vat_minor": "2200000",  "target_cost_account": "08.04" },
    { "entry_id": "doc_01J00000000000000000000004", "pool": "SHARED_OVERHEAD","month_in_quarter": 3, "is_os_nma": false, "vat_minor": "1650000",  "target_cost_account": "26" }
  ]
}
```

```rust
#![forbid(unsafe_code)]

use crate::math::{div_rounded_i128, parse_i64_str, parse_rounding_mode, RoundingMode};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Art170BatchSnapshot {
    pub period: String,
    pub deduction_mode: String,        // "FULL_CREDIT" | "PROPORTIONAL_CREDIT" | "NO_CREDIT"
    pub barrier_ppm: i64,              // из packs/ru/atcp (50_000 для 5.00%)
    pub ppm_scale: i64,                // из packs/ru/atcp (1_000_000)
    pub share_nano_scale: i64,         // из packs/ru/atcp (1_000_000_000)
    pub rounding_mode: String,
    pub coa_profile: Art170CoaProfile,
    pub policy: Art170Policy,
    pub quarterly_expenses_ex_vat: QuarterlyExpensesExVat,
    pub quarterly_shipments_ex_vat: QuarterlyShipmentsExVat,
    pub account19_items: Vec<Account19Item>,
}

#[derive(Debug, Deserialize)]
pub struct Art170CoaProfile {
    pub vat_payable: String,
    pub vat_input_overhead: String,
    pub vat_input_os: String,
    pub cost_adjustment_default: String,
}

#[derive(Debug, Deserialize)]
pub struct Art170Policy {
    pub apply_5pct_rule: bool,
    pub overhead_expense_split_by_shipment: bool,
    pub os_monthly_proportion: bool,
}

#[derive(Debug, Deserialize)]
pub struct QuarterlyExpensesExVat {
    pub direct_taxable_minor: String,
    pub direct_exempt_minor: String,
    pub general_overhead_minor: String,
}

#[derive(Debug, Deserialize)]
pub struct MonthlyShipment {
    pub month: u8, // 1 | 2 | 3
    pub taxable_minor: String,
    pub exempt_minor: String,
}

#[derive(Debug, Deserialize)]
pub struct QuarterlyShipmentsExVat {
    pub taxable_rf_and_art148_minor: String,
    pub exempt_art149_minor: String,
    pub monthly_breakdown: Vec<MonthlyShipment>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Account19Pool {
    DirectTaxable,
    DirectExempt,
    SharedOverhead,
}

#[derive(Debug, Deserialize)]
pub struct Account19Item {
    pub entry_id: String,
    pub pool: Account19Pool,
    pub month_in_quarter: u8,
    pub is_os_nma: bool,
    pub vat_minor: String,
    pub target_cost_account: String,
}

pub struct Art170Outcome {
    pub ratio_exempt_ppm: i64,
    pub is_within_5pct_barrier: bool,
    pub deductible_share_nano: i64,
    pub vat_deducted_minor: i64,
    pub vat_to_cost_minor: i64,
    pub item_splits: Vec<(String, i64, i64, String)>, // (entry_id, deductible, to_cost, target_acc)
}

/// Чистый алгоритм п. 4 и п. 4.1 ст. 170 НК РФ без единого f32/f64 и без литералов ставок.
pub fn evaluate_art170_5pct(snap: &Art170BatchSnapshot) -> Result<Art170Outcome, String> {
    let rm = parse_rounding_mode(&snap.rounding_mode)?;
    if snap.ppm_scale <= 0 || snap.share_nano_scale <= 0 || snap.barrier_ppm < 0 {
        return Err("invalid scale or barrier_ppm from .atcp".into());
    }

    // Short-circuit для режимов без права на вычет (напр. спецставки УСН NO_CREDIT, пп. 8 п. 2 ст. 170)
    if snap.deduction_mode == "NO_CREDIT" {
        let mut total_to_cost = 0_i64;
        let mut splits = Vec::with_capacity(snap.account19_items.len());
        for item in &snap.account19_items {
            let vat = parse_i64_str(&item.vat_minor)?;
            total_to_cost = total_to_cost.checked_add(vat).ok_or("vat_to_cost overflow")?;
            splits.push((item.entry_id.clone(), 0, vat, item.target_cost_account.clone()));
        }
        return Ok(Art170Outcome {
            ratio_exempt_ppm: snap.ppm_scale,
            is_within_5pct_barrier: false,
            deductible_share_nano: 0,
            vat_deducted_minor: 0,
            vat_to_cost_minor: total_to_cost,
            item_splits: splits,
        });
    }

    let direct_tax_exp = parse_i64_str(&snap.quarterly_expenses_ex_vat.direct_taxable_minor)? as i128;
    let direct_exm_exp = parse_i64_str(&snap.quarterly_expenses_ex_vat.direct_exempt_minor)? as i128;
    let overhead_exp = parse_i64_str(&snap.quarterly_expenses_ex_vat.general_overhead_minor)? as i128;
    let total_exp = direct_tax_exp + direct_exm_exp + overhead_exp;

    let q_tax_rev = parse_i64_str(&snap.quarterly_shipments_ex_vat.taxable_rf_and_art148_minor)? as i128;
    let q_exm_rev = parse_i64_str(&snap.quarterly_shipments_ex_vat.exempt_art149_minor)? as i128;
    let q_total_rev = q_tax_rev + q_exm_rev;

    // 1. Распределение общехозяйственных расходов (25/26/44) для теста 5% СТРОГО по расходам
    let shared_exempt_exp: i128 = if overhead_exp == 0 {
        0
    } else if snap.policy.overhead_expense_split_by_shipment {
        if q_total_rev > 0 {
            div_rounded_i128(overhead_exp * q_exm_rev, q_total_rev, rm)?
        } else {
            0
        }
    } else {
        let direct_sum = direct_tax_exp + direct_exm_exp;
        if direct_sum > 0 {
            div_rounded_i128(overhead_exp * direct_exm_exp, direct_sum, rm)?
        } else {
            0
        }
    };
    let total_exempt_exp = direct_exm_exp + shared_exempt_exp;

    // 2. Точный барьер 5.00% в i128: перекрёстное умножение (исключает погрешность округления на +1 коп.)
    //    total_exempt_exp * ppm_scale <= total_exp * barrier_ppm
    let ratio_exempt_ppm: i64 = if total_exp == 0 {
        0
    } else {
        i64::try_from(div_rounded_i128(total_exempt_exp * (snap.ppm_scale as i128), total_exp, rm)?)
            .map_err(|_| "ratio_exempt_ppm overflow")?
    };
    let exact_within_barrier = total_exp > 0
        && (total_exempt_exp * (snap.ppm_scale as i128)) <= (total_exp * (snap.barrier_ppm as i128));
    let is_within_5pct_barrier = snap.policy.apply_5pct_rule && exact_within_barrier;

    // 3. Квартальная доля облагаемой отгрузки в масштабе 10^9 (share_nano_scale)
    let deductible_share_nano: i64 = if is_within_5pct_barrier || q_total_rev == 0 {
        snap.share_nano_scale
    } else {
        i64::try_from(div_rounded_i128(
            q_tax_rev * (snap.share_nano_scale as i128),
            q_total_rev,
            rm,
        )?)
        .map_err(|_| "deductible_share_nano overflow")?
    };

    let mut total_deducted = 0_i64;
    let mut total_to_cost = 0_i64;
    let mut splits = Vec::with_capacity(snap.account19_items.len());

    for item in &snap.account19_items {
        let vat = parse_i64_str(&item.vat_minor)?;
        let (ded, cost) = match item.pool {
            Account19Pool::DirectTaxable => (vat, 0),
            // КРИТИЧНО (п. 4 ст. 170): прямой освобождённый НДС НИКОГДА не вычитается, даже при <= 5%!
            Account19Pool::DirectExempt => (0, vat),
            Account19Pool::SharedOverhead => {
                if is_within_5pct_barrier {
                    (vat, 0)
                } else {
                    // пп. 1 п. 4.1 ст. 170: ОС/НМА 1-го и 2-го месяца квартала — по месячной пропорции
                    let (num_rev, den_rev) = if item.is_os_nma
                        && snap.policy.os_monthly_proportion
                        && (item.month_in_quarter == 1 || item.month_in_quarter == 2)
                    {
                        if let Some(m) = snap
                            .quarterly_shipments_ex_vat
                            .monthly_breakdown
                            .iter()
                            .find(|x| x.month == item.month_in_quarter)
                        {
                            let mt = parse_i64_str(&m.taxable_minor)? as i128;
                            let me = parse_i64_str(&m.exempt_minor)? as i128;
                            (mt, mt + me)
                        } else {
                            (q_tax_rev, q_total_rev)
                        }
                    } else {
                        (q_tax_rev, q_total_rev)
                    };
                    let d = if den_rev == 0 {
                        0_i64
                    } else {
                        i64::try_from(div_rounded_i128((vat as i128) * num_rev, den_rev, rm)?)
                            .map_err(|_| "deductible overflow")?
                    };
                    (d, vat - d) // точный закон сохранения: d + cost == vat
                }
            }
        };
        total_deducted = total_deducted.checked_add(ded).ok_or("total_deducted overflow")?;
        total_to_cost = total_to_cost.checked_add(cost).ok_or("total_to_cost overflow")?;
        splits.push((item.entry_id.clone(), ded, cost, item.target_cost_account.clone()));
    }

    Ok(Art170Outcome {
        ratio_exempt_ppm,
        is_within_5pct_barrier,
        deductible_share_nano,
        vat_deducted_minor: total_deducted,
        vat_to_cost_minor: total_to_cost,
        item_splits: splits,
    })
}
```

### 2.2 Переходные авансы 2025→2026 (`packs/ru/wasm/src/vat/transition_2025_2026.rs`) и строка 5б
Все 4 переходных сценария (Письма ФНС № СД-4-3/11802@ и № СД-4-3/20667@, ПП РФ от 23.01.2026 № 26) работают строго на рациональных параметрах из `.atcp` (`old_rate`, `new_rate`, `coa_profile`):

```rust
pub enum TransitionCase {
    /// Сценарий 1: Аванс 2025 (20/120) + целевая доплата разницы налога (2%) в 2026 до отгрузки -> RATE_TOPUP_KSF
    /// Дт 51 Кт 62.02 = +delta_tax; Дт 76.АВ Кт 68.02 = +delta_tax (на всю сумму доплаты).
    /// При отгрузке в 2026 оба документа (АСЧФ + КСФ доплаты) попадают в line_5b_advance_sf_jcs и col_11a, 76.АВ == 0.
    Advance2025WithRateTopup {
        orig_advance_gross_minor: i64,
        orig_advance_vat_minor: i64,
        topup_tax_minor: i64,
    },
    /// Сценарий 2: Аванс 2025 (20/120) + отгрузка в 2026 по твёрдой цене БЕЗ доплаты.
    /// НДС отгрузки = div_rounded_i128(gross * new_calc_num, new_calc_den, HalfUp) [22/122].
    /// Выручка НУ = gross - shipment_vat. Вычет 68.02/76.АВ = строго open_vat_minor (20/120).
    /// Доплата в бюджет = shipment_vat - open_vat_minor; Saldo(76.АВ) == 0.
    Advance2025FixedPriceNoTopup {
        shipment_gross_minor: i64,
        open_advance_vat_minor: i64,
        new_calc_rate_num: i64, // из .atcp (22)
        new_calc_rate_den: i64, // из .atcp (122)
    },
    /// Сценарий 3: Отгрузка 2025 -> постоплата 2026: 0 пересчётов НДС, 0 записей Книги продаж 2026.
    Shipment2025Postpay2026,
    /// Сценарий 4: Возврат / УКД 5.02 / ИСФ в 2026 к отгрузке 2025:
    /// tax_point_date_override = orig_shipment_date -> резолвинг архивной ставки 20% из .atcp.
    /// У покупателя при восстановлении заполняются графы 14а (col_14a_pre2026_base_minor) и 17а (col_17a_pre2026_vat20_minor).
    ReturnOrUkdTo2025Shipment {
        delta_gross_minor: i64,
        orig_rate_num: i64,
        orig_rate_den: i64,
    },
}
```

**Контрольный расчёт Сценария 2 (`E2E-07` / `Flow 02 §1.2`):**
- Аванс декабрь 2025: `12_000_000` коп. (120 000.00 ₽), `open_vat_minor = div_rounded(12_000_000 * 20, 120, HalfUp) = 2_000_000` коп. (`76.АВ`).
- Отгрузка февраль 2026 без доплаты: `shipment_vat = div_rounded(12_000_000 * 22, 122, HalfUp) = 2_163_934` коп. (`264_000_000 / 122 = 2_163_934.426... -> 2_163_934`).
- Вычет с аванса (`КВО 22`, графа `7а` Книги покупок): ровно `2_000_000` коп. (`Дт 68.02 Кт 76.АВ`).
- Остаток `Saldo(76.АВ) = 0`, чистая доплата в бюджет = `163_934` коп., графа `11а` Книги продаж и строка `5б` СФ/УПД `5.03` содержат `{advanceSfNo, advanceSfDate}`.

### 2.3 Операционный DDL ПП РФ № 26 (`0013_ru_vat_2026_books_pp26_and_separate.sql`)
Ключевые ограничения таблиц в обоих диалектах (PG 19 Paired `FORCE RLS` + SQLite `STRICT`):
- `ru_vat_invoice`: `CHECK (net_minor + vat_minor = gross_minor)`, `line_5b_advance_sf_jcs TEXT NOT NULL DEFAULT '[]'`, `tax_point_date_override TEXT`, `ip_ogrnip TEXT`, `ip_ogrnip_date TEXT`, `no_partial_split INTEGER NOT NULL DEFAULT 0 CHECK (no_partial_split IN (0, 1))`.
- `ru_vat_purchase_book`: `col_7a_shipment_sf_ref TEXT`, `sheet_kind TEXT NOT NULL CHECK (sheet_kind IN ('main', 'additional_sheet'))`.
- `ru_vat_sales_book` + `ru_vat_book_line_rate`: `col_11a_advance_sf_line5b TEXT`, `col_14a_pre2026_base_minor BIGINT NOT NULL DEFAULT 0`, `col_17a_pre2026_vat20_minor BIGINT NOT NULL DEFAULT 0`.
- `ru_vat_deduction_cap`: `CHECK (cum_deducted_minor >= 0 AND cum_deducted_minor <= orig_vat_minor)`.
- `ru_vat_separate_prop`: `CHECK (vat_deducted_minor + vat_to_cost_minor = pool_19_total_minor)`.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457
| Код ошибки | HTTP | Условие | `hint` |
|---|---|---|---|
| `aifina.tax.vat_os_partial_deduction_forbidden` | 422 | Попытка частичного вычета (`claim_minor < orig_vat_minor`) при `no_partial_split == true` (`19.01`/`19.02`, п. 1 ст. 172 НК РФ) | Вычет по ОС и НМА можно перенести в пределах 3 лет только целиком без дробления |
| `aifina.tax.vat_carryover_not_allowed` | 422 | Попытка переноса вычета по `76.АВ`, `76.ВА`, `76.НА` или УКД за пределы налогового периода | Заявите вычет в периоде возникновения права либо сформируйте дополнительный лист |
| `aifina.tax.vat_deduction_cap_exceeded` | 422 | `cum_deducted_minor + claim_minor > orig_vat_minor` в `ru_vat_deduction_cap` | Сумма частичных вычетов не может превышать НДС входящего счёта-фактуры |
| `aifina.tax.period_locked` | 409 | Запись в `sheet_kind = 'main'` закрытого квартала (`FILED_LOCKED` или после 25-го числа п. 1.1 ст. 172 НК РФ) | Перенесите вычет в открытый период или оформите `additional_sheet` |

### 3.2 Инварианты 4-датной отсечки, ККТ и Налогового агента
- **4-датная отсечка (`OPUS-Z6-08`):** `title_transfer_date`, `physical_receipt_date`, `sf_received_at <= 25-е след. месяца AND lock_status == 'OPEN'`, `buyer_consent_at` (п. 10 ст. 172 для УКД на уменьшение).
- **Списание копеек округления Раздела 3 (п. 6 ст. 52 НК РФ):** `|delta| <= 50` коп. закрывается проводкой `68.02 <-> 91.01/91.02` (`nu_amount_minor = 0`).
- **Сверка ККТ ФФД 1.2:** розница B2C (`КВО 26`) берёт точный итог тега `1200`; в сводных B2B УПД допустима дельта построчного округления `|vat_receipt_minor - vat_upd_minor| <= line_count` копеек.
- **Налоговый агент ст. 161 / 174.2:** работает для всех режимов (вкл. УСН `5%/7%` и ст. 145) по `date_basis = 'payment'` через `76.НА`/`68.32` (`КВО 06`/`45`) и по п. 8 ст. 161 (лом/шкуры/макулатура/медные полуфабрикаты — КВО `41..44`, `52..55`, `58..61` из `.atcp`).
- **WASM-песочница:** `wasmparser` подтверждает `0` float-опкодов; 1 batch-вызов на расчёт (0 N+1), `<= 64 MiB` RAM.

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `e2e_07_08_vat22_pp26_and_5pct::e2e_07_advance_line5b_col11a_col7a` | Предоплата `12_200_000` коп. (`08.04.2026`) -> отгрузка УПД `5.03` (`20.04.2026`) | `76.АВ = 2_200_000 -> 0`, заполнены `line_5b_advance_sf_jcs`, `col_11a`, `col_7a`, `pack_sha256` и `rule_snapshot_hash` |
| `e2e_07_08_vat22_pp26_and_5pct::all_4_transition_cases_2025_2026` | (1) доплата `200_000`; (2) `12_000_000` без доплаты; (3) постоплата; (4) УКД `-2_400_000` к 2025 | (1) `Saldo(76.АВ)==0`; (2) НДС `2_163_934`, вычет `2_000_000`, доплата `163_934`, `Saldo(76.АВ)==0`; (3) 0 строк; (4) `20%` (`400_000`), `col_14a=2_000_000`, `col_17a=400_000` |
| `e2e_07_08_vat22_pp26_and_5pct::t10_art170_5pct_exact_boundary_and_direct_exempt` | (a) `exempt=25_000_000`, `total=500_000_000` (`50_000 ppm`); (b) `exempt=25_000_001` (`50_001 ppm`) + `DirectExempt=5_500_000` | (a) `is_within_5pct_barrier=true`, `SharedOverhead` 100% вычет, `DirectExempt` строго в стоимость; (b) `false`, пропорция по отгрузкам + месячная для ОС 1-го мес. |
| `vat_2026_property::prop_p4_2_01_zero_76av_residual` | `proptest`: 1 000 трасс авансов/отгрузок со сменой ставки | Полное закрытие аванса -> `Saldo(76.АВ) == 0` и непустые `col_11a`/`col_7a` |
| `vat_2026_property::prop_p4_2_02_art170_conservation_and_scale_invariance` | `proptest`: масштабирование расходов на `k ∈ [2..1000]`, смена выручки | `vat_deducted + vat_to_cost == pool_19_total`; тест 5% инвариантен к масштабу расходов и к выручке |
| `vat_rls_and_negative::os_partial_split_and_rls_14_mutants` | 50% вычет по `19.01`, перенос `76.АВ`, `FILED_LOCKED`, `M01..M14` | Отказы по RFC 9457; `14/14` мутантов RLS убиты |

### Команды приёмки
```bash
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- lint --check-country-ban crates/aifina-rs/crates/aifina-tax/src
! rg -n '\b(f32|f64|122|107|105|50000)\b' packs/ru/wasm/src/vat packs/ru/connector/src/vat
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo test --manifest-path packs/ru/wasm/Cargo.toml -- vat
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-pack-ru-connector
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- ru_vat_
```

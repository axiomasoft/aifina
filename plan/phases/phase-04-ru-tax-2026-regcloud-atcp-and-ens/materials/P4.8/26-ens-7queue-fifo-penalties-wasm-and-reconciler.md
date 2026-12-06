# P4.8 · Материал #26 — `packs/ru.wasm`: `ru.ens.allocate_and_penalties` (7 очередей FIFO + сплит Гамильтона + 3-ступенчатые пени), `КНД 1110355` и 4-проходный сверщик ЕНС

> **Карточка задачи:** [`P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md`](../../P4.8-ens-6890-notifications-1110355-and-4pass-reconciler.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)

---

## 1. Карта файлов, крейтов и точных пинов

`crates/aifina-rs/crates/aifina-tax/**` и `tools/statutory_harness/vectors/**` **не изменяются (`0` правок)**. Счета `68.90` / `68.90.R` / `68.90.P`, 20-значные КБК и даты (`2026-12-30`) читаются строго из `packs/ru/atcp/` (`AxiomaNoTaxLiterals`: запрещены литералы `18201061201010000510`, `18210102010011000110`, `2026-12-30` и любые `f32`/`f64` в Rust-исходниках `packs/ru/{wasm,connector}/src/ens/`).

| Путь файла | Ответственность |
|---|---|
| `packs/ru/wasm/src/ens/fifo_7queues_and_split.rs` | Процедура `ru.ens.allocate_and_penalties` (`RU_ENS_ALLOCATE_7QUEUES`): 7 очередей FIFO п. 8 ст. 45 НК РФ, пропорциональный сплит п. 10 методом Гамильтона в `i128`, `RESERVE_CANCEL_ON_ARREARS` п. 6 ст. 78 |
| `packs/ru/wasm/src/ens/penalties_3tier.rs` | Процедура `RU_ENS_PENALTIES_3TIER`: кусочно-ступенчатые пени `1/300 -> 1/150 -> 1/300` (п. 4 и п. 5.1 ст. 75, продлены на 2027 г. законом № 363-ФЗ от 30.11.2026) по календарю ключевой ставки ЦБ из `.atcp`, защита положительного сальдо (Письмо ФНС № БВ-4-7/14776) |
| `packs/ru/wasm/src/ens/calendar_1110355.rs` | Процедура `RU_ENS_CALENDAR_1110355`: 2026–2027 окна `25/28`, `3/5`, декабрь `34/13`, сводные с `01.09.2026` (внутри года), отмена имущественных с `2027-Q1`, отрицательные УСН, блокировки Приказа № ЕД-7-15/19@ |
| `packs/ru/wasm/src/ens/reconciler_4pass.rs` | Процедура `RU_ENS_4PASS_RECONCILE`: 4 прохода (`Header Parity`, `Exact Bipartite Match`, `5-Code Root-Cause Classifier`, `Safe Action Drafts`, **0 автомутаций ГК**) |
| `packs/ru/connector/src/ens/dual_subaccount_service.rs` | Трёхсубсчётный контур `68.90` / `68.90.R` / `68.90.P` из `coa_profile.json`, блокировка `69.11`, разбивка НДС `1/3`, изоляция камералки на `68.90.P` |
| `packs/ru/connector/src/ens/fns_xml_1160082_parser.rs` | Потоковый парсер Справок `КНД 1160082` (сальдо, 4 приложения) и `КНД 1120502` (принадлежность) на `quick-xml =0.41.0` + `encoding_rs` в `aifina-parser-sandbox` |
| `packs/ru/connector/src/ens/reconciliation_orchestrator.rs` | Outbox ИОН `КНД 1166101` v5.07 -> batch prefetch -> `packs/ru.wasm` -> безопасные черновики под акцепт Главбуха |
| `packs/ru/connector/migrations/{pg,sqlite}/0018_ru_ens_6890_and_4pass_reconciler.sql` | `ru_ens_ledger_6890`, `ru_ens_notification_line`, `ru_ens_obligation`, `ru_ens_allocation`, `ru_ens_arrears_tranche`, `ru_ens_advance_notification_plan`, `ru_ens_reconciliation_run`, `ru_ens_discrepancy_item` + Paired `FORCE RLS` / `STRICT` |
| `crates/aifina-rs/crates/aifina-api/src/routes/tax_ens.rs` | `GET /api/v1/tax/ens/state`, `POST /api/v1/tax/ens/reconcile` (`Axum 0.8` + `utoipa 6` OpenAPI 3.1) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 7 очередей FIFO (п. 8 ст. 45) + Пропорциональный сплит Гамильтона в `i128` (п. 10 ст. 45)
Целевой SLA `ru.ens.allocate_and_penalties` в `packs/ru.wasm`: **`< 0.8 мс`** (365 дней × 200 обязательств), память **`< 2 MiB`**, `0` float-опкодов `wasmparser`.

Порядок 7 очередей (в ред. 196-ФЗ и 425-ФЗ; взносы СФР `69.11` исключены флагом `ens_eligible = false`):
1. `Q1`: Недоимка по НДФЛ (FIFO от самого раннего срока)
2. `Q2`: Текущий НДФЛ
3. `Q3`: Недоимка по иным налогам, сборам, страховым взносам (FIFO)
4. `Q4`: Текущие иные налоги, авансы, сборы, взносы
5. `Q5`: Пени
6. `Q6`: Проценты
7. `Q7`: Штрафы

```rust
#![forbid(unsafe_code)]

use aifina_core::MAX_MONEY_MINOR;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[repr(u8)]
pub enum EnsQueueRank {
    Q1NdflArrears = 1,
    Q2NdflCurrent = 2,
    Q3OtherArrears = 3,
    Q4OtherCurrent = 4,
    Q5Penalties = 5,
    Q6Interest = 6,
    Q7Fines = 7,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnsObligationSlice {
    pub obligation_id: String,
    pub queue_rank: EnsQueueRank,
    pub due_date: String,         // YYYY-MM-DD
    pub effective_date: String,   // YYYY-MM-DD (для ретро-реплея)
    pub kbk: String,              // 20-значный КБК из .atcp
    pub oktmo: String,
    pub due_minor: i64,           // > 0
    pub ens_eligible: bool,       // false для СФР 69.11 (отсекается до списания!)
}

/// Пропорциональный сплит п. 10 ст. 45 НК РФ внутри одной (queue_rank, due_date) методом Гамильтона.
/// Инварианты:
///   1) sum(allocated_i) == min(available_minor, sum(due_i)) — 0 потерянных копеек
///   2) 0 <= allocated_i <= due_i
///   3) Полная инвариантность к перестановкам входа (Total Order tie-breaker)
pub fn allocate_ens_art45_p10(
    available_minor: i64,
    same_queue_and_date_group: &[EnsObligationSlice],
) -> Result<Vec<(String, i64)>, &'static str> {
    if available_minor < 0 || available_minor > MAX_MONEY_MINOR {
        return Err("available_minor out of bounds");
    }
    let mut ordered: Vec<&EnsObligationSlice> = same_queue_and_date_group
        .iter()
        .filter(|o| o.ens_eligible && o.due_minor > 0)
        .collect();
    if ordered.is_empty() {
        return Ok(Vec::new());
    }
    ordered.sort_by(|a, b| {
        (&a.due_date, &a.kbk, &a.oktmo, &a.obligation_id)
            .cmp(&(&b.due_date, &b.kbk, &b.oktmo, &b.obligation_id))
    });

    let total_due: i128 = ordered
        .iter()
        .try_fold(0_i128, |acc, o| acc.checked_add(o.due_minor as i128))
        .ok_or("total_due overflow")?;
    if available_minor == 0 {
        return Ok(ordered.iter().map(|o| (o.obligation_id.clone(), 0)).collect());
    }
    let avail_128 = available_minor as i128;
    if avail_128 >= total_due {
        return Ok(ordered.iter().map(|o| (o.obligation_id.clone(), o.due_minor)).collect());
    }

    struct Cand<'a> {
        ob: &'a EnsObligationSlice,
        quotient: i64,
        remainder: i128,
    }
    let mut cands = Vec::with_capacity(ordered.len());
    let mut sum_q: i64 = 0;
    for ob in ordered {
        let num = avail_128
            .checked_mul(ob.due_minor as i128)
            .ok_or("i128 mul overflow")?;
        let q = (num / total_due) as i64;
        let rem = num % total_due;
        sum_q += q;
        cands.push(Cand { ob, quotient: q, remainder: rem });
    }

    let leftover = (available_minor - sum_q) as usize;
    // Total Order tie-breaker: остаток DESC -> due_minor DESC -> КБК ASC -> ОКТМО ASC -> ID ASC
    cands.sort_by(|a, b| {
        b.remainder
            .cmp(&a.remainder)
            .then_with(|| b.ob.due_minor.cmp(&a.ob.due_minor))
            .then_with(|| a.ob.kbk.cmp(&b.ob.kbk))
            .then_with(|| a.ob.oktmo.cmp(&b.ob.oktmo))
            .then_with(|| a.ob.obligation_id.cmp(&b.ob.obligation_id))
    });
    for c in cands.iter_mut().take(leftover) {
        c.quotient += 1;
    }

    let mut out: Vec<(String, i64)> = cands
        .into_iter()
        .map(|c| (c.ob.obligation_id.clone(), c.quotient))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
```

### 2.2 3-ступенчатые пени ст. 75 НК РФ (`packs/ru/wasm/src/ens/penalties_3tier.rs`)
Параметризуются из `.atcp` (`cbr_key_rate_calendar`, `penalty_tiers`, `rounding_mode = "HALF_UP"`).
- **Организации (`ORG`, п. 5.1 ст. 75 в ред. 363-ФЗ на `2025-01-01..=2027-12-31`):** дни просрочки `1..=30` → `1/300`, дни `31..=90` → `1/150`, дни `91+` → `1/300` (с `2028-01-01` при отсутствии нового `.atcp` автоматически вступает общий порядок `1/150` с 31-го дня).
- **ИП / ФЛ (`IP`):** всегда `1/300`.
- **Защита положительного сальдо (п. 3 ст. 75, Письмо ФНС № БВ-4-7/14776):** если в день `d` подтверждённое сальдо `Saldo(68.90) + Saldo(68.90.R)` (строго **без `68.90.P`**!) покрывает недоимку → дневная пеня строго `0` коп.
- **Точный целочисленный расчёт в `i128`:** за интервал из `days` дней с постоянными `(unpaid_minor, cbr_rate_bps, tier_den)` начисляется `div_rounded_i128(unpaid_minor * cbr_rate_bps * days, tier_den * 10_000, HalfUp)`.
- **Контрольный вектор:** недоимка `300 000.00 ₽` (`30_000_000` коп.), ключевая ставка `21%` (`2100 bps`), `33` дня (`30` дн. × `1/300` + `3` дн. × `1/150`):
  - дни 1–30: `30_000_000 * 2100 * 30 / 3_000_000 = 630_000` коп.
  - дни 31–33: `30_000_000 * 2100 * 3 / 1_500_000 = 126_000` коп.
  - **Итого:** ровно **`756_000` коп. (`7 560.00 ₽`)**.

### 2.3 4-проходный сверщик `RU_ENS_4PASS_RECONCILE` (`0` автомутаций `fin_journal_entry`!)
```rust
// packs/ru/wasm/src/ens/reconciler_4pass.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EnsDiscrepancyCode {
    OktmoOrKppMismatch,          // 1) Расхождение ОКТМО/КПП -> 2-строчный черновик КНД 1110355 (0 + amount)
    UnrecordedPenaltyOrFine,     // 2) Пени/штраф ФНС -> пересчёт RU_ENS_PENALTIES_3TIER + проверка БВ-4-7/14776
                                 //    -> Акт сверки КНД 1160070 (отмена) ИЛИ черновик Дт 91.02 Кт 68.90 (nu=0)
    ProportionalFifoAllocation,  // 3) Дефицит/пропорциональный сплит п. 10 -> черновик платёжки пополнения ЕНП
    PaymentInTransit,            // 4) Платёж ЕНП в пути (не дошёл до КНД 1120502) -> ожидание + мониторинг
    UndeclaredFnsAssessment,     // 5) Начисление ФНС без локальной базы -> алерт на ручной разбор
}

/// 4 прохода в i64/i128 поверх prefetched батча (КНД 1160082 + 1120502 + ru_ens_ledger_6890):
/// Pass 1 (Header Parity): local_6890_free == fns_free && local_6890r == fns_reserved -> MATCHED_EXACT.
/// Pass 2 (Exact Bipartite Match): точное спаривание по (direction, kbk_20, kpp, oktmo, due_date, amount_minor).
/// Pass 3 (5-Code Root-Cause Classifier): классификация всех неспаренных строк; инвариант:
///   sum(classified_discrepancies) == (local_6890_free + local_6890r) - (fns_free + fns_reserved).
/// Pass 4 (Safe Action Drafts): ТОЛЬКО черновики (1110355, 1160070, платёжка ЕНП, проводка Дт 91.02 Кт 68.90);
///   0 записей в fin_journal_entry до явного акцепта Главбуха!
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457
| Код ошибки | HTTP | Условие | `hint` |
|---|---|---|---|
| `aifina.tax.sfr_6911_not_in_ens` | 422 | Попытка провести взносы СФР на травматизм (`69.11`) через `ru_ens_ledger_6890` | Взносы на травматизм уплачиваются отдельной платёжкой в СФР до 15-го числа вне ЕНС |
| `aifina.tax.ens_advance_cross_year_forbidden` | 422 | Сводное (предварительное) уведомление с `01.09.2026` выходит за пределы календарного года | Разбейте предварительное уведомление строго по календарным годам |
| `aifina.tax.ks_critical_refusal` | 422 | Блокировка `КНД 1110355` по Приказу ФНС № ЕД-7-15/19@: 3-й месяц РСВ (`21/03`, `31/03`, `33/03`, `34/03`), НДС, прибыль (кроме агента), годовой УСН (`34/04`), имущественные ЮЛ с `2027-Q1`, либо уже сданная декларация | Удалите недопустимые строки уведомления — обязательство формируется из декларации/расчёта |

### 3.2 Инварианты 3 субсчетов и календаря `КНД 1110355`
- **Изоляция `68.90.P` (`ACCEPTED_CAMERAL_PENDING`):** возмещение НДС и уточнёнки к уменьшению (подп. 3.1 / пп. 1 п. 5 ст. 11.3 НК РФ) не увеличивают `local_6890_free_minor` и не засчитываются в покрытие пеней по Письму № БВ-4-7/14776 до `CAMERAL_CONFIRMED_TO_6890`.
- **`RESERVE_CANCEL_ON_ARREARS` (п. 6 ст. 78 НК РФ):** при возникновении отрицательного сальдо `68.90` резерв `68.90.R` автоматически расформировывается (`Дт 68.90 Кт 68.90.R`) и направляется в 7 очередей FIFO.
- **Календарь `1110355`:** окна НДФЛ `1..22` (`25/28`), `23..конец` янв–ноя (`3/5`), декабрь `23.12..31.12` (`34/13`, последний рабочий день года из календаря `.atcp`); семантика полной замены по `(org_id, kbk_20, kpp, oktmo, calendar_year, ens_window_code)`; легитимные отрицательные уведомления УСН за H1/9M.

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `e2e_12_ens_6890_and_4pass_recon::vat_1_3_split_and_ndfl_windows_2026` | НДС `30 000 ₽`; ЕНП `20M` коп.; окна НДФЛ 1 (`4.5M` в `68.90.R`), взносы `8M`, окно 2 (`5.5M`), дек. `34/13` | `1/3` НДС строго `28.04`, `28.05`, перенос `29.06.2026`; `68.90.R` гасится `28.05`; `34/13` на последний рабочий день года из `.atcp` |
| `e2e_12_ens_6890_and_4pass_recon::t07_t08_7queues_hamilton_split_and_3tier_penalties` | 3 равных обязательства по `100` коп. при `avail=100`; недоимка `300k ₽` × `21%` × `33` дн.; рост `Q5..Q7` | Сплит ровно `(34, 33, 33)` инвариантен к перестановкам; пеня ровно `756_000` коп.; рост `Q5..Q7` не меняет `Q1..Q4` ни на 1 коп. |
| `e2e_12_ens_6890_and_4pass_recon::recon_4pass_zero_gl_mutation_and_bv_4_7_14776` | XML `1160082` (`1_985_000` vs `2_000_000`) + `1120502` (ОКТМО `45382000` vs `45384000`) | **0 новых строк `fin_journal_entry` до акцепта**; черновик 2-строчного `1110355` (`0` + `4_500_000`), Акт `1160070` по БВ-4-7/14776, черновик пеней `15_000`; после акцепта -> `MATCHED_EXACT` |
| `ens_reconciler_property::prop_p4_8_01_7queue_conservation_and_zero_gl_mutation` | `proptest`: 500 историй ЕНП + 10 000 случайных сплитов (`1..50` обязательств) | `count(fin_journal_entry)` до == после; сумма расхождений Прохода 3 == `(68.90+68.90.R) - (fns_free+fns_res)`; `sum(split) == min(avail, total_due)` |
| `ens_rls_and_negative::order_ed_7_15_19_sfr_6911_and_rls_14_mutants` | РСВ `21/03`, НДС, имущество `2027-Q1`, кросс-год сводное, `69.11` в ЕНС, `M01..M14` | `422 ks_critical_refusal`, `422 ens_advance_cross_year_forbidden`, `422 sfr_6911_not_in_ens`, `14/14` RLS убиты |

### Команды приёмки (включая Phase 04 Exit Mutation Gate `>= 90.0%`)
```bash
! rg -n '\b(f32|f64)\b|18201061201010000510|18210102010011000110|2026-12-30' packs/ru/wasm/src/ens packs/ru/connector/src/ens
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo test --manifest-path packs/ru/wasm/Cargo.toml
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- statutory-gate --up-to-phase P04 --dbs sqlite,pg --offline-xsd
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci --test holding_ru_ae_golden_parity
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- tax_ ru_ regcloud_
cargo mutants --manifest-path crates/aifina-rs/Cargo.toml -p aifina-tax --minimum-pass-rate 90.0
cargo mutants --manifest-path packs/ru/wasm/Cargo.toml --minimum-pass-rate 90.0
```

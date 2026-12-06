# P7.8 · Материал #25 — Движок 3-гейтовой сверки `mig_3gate_recon` (`0 DuckDB`, `i128`), `Dual-000` (`000.BAL`/`000.UNM`/`000.OB`/`000.LEGACY_1C`), карантин 10 аномалий 1С, `Parallel Run` (`RedNegative`) и акт сверки cutover

> **Карточка задачи:** [`P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md`](../../P7.8-migration-dual-000-ai-coa-mapper-3gate-and-parallel-run.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§4.1–§4.2) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `0 DuckDB`, `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()`, строго **`0` копеек допуска** во всех 3 гейтах, `CommandBus` -> `Ledger::post` / `Ledger::reverse(StornoMode::RedNegative)` (0 прямых вставок в `fin_journal_entry`), `AiCoaMapper` строго `ToolTier <= 1` (`0` ПДн и `0` сумм в промпте).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P7.8`
| Файл | Назначение | Инвариант / бюджет |
|---|---|---|
| `crates/aifina-rs/crates/aifina-migration/src/reconcile/mig_3gate_recon.rs` | Чистый Rust движок 3-Gate сверки (`FxHashMap<LedgerKey, OsvRowI128>` + `BTreeMap`, `i128` копейки и `qty_micro`, `~80 MiB` RAM на 500k строк, `< 1 s`) | Перенесено из `aifina-olap`; **`0 DuckDB`**, `#![forbid(unsafe_code)]`, `0` копеек допуска |
| `crates/aifina-rs/crates/aifina-migration/src/reconcile/three_gate_service.rs` | Оркестратор 3 гейтов (`INV-MIG-3`), страж `MIG_SUBLEDGER_MISSING`, страж классов ФСБУ 4/2023 (`ERR_MIG_ECON_CLASS_MISMATCH`), выпуск `MigrationZeroDeltaCertificate` (JCS + `Typst 0.15.1` `PDF/A-2u`) | Переход `migration_run -> FINALIZED` физически заблокирован при невязке `>= 1` коп. |
| `crates/aifina-rs/crates/aifina-migration/src/posting/dual_000_opening_poster.rs` | Ввод остатков `Dual-000` на `cutoff_date - 1d` через `CommandBus`: `000.BAL`, `000.UNM` (`active_row_count == 0`), `000.OB` (`I1b`), `000.LEGACY_1C`; сохранение исторических валютных сумм `base_amount_minor` | `Resume FSM` по `Idempotency-Key` (`F12`), без авто-подгона разбаланса |
| `crates/aifina-rs/crates/aifina-migration/src/posting/seven_subledgers_seeder.rs` | Атомарное заселение 7 субкниг (`fin_open_item`, `tax_vat_advance_lots`, `inv_cost_lot`, `tax_usn_inventory_lot`, `fa_asset`+`lease_contract`, `hr_avg_earnings_12m`, `tax_payer_state`) | `Δ === 0` коп. против синтетики ГК |
| `crates/aifina-rs/crates/aifina-migration/src/normalize/party_inn_kpp_dedup.rs` | Мост идентичности `ext_identity_link` / `imp_identity_map` (`1c.guid -> PrefixedUlid`), дедуп `(ИНН, КПП)` + ветвление филиалов `party_branch` + карантин 10 аномалий | Все исходные `1c.guid` сохраняются для идемпотентного ре-импорта |
| `crates/aifina-rs/crates/aifina-migration/src/mapper/ai_coa_mapper.rs` | Детерминированный 94н + `AiCoaMapper` (`ToolTier <= 1`, `PROPOSED_DRAFT` до подписи `ConfirmationPackage`) | `0` ИНН/ФИО/СНИЛС и `0` денежных сумм в LLM-запросе |
| `crates/aifina-rs/crates/aifina-migration/src/parallel_run/{delta_sync,onec_diff_engine,enterprise_data_120_exporter}.rs` | Квартальный `Parallel Run`: ретро-правки строго через `Ledger::reverse(StornoMode::RedNegative)`, ежедневная сверка `OnecDiffEngine` (`0` коп.), обратный экспорт `EnterpriseData 1.20` | Запрет положительных обратных проводок, раздувающих ОСВ |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Структуры памяти `mig_3gate_recon.rs` (`~80 MiB` на 500k строк, `0 DuckDB`, `i128`)
```rust
// crates/aifina-rs/crates/aifina-migration/src/reconcile/mig_3gate_recon.rs (#![forbid(unsafe_code)])
use std::collections::{BTreeMap, HashMap};
use aifina_core::{Failure, PrefixedUlid};

/// 48-байтовый плотный ключ разреза (account + org + currency + 2x subconto u128).
/// 500_000 записей * (48 + 112) B = ровно 80 MiB RAM!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LedgerKey {
    pub account_code_packed: u64, // Кодированный номер листового счёта 94н
    pub currency_iso3: [u8; 3],
    pub book_kind: u8,            // 0 = RSBU, 1 = MGMT, 2 = NU
    pub subconto_1: u128,         // 0 если отсутствует; иначе canonical_target_id / 1c.guid
    pub subconto_2: u128,
}

/// 112-байтовый аккумулятор ОСВ в целых копейках i128 и qty_micro (10^-6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsvRowI128 {
    pub dt_begin_kop: i128,
    pub kt_begin_kop: i128,
    pub dt_turn_kop: i128,
    pub kt_turn_kop: i128,
    pub dt_end_kop: i128,
    pub kt_end_kop: i128,
    pub qty_micro: i128,
}

impl OsvRowI128 {
    pub fn add_assign(&mut self, other: &Self) {
        self.dt_begin_kop += other.dt_begin_kop;
        self.kt_begin_kop += other.kt_begin_kop;
        self.dt_turn_kop += other.dt_turn_kop;
        self.kt_turn_kop += other.kt_turn_kop;
        self.dt_end_kop += other.dt_end_kop;
        self.kt_end_kop += other.kt_end_kop;
        self.qty_micro += other.qty_micro;
    }

    pub fn max_abs_delta(&self, other: &Self) -> i128 {
        [
            (self.dt_begin_kop - other.dt_begin_kop).abs(),
            (self.kt_begin_kop - other.kt_begin_kop).abs(),
            (self.dt_turn_kop - other.dt_turn_kop).abs(),
            (self.kt_turn_kop - other.kt_turn_kop).abs(),
            (self.dt_end_kop - other.dt_end_kop).abs(),
            (self.kt_end_kop - other.kt_end_kop).abs(),
            (self.qty_micro - other.qty_micro).abs(),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict { Pass, Warn, Blocking }

#[derive(Debug, Clone)]
pub struct Gate2Mismatch {
    pub key: LedgerKey,
    pub expected_1c: OsvRowI128,
    pub actual_aifina: OsvRowI128,
    pub max_delta: i128,
}

#[derive(Debug, Clone)]
pub struct ThreeGateReport {
    pub gate1_verdict: GateVerdict,
    pub gate2_verdict: GateVerdict,
    pub gate3_verdict: GateVerdict,
    pub suspense_000_bal_kop: i128,
    pub suspense_000_unm_active_rows: u64,
    pub legacy_1c_imbalance_kop: i128,
    pub gate2_mismatches: Vec<Gate2Mismatch>,
    pub subledger_missing_codes: Vec<String>, // MIG_SUBLEDGER_MISSING
    pub econ_class_mismatches: Vec<String>,   // ERR_MIG_ECON_CLASS_MISMATCH
    pub vat_76av_delta_kop: i128,
    pub anomalies: Vec<MigrationAnomalyRecord>,
}

#[derive(Debug, Clone)]
pub struct MigrationAnomalyRecord {
    pub code: &'static str, // "MIG-1C-001" .. "MIG-1C-010"
    pub severity: GateVerdict,
    pub source_1c_guid: Option<String>,
    pub detail: String,
}

/// Gate 1 + Gate 2 ядро: строгий допуск 0 копеек, запрет взаимного гашения на 000.UNM.
pub fn evaluate_gate1_and_gate2(
    bal_000_kop: i128,
    unm_000_active_rows: u64,
    legacy_1c_imbalance_kop: i128,
    expected_1c_osv: &HashMap<LedgerKey, OsvRowI128>,
    actual_aifina_osv: &HashMap<LedgerKey, OsvRowI128>,
    subledger_adapter_statuses: &BTreeMap<String, (i128, &'static str, u64)>, // (|bal|, status, row_count)
) -> Result<(GateVerdict, GateVerdict, Vec<Gate2Mismatch>, Vec<String>), Failure> {
    // Gate 1: Balance(000.BAL) === 0 AND ActiveRowCount(000.UNM) === 0
    let gate1 = if bal_000_kop == 0 && unm_000_active_rows == 0 && legacy_1c_imbalance_kop == 0 {
        GateVerdict::Pass
    } else {
        GateVerdict::Blocking
    };

    // Gate 2a: Запрет тихих заглушек 7 субкниг (MIG_SUBLEDGER_MISSING)
    let mut missing_subledgers = Vec::new();
    for (name, (abs_bal, status, rows)) in subledger_adapter_statuses {
        if *abs_bal > 0 && (*status == "UNIMPLEMENTED_ADAPTER" || *rows == 0) {
            missing_subledgers.push(format!("MIG_SUBLEDGER_MISSING:{name}"));
        }
    }

    // Gate 2b: Посчётная и посубконтная сверка с допуском ровно 0 копеек
    let mut mismatches = Vec::new();
    for (k, exp) in expected_1c_osv {
        let act = actual_aifina_osv.get(k).copied().unwrap_or_default();
        let delta = exp.max_abs_delta(&act);
        if delta != 0 {
            mismatches.push(Gate2Mismatch { key: *k, expected_1c: *exp, actual_aifina: act, max_delta: delta });
        }
    }
    for (k, act) in actual_aifina_osv {
        if !expected_1c_osv.contains_key(k) {
            let delta = act.max_abs_delta(&OsvRowI128::default());
            if delta != 0 {
                mismatches.push(Gate2Mismatch { key: *k, expected_1c: OsvRowI128::default(), actual_aifina: *act, max_delta: delta });
            }
        }
    }

    let gate2 = if missing_subledgers.is_empty() && mismatches.is_empty() {
        GateVerdict::Pass
    } else {
        GateVerdict::Blocking
    };
    Ok((gate1, gate2, mismatches, missing_subledgers))
}
```

### 2.2. Схема таблицы `ext_identity_link` и карантина `mig_anomaly_quarantine`
```sql
-- Мост идентичности 1С GUID -> PrefixedUlid (гарантия идемпотентности долива и слияния дублей)
CREATE TABLE ext_identity_link (
    org_id          TEXT COLLATE "C" NOT NULL,
    source_system   TEXT COLLATE "C" NOT NULL, -- '1C_BP30' | '1C_UT11' | '1C_UNF30' | '1C_ZUP31'
    source_db_uuid  TEXT COLLATE "C" NOT NULL,
    entity_kind     TEXT COLLATE "C" NOT NULL, -- 'PARTY' | 'CONTRACT' | 'ITEM' | 'ACCOUNT' | 'DOC' | 'FA'
    ext_guid_1c     TEXT COLLATE "C" NOT NULL,
    canonical_id    TEXT COLLATE "C" NOT NULL, -- PrefixedUlid (pty_01J..., stk_01J..., acc_01J...)
    payload_blake3  TEXT COLLATE "C" NOT NULL,
    merge_reason    TEXT COLLATE "C",          -- NULL | 'EXACT_INN_KPP_MERGE' | 'BROKEN_REF_STUB'
    batch_id        TEXT COLLATE "C" NOT NULL,
    PRIMARY KEY (org_id, source_system, source_db_uuid, entity_kind, ext_guid_1c)
);
```

### 2.3. Алгоритм `Dual-000` (`dual_000_opening_poster.rs`) и `Parallel Run` (`RedNegative`)
1. **Триада счетов `000` (`kind = 'suspense'`):**
   - `000.BAL`: контр-нога всех замапленных счетов (`Дт A / Кт 000.BAL` при `dt_kop > 0`, `Дт 000.BAL / Кт A` при `kt_kop > 0`, без сворачивания активно-пассивных `60/62/68/69/70/71/73/75/76`, с параллельным переносом НУ/ПР/ВР и исторической рублёвой оценки валютных остатков `base_amount_minor`). По завершении: `Σ(Кт 000.BAL) - Σ(Дт 000.BAL) === 0`.
   - `000.UNM`: карантин незамапленных счетов; Gate 1 проверяет **`ActiveRowCount(000.UNM) === 0`** (запрещает взаимное гашение `+500k` и `-500k` двух забытых счетов!).
   - `000.OB`: забалансовый мост для `001..011`, `МЦ.04`, `ГТД` (`I1b`), не затрагивающий `000.BAL`.
   - `000.LEGACY_1C`: карантин исторического разбаланса `Δ_000 != 0` самой базы-донора 1С (блокирует запечатывание БФО до `HistoricalImbalanceResolutionAct`).
2. **Параллельное ведение (`Parallel Run`, 1–4 недели) и cutover:**
   - Инкрементальные L2-дельты отслеживаются в `imp_doc_sync_state(org_id, onec_guid, version_hash_sha256, last_journal_entry_id)`.
   - При изменении/удалении документа в 1С (`version_hash_sha256` изменился) выполняется **ТОЛЬКО `Ledger::reverse(last_journal_entry_id, StornoMode::RedNegative)`** + `Ledger::post(new_revision)` — положительные обратные проводки запрещены (иначе раздуваются обороты ОСВ!).
   - Ежедневный прогон `OnecDiffEngine` сверяет ОСВ, Книгу покупок, Книгу продаж и КУДиР между 1С и `SemanticQuery` AiFina с порогом **`max_abs_delta_minor == 0`**.
   - **Точка Cutover:** при прохождении всех 3 гейтов и `OnecDiffEngine == 0` выпускается неизменяемый криптографический акт сверки **`MigrationZeroDeltaCertificate`** (канонический RFC 8785 JCS + `SHA-256` + печатная форма `PDF/A-2u` через `Typst 0.15.1`, депонированный в `FileCustodyPort` / `Vaulter` и подписанный УКЭП главбуха через `HumanActorProof`).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Полная матрица карантина 10 обязательных аномалий реальных баз 1С (`MIG-1C-001..010`)
| Код | Аномалия реальной базы 1С | Детектор в `mig_3gate_recon` | Детерминированная обработка в `aifina-migration` | Вердикт гейта |
|---|---|---|---|---|
| `MIG-1C-001` | Битые ссылки (`<Объект не найден>`, удалённый элемент с остатком) | Gate 1: `ext_guid` отсутствует в `02_catalogs` или `deletion_mark == true` при ненулевом сальдо | Карантинная заглушка `BROKEN_REF_<SHORT_GUID>` в `ext_identity_link`; перенос точной суммы без потери копеек; ведомость доочистки | `WARN` (`BLOCK` без ИНН на `60/62`) |
| `MIG-1C-002` | Дубли контрагентов (одинаковый ИНН + КПП либо разный КПП) | Gate 1: кластеризация по `(ИНН, КПП)` и по `ИНН` | Совпадение `(ИНН, КПП)` -> автослияние в `canonical_id` (`pty_*`) с сохранением всех `1c.guid` в `ext_identity_link`; разные КПП -> `party_branch` без авто-слияния | `INFO` / `WARN` |
| `MIG-1C-003` | Красные/отрицательные остатки и «пустые рубли» на складе (`41`/`10`/`43`) | Gate 2: `qty_micro < 0` или `(qty_micro == 0 && bu_dt_kop != 0)` | Отрицательное кол-во -> `inv_short_position` / `STOCK_DEFICIT`; нулевое кол-во с суммой -> `zero_qty_residual_lot` (`ZQC-01`); баланс `000.BAL == 0` сохраняется + черновик корректировки | `WARN` / `BLOCK` закрытия себестоимости |
| `MIG-1C-004` | Незачтённые авансы и развёрнутое/перевёрнутое сальдо `60`/`62` (и пустой договор) | Gate 2: парные `60.01/60.02`, `62.01/62.02` по `(Контрагент, Договор)` или пустое субконто «Договор» | Сохраняется развёрнуто 1:1 (без авто-схлопывания!); при пустом договоре создаётся синтетический договор (`is_migration_synthetic = true`); формируется пакет предложений зачёта на `T0 + 1` | `WARN` |
| `MIG-1C-005` | Несоответствие НДС `76.АВ`/`76.ВА` расчётному (`62.02 × r/(100+r)`) | Gate 3: `|76.АВ - Σ(62.02 × r/(100+r))| > 0` коп. с учётом переходного периода `20/120` (2025) vs `22/122`, `5/105`, `7/107` (2026) и архивной `18/118` | Архивные ставки сохраняются без пересчёта под `22%`; расхождения и «висящие» авансы старше 3 лет выносятся в ведомость Gate 3 на подтверждение главбуха | `WARN` |
| `MIG-1C-006` | Ручные `ОперацияБух`, расходящиеся с регистрами накопления, и пустое 3-е субконто `ДокументРасчетов` | Gate 3: дельта между ГК и регистрами + `documents/manual_ops` | `ManualJournalEntry` переносится без перепроведения; при пустом `ДокументРасчетов` создаётся `fin_open_item` с `origin = '1C_MANUAL_NO_SETTLEMENT_DOC'`; разрыв выводится на выбор источника истины | `INFO` / `BLOCK` при разрыве регистра |
| `MIG-1C-007` | Красное сторно (`dt_kop < 0` / `kt_kop < 0`) и пометка на удаление проведённых документов | В `04_journal_postings`: отрицательные суммы или `deletion_mark == true` | Сторно переносится со знаком (`is_storno = true`, без раздувания оборотов); помеченные на удаление исключаются в журнал `mig_skipped_docs` | `PASS` |
| `MIG-1C-008` | Ненулевое сальдо на счёте `000` в самой базе 1С или `Δ_000 != 0` | Gate 1/2: остаток на `000` либо `Σ Дт != Σ Кт` | Изоляция в `000.LEGACY_1C` (`HISTORICAL_DONOR_IMBALANCE`), блокирует чистый акт и БФО до подписания `HistoricalImbalanceResolutionAct` | **`BLOCKER`** |
| `MIG-1C-009` | Незакрытые затратные/реформационные счета (`20/25/26/44/90/91/99`) и валютные остатки без рублёвой оценки | Gate 2: ненулевые `90/91/99` на `01.01`, либо расхождение `(val_kop, bu_rub_kop)` по ПБУ 3/2006 | На `01.01` -> **`MIG_REFORMATION_MISSING_BLOCKER`**; внутри года -> `PASS` (перенос YTD-оборотов); валютные суммы переносятся 1:1 по исторической оценке + отчёт ПБУ 3/2006 (авансы `60.22/62.22` не переоцениваются) | **`BLOCK` (`01.01`)** / `WARN` |
| `MIG-1C-010` | Некорректные элементы ОС ФСБУ 6/2020 и битые символы CP1251 | Gate 3: `СПИ_ост == 0` при `S_балл > S_ликв`, `S_ликв > S_балл`, управляющие байты | Суммы `01/02` переносятся 1:1, ОС переводится в `REQUIRES_SPI_REVISION` (блокировка амортизации до пересмотра СПИ); строки санитизируются в песочнице с сохранением исходного хэша в `ext_identity_link` | `WARN` / `BLOCK` амортизации ОС |

### 3.2. Коды ошибок RFC 9457 (`P7.8`)
- `422 urn:aifina:problem:migration:subledger-missing` (`MIG_SUBLEDGER_MISSING`) — ненулевое сальдо контрольного счёта при `row_count == 0` или `adapter_status == UNIMPLEMENTED_ADAPTER`.
- `422 urn:aifina:problem:migration:econ-class-mismatch` (`ERR_MIG_ECON_CLASS_MISMATCH`) — маппинг нарушает экономический класс Баланса ФСБУ 4/2023 (например `41 -> 51`) без `ReclassificationAct`.
- `422 urn:aifina:problem:migration:unmapped-rows-nonzero` — `ActiveRowCount(000.UNM) > 0` даже при нулевом сальдо.
- `409 urn:aifina:problem:migration:reformation-missing` (`MIG_REFORMATION_MISSING_BLOCKER`) — незакрытые `90/91/99` на срез `01.01`.

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_dual_000_and_7subledgers_zero_kopek_parity` | `aifina-migration` | БП 3.0 на `2026-01-01` (аванс `20/120`, `10 000 USD` на `52`, УСН партии, ФСБУ 6/25): `000.BAL == 0`, `000.UNM rows == 0`, равенство 7 субкниг до `0` коп., январский УПД `5.03` автозаполняет строку `5б` и зачитывает `20 000,00 ₽` с `76.АВ` |
| `test_000_unm_annihilation_blocked_and_subledger_missing` | `aifina-migration` | `Дт 500k + Кт 500k` на `000.UNM` -> блок Gate 1 (`active_row_count == 2`); пустая субкнига при `|41.01| > 0` -> `MIG_SUBLEDGER_MISSING` |
| `test_fsbu4_econ_class_guard_and_10_anomalies_matrix` | `aifina-migration` | `INVENTORY -> CASH` -> `ERR_MIG_ECON_CLASS_MISMATCH`; все 10 аномалий `MIG-1C-001..010` и ПБУ 18/02 (`is_tax_tracked_nu`, `09/77`) детерминированно классифицированы |
| `test_ai_coa_mapper_tier1_zero_pii_and_zero_amounts` | `aifina-migration` | В перехваченном промпте `AiCoaMapper` `0` ИНН/ФИО/СНИЛС и `0` сумм; `POST` заблокирован без `ConfirmationPackage` |
| `test_parallel_run_red_storno_onec_diff_and_f12_resume` | `aifina-migration` | Ретро-правка `100k -> 80k` даёт `is_red_storno = true` и оборот ОСВ ровно `80k` (`OnecDiffEngine` `delta == 0`); падение посреди 5 000 строк (`F12`) -> `resume()` доводит до `FINALIZED` с `0` дублей и выпускает `MigrationZeroDeltaCertificate` (`PDF/A-2u`) |
| `test_mig_3gate_recon_500k_rows_under_1s_and_100mib` | `aifina-migration` | 500 000 строк ОСВ агрегируются в чистом Rust (`0 DuckDB`) за `< 1 s` при пиковом RSS `< 100 MiB` |

```bash
# Команды верификации P7.8
MANIFEST="crates/aifina-rs/Cargo.toml"
! grep -rnE '^\s*(duckdb|serde_jcs)\s*=' "$MANIFEST" crates/aifina-rs/crates/aifina-migration/Cargo.toml
cargo clippy --manifest-path "$MANIFEST" -p aifina-migration -p aifina-api --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-migration
```

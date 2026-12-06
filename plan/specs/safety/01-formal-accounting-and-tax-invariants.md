# 01. Формальные математические инварианты учёта, налогов, ИИ и паритета СУБД (`T01..T14`)

> **Родительский хаб:** [S05-formal-invariants-golden-tax-and-upstream-prs.md](../S05-formal-invariants-golden-tax-and-upstream-prs.md)
> **Архитектура AiFina 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../../00-ARCHITECTURE-OVERRIDE.md), [v2/01 Rust ERP SDK & Pins](../v2/01-rust-erp-sdk-structure-naming-and-pins.md), [v2/02 Universal Tax Engine](../v2/02-universal-tax-engine-and-packs.md).
> **Нормативная база ADR:** [DECISIONS.md](../../DECISIONS.md), [ADR-071 и ADR-072](../../decisions/10-ecosystem-reghub-verification-and-swarm.md), [ADR-003..005](../../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-012..016](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [ADR-018..024](../../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-025..029](../../decisions/04-tax-fsbu-regcloud-and-ens.md), [ADR-041..046](../../decisions/06-trade-inventory-and-marketplace-sellers.md), [ADR-047..051](../../decisions/07-payroll-hr-zup-and-ndfl.md), [ADR-052..056](../../decisions/08-skd2-ux-and-1c-migration.md), [ADR-060..065](../../decisions/09-studio-sdk-agentools-and-ai.md).
> **Синхронизация с эталонным DDL:** [0001..0004.sql](../../examples/migrations/) · [S01](../S01-database-schema-parity-and-rls-matrix.md) (`OPUS-Z1..Z8`).
> **Назначение:** Формализованный каталог исполняемых математических аксиом, SQL/Rust-предикатов (`crates/aifina-core`, `crates/aifina-ledger`, `crates/aifina-tax`), генераторов `StatefulPropertyTest` (Rust `proptest` + детерминированный симулятор `VOPR`) и матрицы 14 ловушек побайтового паритета `SQLite >= 3.54 WAL STRICT (sqlite3mc 2.7.1) === PostgreSQL 19.0`.

---

## 1. Аксиоматический базис денежной и количественной арифметики

Во всех крейтах Unified Rust Core `crates/aifina-rs/crates/aifina-*` (`#![forbid(unsafe_code)]`, Edition 2024, `rustc >= 1.99.1`), страновых пакетах `packs/*` и отраслевых конфигурациях `configs/*` (а также в тонких UI `apps/aifina-client` и `apps/aifina-web`) действуют четыре базовых математических закона без `IEEE-754 binary64` (`f32`/`f64`/`double`/`number`):

1. **Деньги, рациональные ставки и построчный барьер переполнения (`Money`, `RationalRate`, `RoundingMode` в `crates/aifina-core`, `OPUS-Z2-16`):**
   - `Money { minor: i64, currency: CurrencyCode }` (ISO 4217); на всех внешних JSON / JCS / FRB границах строго объект **`{"currency":"RUB","minor":"1250050"}`** (десятичная строка без ведущих нулей, `0` `f64`/`double`/`number` и `0` `Int64List` на Web).
   - На уровне БД каждая строка журнала ограничена доменом `±999_999_999_999_999` (`10^15 - 1` коп. = `10` трлн ₽) при `line_no BETWEEN 1 AND 9000`, что гарантирует отсутствие переполнения 64-битного `SUM(INTEGER)` в SQLite и агрегатов в памяти (`9000 * 10^15 = 9 * 10^18 < 2^63 - 1`).
   - В промежуточных умножениях пропорций, курсов и налоговых баз используется исключительно `i128` или `rust_decimal` (для дисконтирования ФСБУ 25 `scale=28`) со строгим проверяемым приведением `try_into::<i64>()` и **явным `RoundingMode`** (`HalfUp` / `HalfEven` / `Floor` / `Ceil` / `WholeUnitHalfUp`; реализация `Default` для `RoundingMode` **запрещена**; для российского налогового учёта `RoundingMode::HalfUp` симметрично от нуля: `round(-x) === -round(x)`).
   - Налоговые ставки в `crates/aifina-tax` задаются строго рациональной дробью `RationalRate { num: i64, den: i64 }` (`den > 0`: `22/100`, `22/122`, `5/105`, `7/107`).
2. **Количества, курсы и идентификаторы (`QtyScaled11`, `QtyMicro`, `rate_nano`, `PrefixedUlid`):** количества первичных документов ФНС № 970 (`N(26.11)` УПД 5.03) хранятся в `QtyScaled11` (`i128`, `10^11`, десятичной строкой на проводе), складские остатки — в `QtyMicro` (`i64`, `10^6`, строкой на проводе), валютные курсы и общие доли — в `rate_nano` (`i64`, `10^9`) либо базисных пунктах `bps` (`i64`, `10^4`), доли раздельного учёта НДС — в `ppm` (`i64`, `10^6`). Все первичные ключи — **Prefixed ULID** (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_`, `pay_`, `cmd_`, `cst_`, `ext_`).
3. **Евклидов закон распределения Хамильтона (`MoneyAllocation` / Largest-Remainder в `crates/aifina-core`, `OPUS-Z2-11..12`):** пропорциональное разбиение знаковой суммы $S \in \mathbb{Z}$ по неотрицательным весам $w_1, \dots, w_n$ ($W = \sum w_i > 0$) вычисляется в `i128` через модуль $|S|$, евклидово деление `rem_i = (|S| * w_i) % W >= 0`, `q_i = ((|S| * w_i) - rem_i) / W` и раздачу остатка $R = |S| - \sum q_i$ первым $R$ элементам по детерминированному tie-break ключу `(-rem_i, -w_i, canonical_id ASC)` с последующим умножением на $\text{sign}(S)$:
   - **Сохранение копейки:** $\sum_{i=1}^n \text{alloc}_i(S, \mathbf{w}) \equiv S$ (вызов `div_rounded_i128` в цикле без `MoneyAllocation` запрещён линтом `aifina-ci L02`);
   - **Нулевой вес — нулевая доля:** $w_i = 0 \implies \text{alloc}_i(S, \mathbf{w}) \equiv 0$;
   - **Строгая нечётность (антисимметрия знака при Красном сторно):** $\text{alloc}(-S, \mathbf{w}) \equiv -\text{alloc}(S, \mathbf{w})$ с точностью до `0` копеек.
4. **Универсальный закон кумулятивной цели (`CumulativeTargetPoster<K>` в `crates/aifina-core`, `Idea #3`):** для любого накопительного контура с ключом состояния $K$ (ОНА/ОНО ПБУ 18/02, решётка КУДиР УСН 15%, выручка и резерв убытка ПБУ 2/2008, агентская комиссия MoR `RegHub`, 5-ступенчатый НДФЛ и транши взносов МСП) проводка шага $t$ вычисляется **не** округлением локального приращения, а как разность между округлённой целевой функцией полного кумулятивного состояния $S_t$ и уже отражённым сальдо леджера:
   $$\Delta_t(K) = \text{Target}(S_t) - \sum_{\tau=1}^{t-1} \Delta_\tau(K) \implies \sum_{\tau=1}^{T} \Delta_\tau(K) \equiv \text{Target}(S_T)$$
   Это тождественно уничтожает накопление ошибок «дельта-от-дельты» при любом числе частичных оплат, ретро-скидок, возвратов и перезапусков закрытия месяца.

---

## 2. Каталог инвариантов Главной книги, закрытия периода и ПБУ 18/02

### 2.1 Сводная матрица инвариантов ядра учёта (`ADR-018..020`, `ADR-022..024`, `OPUS-Z1..Z2`)

| Код | Наименование инварианта | Формальный математический предикат | Точка принудительного контроля (DB + Rust) |
|---|---|---|---|
| **`I1a`** | Видимостно-независимый баланс балансовых счетов (`01..99` + `000.IC_TRANSIT`) и явных пар корреспонденции | $\forall (e, b) \in \text{Entry} \times \{\text{RSBU}, \text{MGMT}, \text{MGMT\_ELIM}\}$: $\sum_{l \in \text{Dr}(e,b), \text{bal}} l.\text{base\_minor} \equiv \sum_{l \in \text{Cr}(e,b), \text{bal}} l.\text{base\_minor} \equiv \sum_{p \in \text{Pairs}(e,b), \text{bal}} p.\text{base\_minor}$; внутри $e$ все строки имеют единый флаг `is_sensitive_entry` (`ERR_SENSITIVE_ASYMMETRY`) | Триггер `axioma_ledger_guard` (`SECURITY DEFINER SET search_path = pg_catalog`, парный `FOR ALL` RLS) + `fin_journal_corr_pair` + SQLite `fin_entry_seal` |
| **`I1b`** | Изолированный баланс забалансовых счетов (`001..011` + `000.OB`) | $\forall (e, b)$: $\sum_{l \in \text{Dr}(e,b), \text{off}} l.\text{base\_minor} \equiv \sum_{l \in \text{Cr}(e,b), \text{off}} l.\text{base\_minor}$; запрет корреспонденции `balance ↔ off_balance` в `fin_journal_corr_pair` | Односторонний забаланс идёт строго в паре со счётом-мостом `000.OB`; проверяется `axioma_ledger_guard` независимо от `axioma.read_sensitive` |
| **`I2`** | `100% Append-Only` WORM-иммутабельность и многомерный замок периодов | $\forall t_2 > t_1$: $\text{Rows}_{t_1}(T) \subseteq \text{Rows}_{t_2}(T)$ (`BEFORE UPDATE/DELETE/TRUNCATE`); запись в период $p = \text{substr}(\text{occurred\_on}, 1, 7)$ требует `fin_period_lock.state = 'OPEN'` (и `tax_period_lock.state = 'OPEN'` для налоговых регистров) под `SELECT ... FOR SHARE`; `BFO_APPROVED_SEALED` и `CAMERAL_CLOSED_SEALED` необратимы | `REVOKE UPDATE, DELETE, TRUNCATE FROM axioma_app`, триггер `ERR_WORM_IMMUTABLE`, `FOR SHARE` под `axioma_ledger_guard` (`axg_guard_scope FOR ALL`!), `DualControl` токен на `HARD_CLOSED -> SOFT_CLOSED` |
| **`I3`** | Единственность полного сторно и `O(1)` потолок частичных Красных сторно (`fin_storno_ceiling`) | (а) $|\{s \mid s.\text{reversal\_of\_id} = e.\text{id} \land s.\text{storno\_scope} = \text{'full'}\}| \le 1$; (б) $\forall l_0, \forall q \in \{\text{amount}, \text{base}, \text{nu}, \text{qty}\}$: $\sum_{s.\text{storno\_of}=l_0} |s.q| \le |l_0.q|$; (в) при `is_red_storno`: `st.side == orig.side`, совпадение `account_version_id`, `currency_code`, `dimension_set_id`, `is_sensitive_entry`, знаки $\le 0$; при `counter_entry`: `st.side != orig.side`, знаки $\ge 0$ | Частичный индекс `fin_entry_full_storno_once_uq` (`WHERE storno_scope = 'full'`), строковая блокировка `fin_storno_ceiling` (`FOR NO KEY UPDATE` под `axioma_ledger_guard`, безопасная при `REPEATABLE READ`) и срез `[valid_from, valid_to)` |
| **`INV-FIN-03`** | Копеечный мост сверки `MGMT P&L ↔ RSBU P&L` по **10 кодам** `recon_bridge_code` | $\Delta\text{PnL}(g) = \text{PnL}_{\text{MGMT}}(g) - \text{PnL}_{\text{RSBU}}(g) \neq 0 \implies g.\text{recon\_bridge\_code} \notin \{\text{IDENTICAL}, \text{VAT\_EXTRACTION\_BRIDGE}, \text{TAX\_NON\_DEDUCTIBLE\_PERM}\}$; ретроспективный пересчёт ПБУ 22/2010 п. 9 маркируется `PRIOR_PERIOD_RESTATEMENT_84` | Синхронный гейт `PostingPipeline` (`ERR_RECON_BRIDGE_VIOLATION`) + `CHECK` 10 кодов в `fin_journal_entry` / `fin_journal_line` |
| **`INV-CLOSE-IDEMP`** | Идемпотентность и конвергентность `MonthCloseDAG` (`Stage 0..11`) | $\text{Close}(S, h) = \text{NOOP}$ при $h = h_{\text{prev}}$; при $h' \neq h_{\text{prev}}$: пакетное `is_red_storno` + `CumulativeTargetPoster` дают $\text{NetEffect} \equiv \text{FreshClose}(S')$; сальдо `25, 26, 90.09, 91.09` после `Stage 7` $\equiv 0$ | Отпечаток `input_fingerprint` в `fin_month_close_run`, сериализация под замком `fin_period_lock` |
| **`INV-PBU18-BAL`** | 3-канальное балансовое тождество ПБУ 18/02 № 121н с `balance_nature` и LR-аллокацией (`OPUS-Z2-08..10`) | (1) Знак ВР в `tax_deferred_item_snap` по `balance_nature`: для `'ASSET'` $\text{TD} = \text{CV}_{\text{BU}} - \text{CV}_{\text{NU}}$, для `'LIABILITY' \| 'CONTRA_ASSET'` $\text{TD} = \text{CV}_{\text{NU}} - \text{CV}_{\text{BU}}$ (резерв `96.01` с $\text{BU} > \text{NU}$ даёт $\text{TD} < 0 \implies$ **ОНА `09`**, а не ОНО `77`!); (2) агрегированный `target_ono / target_ona` распределяется вниз на объекты по Хамильтону (`MoneyAllocation`); (3) допуск тождества п. 20 ПБУ 18/02 на `Stage 9`: $\left| \text{round}((\text{EBT}_{\text{BU}} + \text{PermDiff}_{\text{explicit}}) \cdot r) - (\text{Tax}_{68.04.\text{fed}} + \text{Tax}_{68.04.\text{reg}} + \Delta\text{ONO}_{99} - \Delta\text{ONA}_{99}) \right| \le \lceil k / 2 \rceil$ коп. ($k$ — число независимых округлений бюджетов и категорий) | `CHECK` формулы `closing_td_minor` по `balance_nature` в `tax_deferred_item_snap`, 9 кодов `tax_diff_code` (вкл. `PERM_ART251_INCOME_EXEMPT_NEG`, `STRUCT_VAT_EXTRACTION`, `TEMP_LOSS_283`, `RATE_CHANGE_REMEASURE`), `fin_month_close_run.pbu18_identity_residual_minor` |
| **`INV-VAT-170-5PCT`** | Барьер 5% раздельного учёта входного НДС (п. 4 ст. 170 НК РФ, `OPUS-Z2-15`) | $\text{exempt\_expense\_ratio\_ppm} \le 50\,000 \implies \text{barrier\_5pct\_applied} = \text{TRUE} \land \text{vat\_included\_in\_cost\_minor} = 0$ (`100%` `19.04` к вычету); при $> 50\,000$ общехозяйственный НДС делится между `68.02` и `20/26/44` через `MoneyAllocation` | Таблица `tax_vat_170_proportion_snap` с `CHECK (NOT barrier_5pct_applied OR vat_included_in_cost_minor = 0)` |

### 2.2 Исполняемые SQL и Rust предикаты контура Главной книги (`crates/aifina-ledger`)

```sql
-- 1. Триггер двойного баланса I1a + I1b, явных корреспонденций и O(1) потолка сторно I3 под axioma_ledger_guard (PG 19)
CREATE OR REPLACE FUNCTION axioma.fin_enforce_entry_invariants()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
  v_bal_dr NUMERIC := 0; v_bal_cr NUMERIC := 0;
  v_off_dr NUMERIC := 0; v_off_cr NUMERIC := 0;
  v_sens_true INT := 0;  v_sens_false INT := 0;
  v_bad_synth INT := 0;  v_corr_mismatch INT := 0;
  r_st RECORD;
  v_ceil public.fin_storno_ceiling%ROWTYPE;
BEGIN
  -- Агрегация выполняется под axioma_ledger_guard (видит все строки org_id независимо от axioma.read_sensitive!)
  SELECT
    COALESCE(SUM(CASE WHEN av.account_class = 'balance' AND jl.side = 'debit'  THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'balance' AND jl.side = 'credit' THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'off_balance' AND jl.side = 'debit'  THEN jl.base_amount_minor ELSE 0 END), 0),
    COALESCE(SUM(CASE WHEN av.account_class = 'off_balance' AND jl.side = 'credit' THEN jl.base_amount_minor ELSE 0 END), 0),
    COUNT(*) FILTER (WHERE jl.is_sensitive_entry = TRUE),
    COUNT(*) FILTER (WHERE jl.is_sensitive_entry = FALSE),
    COUNT(*) FILTER (
      WHERE av.is_postable = FALSE
         OR NEW.occurred_on < av.valid_from
         OR (av.valid_to IS NOT NULL AND NEW.occurred_on >= av.valid_to)
    )
  INTO v_bal_dr, v_bal_cr, v_off_dr, v_off_cr, v_sens_true, v_sens_false, v_bad_synth
  FROM public.fin_journal_line jl
  JOIN public.fin_account_version av ON av.org_id = jl.org_id AND av.id = jl.account_version_id
  WHERE jl.org_id = NEW.org_id AND jl.entry_id = NEW.id;

  IF v_sens_true > 0 AND v_sens_false > 0 THEN
    RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY: entry=% mixes sensitive and public lines', NEW.id;
  END IF;
  IF v_bad_synth > 0 THEN
    RAISE EXCEPTION 'SYNTHETIC_OR_EXPIRED_ACCOUNT_POSTING: entry=%', NEW.id;
  END IF;
  IF v_bal_dr <> v_bal_cr THEN
    RAISE EXCEPTION 'I1a_BALANCE_MISMATCH: dr=% cr=% entry=%', v_bal_dr, v_bal_cr, NEW.id;
  END IF;
  IF v_off_dr <> v_off_cr THEN
    RAISE EXCEPTION 'I1b_OFFBALANCE_MISMATCH: dr=% cr=% entry=%', v_off_dr, v_off_cr, NEW.id;
  END IF;

  -- Сверка сохранения сумм в явной таблице корреспонденций fin_journal_corr_pair
  SELECT COUNT(*) INTO v_corr_mismatch
  FROM public.fin_journal_line jl
  WHERE jl.org_id = NEW.org_id AND jl.entry_id = NEW.id
    AND jl.base_amount_minor <> (
      SELECT COALESCE(SUM(cp.base_amount_minor), 0)
      FROM public.fin_journal_corr_pair cp
      WHERE cp.org_id = jl.org_id AND cp.entry_id = jl.entry_id
        AND ((jl.side = 'debit' AND cp.debit_line_id = jl.id) OR (jl.side = 'credit' AND cp.credit_line_id = jl.id))
    );
  IF v_corr_mismatch > 0 THEN
    RAISE EXCEPTION 'ERR_CORR_PAIR_MISMATCH: entry=%', NEW.id;
  END IF;

  -- O(1) потолок сторно I3 через строковую блокировку fin_storno_ceiling (защита от write-skew при REPEATABLE READ)
  FOR r_st IN
    SELECT st.*, orig.amount_minor AS o_amt, orig.base_amount_minor AS o_base,
           orig.nu_amount_minor AS o_nu, orig.qty_micro AS o_qty,
           orig.side AS o_side, orig.account_version_id AS o_acc,
           orig.currency_code AS o_curr, orig.dimension_set_id AS o_dim,
           orig.is_sensitive_entry AS o_sens
    FROM public.fin_journal_line st
    JOIN public.fin_journal_line orig ON orig.org_id = st.org_id AND orig.id = st.storno_of_line_id
    WHERE st.org_id = NEW.org_id AND st.entry_id = NEW.id
    ORDER BY st.storno_of_line_id COLLATE "C"
  LOOP
    IF r_st.account_version_id <> r_st.o_acc OR r_st.currency_code <> r_st.o_curr
       OR r_st.dimension_set_id IS DISTINCT FROM r_st.o_dim
       OR r_st.is_sensitive_entry <> r_st.o_sens
       OR (r_st.is_red_storno AND r_st.side <> r_st.o_side)
       OR (NOT r_st.is_red_storno AND r_st.side = r_st.o_side) THEN
      RAISE EXCEPTION 'I3_STORNO_IDENTITY_MISMATCH: line=%', r_st.id;
    END IF;

    INSERT INTO public.fin_storno_ceiling (
      org_id, orig_line_id, is_sandbox, orig_abs_amount_minor, orig_abs_base_minor,
      orig_abs_nu_minor, orig_abs_qty_micro, cum_storno_abs_amount_minor,
      cum_storno_abs_base_minor, cum_storno_abs_nu_minor, cum_storno_abs_qty_micro
    ) VALUES (
      r_st.org_id, r_st.storno_of_line_id, NEW.is_sandbox,
      ABS(r_st.o_amt), ABS(r_st.o_base), ABS(r_st.o_nu), ABS(COALESCE(r_st.o_qty, 0)),
      ABS(r_st.amount_minor), ABS(r_st.base_amount_minor), ABS(r_st.nu_amount_minor), ABS(COALESCE(r_st.qty_micro, 0))
    )
    ON CONFLICT (org_id, orig_line_id) DO UPDATE SET
      cum_storno_abs_amount_minor = public.fin_storno_ceiling.cum_storno_abs_amount_minor + EXCLUDED.cum_storno_abs_amount_minor,
      cum_storno_abs_base_minor   = public.fin_storno_ceiling.cum_storno_abs_base_minor   + EXCLUDED.cum_storno_abs_base_minor,
      cum_storno_abs_nu_minor     = public.fin_storno_ceiling.cum_storno_abs_nu_minor     + EXCLUDED.cum_storno_abs_nu_minor,
      cum_storno_abs_qty_micro    = public.fin_storno_ceiling.cum_storno_abs_qty_micro    + EXCLUDED.cum_storno_abs_qty_micro
    RETURNING * INTO v_ceil;

    IF v_ceil.cum_storno_abs_amount_minor > v_ceil.orig_abs_amount_minor
       OR v_ceil.cum_storno_abs_base_minor > v_ceil.orig_abs_base_minor
       OR v_ceil.cum_storno_abs_nu_minor > v_ceil.orig_abs_nu_minor
       OR v_ceil.cum_storno_abs_qty_micro > v_ceil.orig_abs_qty_micro THEN
      RAISE EXCEPTION 'I3_STORNO_OVERFLOW: orig_line=%', r_st.storno_of_line_id;
    END IF;
  END LOOP;
  RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fin_enforce_entry_invariants() OWNER TO axioma_ledger_guard;
```

```rust
// crates/aifina-ledger/src/invariants.rs  (#![forbid(unsafe_code)])
use aifina_core::{div_rounded_i128, RationalRate, RoundingMode};

/// Проверка инварианта INV-FIN-03 (10 кодов моста сверки P&L MGMT <-> RSBU, вкл. ПБУ 22/2010 сч. 84).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconBridgeCode {
    Identical,
    VatExtractionBridge,
    TimingAccrualDiff,
    ValuationPolicyDiff,
    ScopeMgmtOnly,
    TaxNonDeductiblePerm,
    CurrentProfitTax,
    TaxTemporaryDiff,
    IntercompanyElimination,
    PriorPeriodRestatement84,
}

pub fn assert_recon_bridge_invariant(
    mgmt_pnl_minor: i128,
    rsbu_pre_tax_pnl_minor: i128,
    bridge_code: ReconBridgeCode,
) -> Result<(), String> {
    let delta = mgmt_pnl_minor - rsbu_pre_tax_pnl_minor;
    let requires_zero_pre_tax_delta = matches!(
        bridge_code,
        ReconBridgeCode::Identical
            | ReconBridgeCode::VatExtractionBridge
            | ReconBridgeCode::TaxNonDeductiblePerm
    );
    if requires_zero_pre_tax_delta && delta != 0 {
        return Err(format!(
            "ERR_RECON_BRIDGE_VIOLATION: bridge={bridge_code:?} requires pre-tax delta=0, got {delta}"
        ));
    }
    Ok(())
}

/// Природа балансовой статьи в ПБУ 18/02 № 121н (OPUS-Z2-08):
/// для обязательств (96.01, 76.07) и контрактивов BU > NU порождает ВВР (TD < 0 -> ОНА 09), а НЕ ОНО 77!
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredBalanceNature {
    Asset,
    Liability,
    ContraAsset,
}

pub fn compute_signed_temporary_diff_minor(
    nature: DeferredBalanceNature,
    carrying_bu_minor: i128,
    carrying_nu_minor: i128,
) -> i128 {
    match nature {
        DeferredBalanceNature::Asset => carrying_bu_minor - carrying_nu_minor,
        DeferredBalanceNature::Liability | DeferredBalanceNature::ContraAsset => {
            carrying_nu_minor - carrying_bu_minor
        }
    }
}

/// Нетавтологическая проверка контрольного тождества п. 20 ПБУ 18/02 (INV-PBU18-BAL, OPUS-Z2-08..10):
/// 1) Perm_Diff собирается строго по явно размеченным строкам PERM_* (вкл. знаковый PERM_ART251_INCOME_EXEMPT_NEG;
///    структурные проводки НДС 'STRUCT_VAT_EXTRACTION' на 90.03 исключены из неразмеченных разниц).
/// 2) Целевое сальдо ОНО/ОНА считается сначала агрегированно по категории/ставке и распределяется вниз
///    на пообъектный снапшот tax_deferred_item_snap методом Хамильтона (MoneyAllocation).
/// 3) Остаточный допуск сверки Stage 9 ограничен величиной <= ceil(k / 2), где k — число независимых
///    нормативных округлений (ФБ 8% + РБ 17% + категории 09/77).
#[allow(clippy::too_many_arguments)]
pub fn assert_non_tautological_pbu18_identity(
    ebt_bu_minor: i128,
    explicit_perm_diff_minor: i128,
    unclassified_bu_nu_pnl_lines_count: usize,
    item_snap_closing_td_sum_minor: i128,
    category_balance_td_minor: i128,
    current_tax_6804_fed_minor: i128,
    current_tax_6804_reg_minor: i128,
    delta_ono_pnl99_minor: i128,
    delta_ona_pnl99_minor: i128,
    profit_tax_rate: RationalRate, // напр. RationalRate::new(25, 100) из packs/ru
    independent_rounded_components_count: i128, // k >= 2 (ФБ + РБ + категории ОНА/ОНО)
) -> Result<(), String> {
    if unclassified_bu_nu_pnl_lines_count > 0 {
        return Err(format!(
            "ERR_UNCLASSIFIED_BU_NU_DIFF: {unclassified_bu_nu_pnl_lines_count} P&L lines lack tax_diff_code"
        ));
    }
    if item_snap_closing_td_sum_minor != category_balance_td_minor {
        return Err(format!(
            "ERR_PBU18_ITEM_SNAP_MISMATCH: items={item_snap_closing_td_sum_minor} != balance={category_balance_td_minor}"
        ));
    }
    let expected_tax_expense = div_rounded_i128(
        (ebt_bu_minor + explicit_perm_diff_minor) * i128::from(profit_tax_rate.num),
        i128::from(profit_tax_rate.den),
        RoundingMode::HalfUp, // явный RoundingMode (без Default!)
    )?;
    let actual_tax_expense = current_tax_6804_fed_minor
        + current_tax_6804_reg_minor
        + delta_ono_pnl99_minor
        - delta_ona_pnl99_minor;
    let max_residual_minor = (independent_rounded_components_count + 1) / 2; // ceil(k / 2)
    if (expected_tax_expense - actual_tax_expense).abs() > max_residual_minor {
        return Err(format!(
            "ERR_PBU18_IDENTITY_BROKEN: expected={expected_tax_expense} actual={actual_tax_expense} max_residual={max_residual_minor}"
        ));
    }
    Ok(())
}
```

---

## 3. Инварианты субкниг, склада `FIFO/AVCO`, КУДиР УСН 15%, селлеров, стройки, ВГО и миграции 1С

### 3.1 Сводная матрица доменных инвариантов (`ADR-021`, `ADR-026`, `ADR-041..046`, `ADR-056`, `OPUS-Z2..Z8`)

| Код | Контур | Точная математическая формула и граничное условие | Защищаемый дефект 1С / конкурентов |
|---|---|---|---|
| **`INV-SETTLE-ZERO`** | Расчёты `60/62`, N-арный клиринг и НДС с авансов `76.АВ`/`76.ВА` | (1) 4-компонентное закрытие `fin_open_item`: `status = 'CLOSED'` $\iff$ `open_tx_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND open_vat_minor = 0`; (2) N-арный `fin_settlement_batch` + `fin_settlement_leg` поддерживает кредит-ноты (`AR_CREDIT_MEMO`/`AP_DEBIT_MEMO`), кросс-валюту и тройственные взаимозачёты при изоляции принципала (`agency_principal_party_id`); (3) запрет сторно до явного `UNALLOCATION`; дата рекласса `max(d_adv, d_ship, period_open_floor)` | Зависшие курсовые разницы НУ (363-ФЗ) на закрытом валютном инвойсе, схлопывание чужих денег принципала на `76.09` и 1–3 коп. на `76.АВ` |
| **`ZQC-01` & `INV-SHORT-COVER`** | Склад `FIFO / AVCO`, пост-фактум ТЗР и дефициты `41.01` vs `45.01` | (1) $\forall \text{lot}$: $\text{remaining\_qty\_micro} = 0 \iff \text{remaining\_cost\_minor} = 0$; (2) запоздалая ТЗР/УКД (`inv_cost_adjustment`) распределяется Хамильтоном пропорционально между остатком на `41` и уже списанной себестоимостью `90.02`; (3) `inv_short_position_cover` закрывает дефицит строго внутри контура хранения (`OWN_WAREHOUSE_41` vs `IN_TRANSIT_45_FBO`, запрет кросс-складского перемешивания) | «Вечная копейка» на `41.01`, искажение валовой прибыли при поступлении таможенной/транспортной накладной после продажи товара и пересорт FBO |
| **`DAG-02`** | Родословная партий `inv_lot_lineage` и BOM-комплекты | Граф $(V = \text{inv\_cost\_lot}, E = \text{inv\_lot\_lineage})$ строго ацикличен: $\forall (u \to v) \in E$: $u.\text{lot\_seq} < v.\text{lot\_seq}$; при сборке/разборке комплекта сумма долей $\sum w_i^{\text{nano}} \equiv 10^9$ и распределение стоимости идёт через `MoneyAllocation` | Бесконечные циклы СЛАУ РАУЗ при встречных перемещениях `41.01 ↔ 45.01 FBO` и возвратах покупателей |
| **`USN-MON-04`** | Событийная решётка КУДиР УСН 15% (`tax_usn_lot_event` -> `tax_usn_kudir_lot_lattice`) | Накопленное состояние партии $(C_{\text{eff}}, V_{\text{eff}}, Q_{\text{eff}}, P_k, S_k, V_{\text{cap}})$ редуцируется из журнала событий (`LOT_CREATED`, `SUPPLIER_PAID`, `GOODS_SOLD`, `BUYER_RETURN`, `SUPPLIER_RETURN_346_17_2`, `WRITEOFF_LOSS`, `LOT_VAT_REGIME_CUT`); доля признания $\rho = \min(1, P_k / G_{\text{eff}}, S_k / Q_{\text{eff}})$; $R_{\text{net}} = \text{round}(C_{\text{eff}} \cdot \rho)$, $R_{\text{vat}} = \min(V_{\text{cap}}, \text{round}(V_{\text{eff}} \cdot \rho))$; в КУДиР постится дельта `CumulativeTargetPoster` (при `BUYER_RETURN` эмитируется точная отрицательная корректировка!) | Зависимость КУДиР от порядка выписки и накладной, поломка при ретро-скидке поставщика, двойной вычет НДС при переходе на УСН `22%` (`vat_cap_minor`) |
| **`MKT-TAX-03` & `IDEMP-08`** | Селлеры WB / Ozon / Я.Маркет и 2 трека ЕАЭС | (1) `TaxIncome_USN` = брутто-продажи покупателям + отрицательное ВВ ВБ (КВО `26`, пп. 2 п. 1 ст. 162 НК) + акт премии Ozon; (2) `CHARGEBACK` и `CARRY_FORWARD` + период зачёта `mkt_reward_netting_period` сводят `reconciliation_delta_minor === 0`; (3) ЕАЭС разделён на трек КНП `1151088` (выкуп МП) и трек статформы ФТС (прямой FBS) | Занижение налога на удержания МП, разрыв `76.09` на отрицательном балансе недели и пропуск статформы ФТС при отгрузке в Казахстан/Беларусь |
| **`INV-PBU2-CON` & `INV-VGO-URP` & `INV-MOR-CUM`** | Стройка ПБУ 2/2008, Холдинг ВГО и `RegHub` MoR (`OPUS-Z4-15..16, Z8-01..10`) | (1) ПБУ 2/2008 (`con_contract`): при `expected_total_cost_minor > contract_net_minor` **100% ожидаемого убытка** немедленно начисляется в `loss_provision_minor` (`91.02 / 96.СМР`, п. 22); позиции `46.02` и `62.02` ведутся развёрнуто по каждому договору; `con_m15_transfer` (`003`) исключён из выручки и НДС; (2) ВГО (`grp_lot_group_cost`): `urp_eliminated + group_nrv_writedown <= standalone_markup + group_nrv_shortfall` (кап чистой стоимости реализации ФСБУ 5 без двойной уценки!) + валютный транзит `000.IC_TRANSIT`; (3) `reghub_payout_ledger`: комиссия площадки начисляется через `CumulativeTargetPoster` с учётом отрицательного баланса вендора и LIFO УКД 5.02 | Завышение прибыли по заведомо убыточному СМР-контракту, двойное списание маржи и уценки ФСБУ 5 в консолидации и копеечный дрейф комиссии маркетплейса плагинов |
| **`INV-MIG-3`** | 3-Gate сходимость миграции начальных остатков из 1С | (**Gate 1**) $\text{Bal}(000.\text{balancing}) \equiv 0 \land \text{Bal}(000.\text{unmapped}) \equiv 0$; (**Gate 2**) $\sum \text{Active}_{\text{FSBU4}} \equiv \sum \text{Passive}_{\text{FSBU4}}$; (**Gate 3**) $\forall k \in \{50/51, 60, 62, 10/41/45, 01/02, 70, 68/69\}$: $\text{Subledger}_k \equiv \text{GL}_k$ (`0` коп.) + **`0` сырых ПДн в `imp_batch`/`imp_row`** (кадры 1С идут напрямую в `pii_vault_*`) | Запуск учёта с ненулевым счётом `000`, разрывом партий со счётом `41` или оседанием открытых ФИО/СНИЛС в staging-таблицах |

### 3.2 Эталонный предикат событийной `i128`-решётки УСН 15% с `vat_cap_minor` и `CumulativeTargetPoster` (`USN-MON-04`, `packs/ru/wasm`)

```rust
// packs/ru/wasm/src/usn_kudir_lattice.rs  (#![forbid(unsafe_code)])
use aifina_core::{div_rounded_i128, RoundingMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsnGoodsLatticeDelta {
    pub target_net_minor: i64,
    pub target_vat_minor: i64,
    pub delta_net_minor: i64,
    pub delta_vat_minor: i64,
}

/// Вычисление целевого накопленного расхода по партии УСН 15% с поддержкой возвратов покупателей,
/// ретро-скидок, недостач и потолка vat_cap_minor при смене режима НДС (LOT_VAT_REGIME_CUT, OPUS-Z3-03..04).
#[allow(clippy::too_many_arguments)]
pub fn eval_usn_goods_lattice_delta(
    effective_qty_micro: i128,
    effective_cost_net_minor: i128,
    effective_input_vat_minor: i128,
    paid_cumulative_minor: i128,
    net_sold_micro: i128,
    vat_cap_minor: Option<i128>, // задаётся при переходе на УСН 22% / ОСНО (заморозка вычета входного НДС в КУДиР)
    prev_recognized_net_minor: i128,
    prev_recognized_vat_minor: i128,
) -> Result<UsnGoodsLatticeDelta, String> {
    let gross_effective_minor = effective_cost_net_minor + effective_input_vat_minor;
    if effective_qty_micro <= 0 || gross_effective_minor <= 0 {
        return Ok(UsnGoodsLatticeDelta {
            target_net_minor: 0,
            target_vat_minor: 0,
            delta_net_minor: i64::try_from(-prev_recognized_net_minor).map_err(|e| e.to_string())?,
            delta_vat_minor: i64::try_from(-prev_recognized_vat_minor).map_err(|e| e.to_string())?,
        });
    }

    let clamped_paid = paid_cumulative_minor.clamp(0, gross_effective_minor);
    let clamped_sold = net_sold_micro.clamp(0, effective_qty_micro);

    let (target_net, mut target_vat) =
        if clamped_paid == gross_effective_minor && clamped_sold == effective_qty_micro {
            (effective_cost_net_minor, effective_input_vat_minor)
        } else if clamped_paid * effective_qty_micro <= gross_effective_minor * clamped_sold {
            (
                div_rounded_i128(
                    effective_cost_net_minor * clamped_paid,
                    gross_effective_minor,
                    RoundingMode::HalfUp,
                )?,
                div_rounded_i128(
                    effective_input_vat_minor * clamped_paid,
                    gross_effective_minor,
                    RoundingMode::HalfUp,
                )?,
            )
        } else {
            (
                div_rounded_i128(
                    effective_cost_net_minor * clamped_sold,
                    effective_qty_micro,
                    RoundingMode::HalfUp,
                )?,
                div_rounded_i128(
                    effective_input_vat_minor * clamped_sold,
                    effective_qty_micro,
                    RoundingMode::HalfUp,
                )?,
            )
        };

    if let Some(cap) = vat_cap_minor {
        if target_vat > cap {
            target_vat = cap;
        }
    }

    // Закон CumulativeTargetPoster: при возврате покупателя (clamped_sold падает) delta строго отрицательна!
    Ok(UsnGoodsLatticeDelta {
        target_net_minor: i64::try_from(target_net).map_err(|e| e.to_string())?,
        target_vat_minor: i64::try_from(target_vat).map_err(|e| e.to_string())?,
        delta_net_minor: i64::try_from(target_net - prev_recognized_net_minor)
            .map_err(|e| e.to_string())?,
        delta_vat_minor: i64::try_from(target_vat - prev_recognized_vat_minor)
            .map_err(|e| e.to_string())?,
    })
}
```

---

## 4. Инварианты аналитики, 152-ФЗ, AI-безопасности, биллинга и `RuntimeAuthority`

### 4.1 Аналитика СКД 2.0, бездырочный `rpt_rollup_watermark` и защита зарплатной тайны (`ADR-013`, `ADR-051`, `ADR-052`, `OPUS-Z4-14, Z8-17`)

- **`INV-SEM-1` (Единственность `SemanticQuery` и MVCC-безопасный `Lambda Tail Merge`):** все отчёты, дашборды, декларативные маппинги БФО/ФНС и аналитические MCP-тулы читают данные исключительно через `SemanticQuery`. Инкрементальная материализация `rpt_rollup_*` ведёт вотермарку в `rpt_rollup_watermark` по нижней границе активных транзакций `pg_snapshot_xmin(pg_current_snapshot())` (под адвайзори-замком роллапа в PG 19 / `BEGIN IMMEDIATE` в SQLite), исключая потерю строк при внеочередном коммите параллельных пишущих транзакций:
  $$\text{Rollup}(\text{committed\_tx} < \text{xmin\_hwm}) + \text{RawTail}(\text{committed\_tx} \ge \text{xmin\_hwm}) \equiv \text{DirectAggregate}(\text{fin\_journal\_line})$$
- **`INV-SEM-2` (Запрет тихого усечения, `k >= 3` + правило доминирования `<= 50%` и sticky-маршрутизация):**
  1. На глобальных финансовых итогах и вызовах MCP действует политика `reject_on_partial`: при отсутствии доступа к чувствительному контуру возвращается `SemanticReject('ERR_SCOPE_PARTIAL_RESTRICTED')`.
  2. В рабочих отчётах режим `sealed_contour_partial` применяет **Sealed Contour Projection (`SCP`)**: обе корреспондирующие ноги чувствительной проводки скрываются с выводом бейджа `scope: partial` и балансирующей строки `__SEALED__` ($\sum \text{Dr} \equiv \sum \text{Cr}$). Срез ФОТ `(dept_id, cost_account)` раскрывается без укрупнения только если число физических лиц **`k >= 3` И доля максимального начисления одного лица `<= 50%`** (`2 * max_gross <= sum_gross`), причём укрупнённая маршрутизация фиксируется на весь расчётный месяц (**sticky period routing**), закрывая разностную атаку при приёме/увольнении 3-го сотрудника.
  3. Симметричный RLS-предикат `v_sens_predicate` на `SELECT`, `INSERT` и `UPDATE` запрещает сессии с `axioma.read_sensitive = 'false'` как читать, так и вслепую инжектировать строки с `is_sensitive = TRUE` или проверять существование секретных `ULID` через `storno_of_line_id`. Любое разрешённое чтение пофамильных регистров фиксирует `authz_read_audit` **до** выдачи строк (`AuditReadObligation`).
- **`INV-PII-ZERO-LEDGER` (`0` байт открытых ПДн и 6-табличный крипто-шреддинг 152-ФЗ, `OPUS-Z1-08..12`):** в `fin_journal_*`, `tax_*`, `sys_audit_record`, `cmd_receipt`, `agt_events` и `imp_*` хранятся только суррогатные `ULID`. В 6-табличном сейфе `pii_vault_*` реестр оснований удержания `pii_vault_retention_hold` поддерживает **открытые сроки `effective_retain_until IS NULL`** (перенос убытка ст. 283 НК `NK283_LOSS_CARRYFORWARD`, эксплуатируемые ОС `FIXED_ASSET_5Y_POST_EXIT`, незавершённые проверки `TAX_AUDIT_ART89_93_HOLD`). Переход субъекта в `CRYPTO_SHREDDED` разрешён триггером только при `0` активных холдов, переводе всех `pii_vault_key` в терминальный статус **`DESTROYED`** (`wrapped_dek = '\x'`), очистке `pii_vault_blind_index` и выпуске WORM-акта РКН № 179 в `pii_vault_destruction_act` (ротация старых версий внешнего `KEK_org_ret_*` удаляет обёртки ключа и в исторических бэкапах).

### 4.2 Семь инвариантов безопасности ИИ и MCP (`INV-ASSIST-1..7`, `ADR-040`, `ADR-062..065`, `OPUS-Z5-11..22`)

| Код | Формальное правило безопасности AI-контура | Механизм принудительного исполнения |
|---|---|---|
| **`INV-ASSIST-1`** | **Абсолютный запрет платежей/УКЭП ИИ (`ai_forbidden`) и токен-граничный `ForbiddenContextArgumentGuard`:** ни один LLM/MCP-клиент не может инициировать списание/подпись или передать контекст тенанта/роли/эпохи в аргументах тула | (1) `authz_ability.ai_forbidden = true` в `PDP`; (2) `ForbiddenContextArgumentGuard` блокирует в `inputSchema` любые имена по границе токенов `(^\|_)(org\|tenant\|actor\|subject\|persona\|rls\|trusted\|impersonat)(_\|$)` + `company_id`, `account_id`, `role_id`, `placement_epoch`, `policy_epoch`; (3) метаданные `x-provenance` (`server_resolved \| optimistic_assertion \| enum_closed \| llm_free`) и кросс-валидация `annotations <-> _meta` |
| **`INV-ASSIST-2`** | **Запрет «голых» чисел от LLM (`ZeroRawNumberValidator`):** языковая модель не имеет права генерировать финансовые/налоговые суммы из собственных весов | `ExplanationAssembler` (`crates/aifina-authz` / `crates/aifina-api`) принимает числа исключительно через типизированные `NumberSlot`, связанные с `SemanticTrace` или `CalculationTrace` |
| **`INV-ASSIST-3`** | **Трёхслойная изоляция от Indirect Prompt Injection (`XPIA`):** недоверенный документ (PDF/XML/выписка) никогда не может расширить план действий или подменить реквизиты контрагента | (1) `UntrustedDocumentSanitizer` + PUA `Spotlighting` (`U+E100..U+E8FF` + CSPRNG `nonce`); (2) заморозка `FrozenPlanBounds` (`writeTools` + `allowedPartyIds`) **до** чтения текста; (3) монотонная метка `session.isTainted = true`, блокирующая мутации `party_party` и счетов |
| **`INV-ASSIST-4`** | **Безгаллюцинационный юридический RAG (`R0SubstringGuard`):** запрет пересказа норм НК РФ/ФСБУ без дословной верификации и темпорального фильтра | Битемпоральный SQL-предикат `valid_from <= :at AND (valid_to IS NULL OR valid_to > :at)` в `KnowKit` + посимвольная проверка `R0.contains(verbatim_quote)` и `rerank_score >= 0.72` (иначе честный `abstain`) |
| **`INV-ASSIST-5`** | **Атомарный двухфазный Co-Commit (`L3`) с каноническим порядком замков и Client Handover fencing:** ни одна мутация от ИИ не минует токен подтверждения, проверку эпохи полномочий партнёра и `lease_token` | В единой ACID-транзакции `TX2` фиксированный порядок блокировок (без дедлоков!): `fin_period_lock FOR SHARE` $\to$ сверка `bound_policy_epoch` и **`bound_engagement_epoch`** (мгновенная инвалидация токенов старой бухфирмы при смене обслуживающего партнёра!) $\to$ лимит `agt_autonomy_grants` $\to$ CAS `agt_confirmation_tokens` $\to$ `CommandBus` (`cmd_receipt` под `lease_token`) |
| **`INV-ASSIST-6`** | **Девять конъюнктивных гейтов автопилота `Tier 3`:** автопроведение типовой операции допускается только при одновременной истинности всех 9 условий и неизменности `issuer_engagement_epoch` | `StandingAuthorization(issuer_engagement_epoch == current)` $\land$ `¬ai_forbidden` $\land$ `streak >= 5` $\land$ `Z_MAD <= 3.0` $\land$ `cos_sim >= 0.88 & < FSBU6_cap` $\land$ `p_cal >= 0.96` $\land$ `int64_sum_exact` $\land$ `period_open & GREEN` $\land$ `¬duplicate` |
| **`INV-ASSIST-7`** | **Саги `ScenarioRunner` с барьером необратимости `pivot_step_idx`:** откат саги никогда не делает физический `DELETE` и никогда не пытается «отменить сторнированием» уже ушедший внешний юридический эффект | Шаги `step < pivot_step_idx` компенсируются в обратном порядке через `Ledger.reverse` (`is_red_storno = true`); после прохождения `pivot_step_idx` (отправка в Банк / ОФД / ТКС) сага переходит исключительно в режим `FORWARD_RECOVERY` / сверки по `idempotency_key` |

### 4.3 Инварианты лицензирования, биллинга и `RuntimeAuthority` (`INV-BILL-1..7` и `INV-AUTH-FENCE-BEFORE-EFFECT`, `OPUS-Z7-03..07`)

| Код | Формальное правило лицензирования, биллинга и авторитета записи | Предикат верификации |
|---|---|---|
| **`INV-BILL-1`** | **Конверт `.axlic` (`AxiomaEntitlementEnvelope v1`) с поаккаунтным `envelopeSeq` и карантином конфликтов:** защита от отката и ветвления конвертов без блокировки соседних организаций | `Ed25519.verify(pubKey, JCS(payload), sig)` $\land$ `envelopeSeq >= account.last_accepted_envelope_seq`; при расхождении дайджеста с тем же `envelopeSeq` выставляется `ENVELOPE_CONFLICT_QUARANTINE` с сохранением чтения |
| **`INV-BILL-2`** | **Суверенитет данных и режим `LEGACY_STATUTORY_COMPLETION` за оплаченные периоды (`paid_through_period`):** окончание подписки не мешает закрыть год и сдать обязательную отчётность за уже оплаченный период! | При `state == EXPIRED` и `doc.posting_period <= paid_through_period` (либо `slot_paid_through_jcs[slot]`) разрешены `MonthCloseDAG`, корректировочные проводки этого периода и генерация/сдача НДС/УСН/РСВ/6-НДФЛ/БФО при запрете новых операций за периоды `> paid_through_period` |
| **`INV-BILL-3`** | **Неотчуждаемость установленного законодательства (`INV-REGC-9`):** окончание подписки Плоскости `B` останавливает скачивание новых `.atcp`, но никогда не отключает уже установленные пакеты | $\forall t > \text{entitlement\_until}$: установленные записи `tax_rule` / `regc_package` остаются активными с маркировкой `exported_stale_pack` |
| **`INV-BILL-4`** | **Толерантная привязка железа `K=3 из N=5` и монотонность часов:** плановая замена до 2 компонентов ПК не сбивает лицензию; открутка системных часов назад перехватывается | $|\{i \in 1..5 \mid \text{HMAC}(s, \text{hw}_i) = \text{lic}_i\}| \ge 3 \land t_{\text{os}} \ge \max(t_{\text{tpm}}, \max(\text{fin\_journal\_entry.posted\_at}), t_{\text{hwm}}) - 300\text{s}$ |
| **`INV-BILL-5`** | **Нормализованный белый список `economicContentSha256` и карантин `FinBridge`:** дайджест инвариантен к обновлению `specRevision` и техническим таймстампам конверта | `economicContentSha256` строится по белому списку экономических полей (`minorUnits` по экспоненте ISO 4217, даты `'YYYY-MM-DD'`, без `specRevision`/`occurredAt`/`cursorSeq`); конфликт паркуется в `finbridge_quarantine`, блокируя `Hard Close` |
| **`INV-BILL-6`** | **Копеечная сверка счёта `62` между `Billium` и `AiFina` (`Δ === 0`):** ежедневное и предзакрытийное равенство открытой ДЗ и незачтённых авансов на едином `cursor_seq` | $\Delta_{62.01} = \text{BilliumOpenAR} - (\text{SaldoDr}_{62.01} - \text{NetFxReval}_{62.01}) \equiv 0 \;\land\; \Delta_{62.02} = \text{BilliumUnappliedCash} - \text{SaldoCr}_{62.02} \equiv 0$ |
| **`INV-BILL-7`** | **Безутечный 2-раундовый биллинг токенов `ControLLM`:** скользящее резервирование на 2 раунда (`reserve_v2 -> capture_v2 + release_v2`) без зависших резервов при обрыве сети | После прогона `AssistantRecoveryReconciler`: $\sum \text{Captured} \le \sum \text{Reserved} \land \text{OpenOrphanHolds}(t > \text{TTL}) \equiv 0$ |
| **`INV-AUTH-FENCE-BEFORE-EFFECT`** | **Внешний анкер `RuntimeAuthority` (`placement_epoch` + `effect_lease_epoch` + `high_water_doc_number_jcs`):** защита от PITR Split-Brain, дублей списаний и коллизий номеров ЮЗЭДО | Перед запуском воркеров `DurableJobStorage` и выдачей внешних номеров СФ/УПД: сверка `placement_epoch`, `db_writer_epoch` и `high_water_doc_number_jcs` с `cp_runtime_authority_ledger` / `seal.jcs`; при расхождении — мгновенный `FENCED_RECONCILIATION_MODE` |

---

## 5. Архитектура `StatefulPropertyTest` (Rust `proptest`) и детерминированного симулятора `VOPR`

### 5.1 Конвейер алгебраической и симуляционной верификации (`ADR-071`)

```mermaid
flowchart TB
    SEED["Фиксируемый PRNG Seed (CI reproducible + Nightly random)"]
    GEN["Генератор команд Rust proptest (Post, RedStorno, N-ary Settle, FxReval, UsnLotEvent, SupersedeAtcp, MonthClose)"]
    CLOCK["Детерминированное окружение: FixedClock + FixedPrefixedUlidGenerator + In-Memory Fault/Reorder Bus"]
    EXEC_ON["Онлайн-исполнение трассы (500..1 000 шагов x 10 000 прогонов VOPR)"]
    INV_TICK["Проверка инвариантов после КАЖДОГО тика: I1a, I1b, I3, INV-FIN-03, INV-PBU18-BAL, INV-SETTLE-ZERO, ZQC-01, USN-MON-04"]
    REBUILD["Полная пересборка с генезиса: rebuild_from_genesis(fin_journal_entry + event_logs)"]
    META{"Побайтовое совпадение: online_projection === rebuild_from_genesis И rpt_rollup + tail === raw_lines?"}
    SHRINK["Авто-shrinking proptest до минимального контрпримера (3..7 команд)"]

    SEED --> GEN --> CLOCK --> EXEC_ON --> INV_TICK --> REBUILD --> META
    META -->|"Нет (расхождение >= 1 коп. или хеша)"| SHRINK
    META -->|"Да (100% паритет)"| PASS["PASS: Закон сходимости доказан"]
```

### 5.2 Спецификация раннера `VOPR` и `StatefulPropertyTest`

1. **Пространство состояний и команд (`crates/aifina-ci` + `crates/*/tests/property/` + `tools/vopr_sim/` на Rust):**
   - Генератор `AccountingCommandStrategy` на базе Rust **`proptest`** порождает валидные и граничные команды над пулом из `3` книг (`RSBU`, `MGMT`, `MGMT_ELIM`), `5` валют (`RUB`, `USD`, `CNY`, `JPY` scale `0`, `KWD` scale `3`), переходящих дат `2025-12-20 .. 2027-01-15`, N-арных зачётов (`fin_settlement_batch`), частичных Красных сторно (`storno_scope = 'partial'`), ретро-скидок и возвратов УСН 15% (`tax_usn_lot_event`), переоценок обязательств `96.01`/`76.07` (`balance_nature = 'LIABILITY'`), каскадных ТЗР (`inv_cost_adjustment`) и перезапусков `MonthCloseDAG`.
   - На каждом PR исполняется **`1 000` последовательностей по `200` команд** (`Fast Property Lane`, `< 45 с`), а квалификационный релизный контур `VOPR` прогоняет **`10 000` случайных последовательностей по `500` конкурирующих операций** с инжекцией переупорядочивания коммитов (проверка `rpt_rollup_watermark`), `SQLITE_BUSY` и обрывов `SAVEPOINT`.
2. **Четыре проверяемых метаморфических закона после каждой трассы $L = [c_1, \dots, c_N]$:**
   - **Закон генезиса проекций:** `BLAKE3(canonical_snapshot(online_state)) == BLAKE3(canonical_snapshot(ProjectionBuilder::rebuild_from_genesis(journal_log)))` по `BalanceProjection`, `rpt_rollup_*` (`+ watermark tail`), `tax_threshold_state` / `tax_payer_state`, `fin_open_item`, `inv_cost_lot` и `tax_usn_kudir_lot_lattice`.
   - **Групповой закон обратимости сторно:** для любого документа $d$ последовательность $[c_1, \dots, c_k, \text{post}(d), \text{reverse}_{\text{red}}(d)]$ оставляет чистые обороты ОСВ, открытые позиции `60/62`, остатки `76.АВ`, слои `FIFO` и налоговые базы **тождественно равными** состоянию после $[c_1, \dots, c_k]$.
   - **Закон идемпотентности `CumulativeTargetPoster`:** произвольное дробление трассы начисления (100 микро-траншей против 1 итогового расчёта) даёт **бит-в-бит идентичную** накопленную сумму проводки в ПБУ 18/02, ПБУ 2/2008, MoR, НДФЛ и взносах МСП.
   - **Закон перестановочной инвариантности:** для любого набора коммутирующих событий партии УСН 15% (`tax_usn_lot_event`) или N-арного клиринга итоговое сальдо всех счетов и сумма КУДиР одинаковы для всех $m!$ перестановок ввода.

```rust
// Каркас проверки закона rebuild_from_genesis === online_projection на Rust proptest
proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))] // 10_000 в профиле VOPR Qualification Gate
    #[test]
    fn vopr_01_online_projections_match_full_genesis_rebuild(
        trace in accounting_trace_strategy(100..=500)
    ) {
        tokio_test::block_on(async {
            let clock = FixedClock::utc(2026, 1, 1);
            let ids = FixedPrefixedUlidGenerator::seeded(trace.seed);
            let mut env = VoprAccountingHarness::boot_dual_dialect(clock, ids).await?;

            for step in &trace.steps {
                env.apply_step(step).await?;
                // I1a, I1b, I3, INV-FIN-03, INV-PBU18-BAL, INV-SETTLE-ZERO, ZQC-01
                env.assert_tick_invariants().await?;
            }

            let online_digest = env.capture_canonical_projection_digest().await?;
            let rebuilt_digest = env.rebuild_all_projections_from_genesis_and_digest().await?;
            prop_assert_eq!(rebuilt_digest, online_digest);

            let rollup_jcs = env.run_semantic_trial_balance(true).await?.canonical_jcs;
            let raw_lines_jcs = env.run_semantic_trial_balance(false).await?.canonical_jcs;
            prop_assert_eq!(rollup_jcs, raw_lines_jcs);
            Ok(())
        }).unwrap();
    }
}
```

---

## 6. Матрица 14 именных ловушек паритета `SQLite >= 3.54 WAL STRICT === PostgreSQL 19` (`T01..T14`, `ADR-072`)

Ни один тест в сьюте паритета не имеет права нормализовать порядок строк, округлять суммы на стороне теста или пропускать лейн PostgreSQL 19 (`pgvector/pgvector:pg19` + `Yandex Odyssey` / `PgBouncer` в `transaction` mode). Все 14 расхождений диалектов устранены в корне внутри **`crates/aifina-store-pg`** (`sqlx 0.9` + `TenantTx`) и **`crates/aifina-store-sqlite`** (`rusqlite` + `sqlite3mc 2.7.1` поверх SQLite `>= 3.54`, резерв `sqlcipher-src v421`):

| Код | Именная ловушка диалекта | Поведение без защиты (SQLite 3.54+ vs PostgreSQL 19) | Каноническое решение в `aifina-store-pg` / `aifina-store-sqlite` | Обязательный паритет-тест (`H10`) |
|---|---|---|---|---|
| **`T01`** | **Strict Type Affinity & 3 PRAGMA Barriers** | SQLite без `STRICT` принимает `'100'` в `INTEGER` и по умолчанию держит `PRAGMA foreign_keys = OFF` на каждом новом коннекте пула! | Все таблицы создаются со `STRICT`; при открытии каждого соединения `sqlite3mc 2.7.1` проверяются **3 fail-closed барьера**: `pragma_cipher`, `sqlite_master` и `SELECT foreign_keys FROM pragma_foreign_keys == 1` | `tests/parity/t01_strict_and_fk_barriers.rs`: неверный тип и битый FK отвергаются идентично на всех воркерах пула |
| **`T02`** | **Int64 `SUM()` Overflow** | SQLite `SUM(int64)` бросает `integer overflow` за `±9.22e18`; PG 19 `SUM(BIGINT)` расширяет тип в `NUMERIC` | Построчный `CHECK` `±999_999_999_999_999` (`10^15 - 1`) + `line_no BETWEEN 1 AND 9000` + проверка `i64::try_from(i128)` в `aifina-analytics` | `tests/parity/t02_int64_sum_overflow.rs`: граничные проводки и суммы вокруг `i64::MAX` ведут себя бит-в-бит одинаково |
| **`T03`** | **Negative Integer `DIV / MOD`** | Различия `/` и `%` на отрицательных суммах и копеечный дрейф при поштучном округлении в цикле | Деление в SQL запрещено: пропорции считаются в Rust (`crates/aifina-core`) через евклидов `MoneyAllocation` и явный симметричный `RoundingMode::HalfUp` (`(-m).allocate(w) == -m.allocate(w)`) | `tests/parity/t03_negative_div_mod.rs`: сторно-аллокации `-100.01` на 3 части дают идентичные копейки |
| **`T04`** | **Cyrillic & Prefixed ULID Collation** | SQLite `BINARY` сравнивает байты UTF-8 (`'Ё' < 'А'`/`'Я'`), тогда как PG 19 с локалью `ru_RU.UTF-8` / ICU меняет порядок строк и курсоров | В PG 19 все колонки `id`, `org_id`, `code`, `account_code` и ключи сортировки объявляются строго `TEXT COLLATE "C" NOT NULL` (в SQLite `length(id) BETWEEN 30 AND 31` для Prefixed ULID) | `tests/parity/t04_cyrillic_c_collation.rs`: курсорная пагинация по `'А'`, `'Ё'`, `'Я'`, латинице и `PrefixedUlid` совпадает поиндексно |
| **`T05`** | **`NULL` Ordering & Tie-Break** | В SQLite `ASC -> NULLS FIRST`; в PG 19 `ASC -> NULLS LAST`. Одинаковый `occurred_on` меняет получателя последней копейки Хамильтона | Компилятор запросов `aifina-analytics` принудительно эмитирует `NULLS FIRST` / `NULLS LAST` и дописывает детерминированный tie-break `, id ASC` в каждый `ORDER BY` | `tests/parity/t05_null_ordering_tiebreak.rs`: 50 записей с равным `occurred_on` и `NULL` дают идентичное распределение копейки |
| **`T06`** | **`JSON1` TEXT vs `JSONB`** | SQLite хранит JSON как `TEXT`; PG 19 `JSONB` нормализует числа и переставляет ключи объектов, ломая сырой `SHA-256` колонки | Все крипто-дайджесты (`facts_hash`, `snapshot_digest`, `context_snapshot_jcs`) вычисляются строго через верифицированный на 440 векторах RFC 8785 JCS (`crates/aifina-core`, запрет `serde_jcs 0.1`) до записи в `TEXT COLLATE "C"` | `tests/parity/t06_json_canonical_digest.rs`: round-trip JSON с вложенными ключами и суррогатными парами сохраняет дайджест |
| **`T07`** | **Bind Placeholders & `32 766` Cap** | SQLite использует `?` / `?NNN` с потолком `32 766` параметров; `sqlx 0.9` (PG 19) использует `$1..$N` (потолок `65 535`) | Генератор батчей в `aifina-store-*` чанкует массовые вставки/выборки строго по `<= 500` строк (`<= 16 000` параметров) | `tests/parity/t07_batch_bind_chunking.rs`: батч-импорт 5 000 строк выписки проходит без ошибки лимита параметров |
| **`T08`** | **Write Serialization, Org Fence & Deadlocks** | SQLite сериализует писателей (`BEGIN IMMEDIATE`); PG 19 берёт строковые замки (риск дедлока и гонки cutover при `ModeMigration`) | Пролог записи `TenantTx` в `aifina-store-pg` берёт `pg_advisory_xact_lock_shared(hashtextextended('org:' || org_id, 0))` + `assert_write_admission`; бизнес-ключи сортируются в `lock_ordered_keys()` | `tests/parity/t08_concurrent_lock_order.rs`: 20 параллельных воркеров + конкурентный freeze миграции дают `0` дедлоков и `0` потерянных строк |
| **`T09`** | **Calendar `BusinessDate` Shift** | Конвертация учётной даты `'2026-03-31'` через локальный часовой пояс во Владивостоке (`UTC+10`) сдвигает день на `'2026-03-30'`, ломая квартал НДС | `BusinessDate` (`aifina-core`) хранится строго как `TEXT` `'YYYY-MM-DD'` с проверкой `axioma.is_valid_iso_date`, а метки времени — как `i64` UTC epoch ms | `tests/parity/t09_business_date_tz_immunity.rs`: прогон под `TZ=Asia/Kamchatka` и `TZ=Europe/Kaliningrad` даёт один квартал |
| **`T10`** | **Partial Unique & `superseded_at` Split** | Множественные `NULL` в `UNIQUE` свободно дублируются, а самоссылочный FK `superseded_by_id` требует отложенной проверки в рамках тенанта | Сплит `superseded_by_id` + `superseded_at` (`CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))`), `UNIQUE ... WHERE superseded_at IS NULL` и композитный `DEFERRABLE` FK `(org_id, superseded_by_id)` | `tests/parity/t10_partial_unique_active_row.rs`: повторная вставка активной версии и кросс-тенантный `superseded_by_id` отвергаются идентично |
| **`T11`** | **Sentinel-Free Temporal Non-Overlap (`[from, to)`)** | Магические сентинелы `'9999-12-31'` / `i64::MAX` протекают в домен или переполняют арифметику интервалов | Сентинел-свободный `EXCLUDE USING gist (... daterange(axioma.parse_iso_date(valid_from), CASE WHEN valid_to IS NULL THEN NULL ELSE axioma.parse_iso_date(valid_to) END, '[)') WITH &&)` в PG 19 ↔ триггер `IS NULL OR <` в SQLite + полноколоночный `IS NOT` `supersede_only` | `tests/parity/t11_temporal_non_overlap.rs`: открытые `NULL`-интервалы и несанкционированный `UPDATE` бизнес-колонки бросают идентичный отказ |
| **`T12`** | **Deferred Balance, `FOR SHARE` RLS & WORM** | В PG 19 триггер под `axioma_app` не видит `is_sensitive` строк, а `axg_guard_scope FOR SELECT` возвращает `0` строк на `SELECT ... FOR SHARE`! В SQLite нет `DEFERRABLE` constraint-триггеров (триггеры построчные) | Триггеры принадлежат `axioma_ledger_guard` с парной политикой **`axg_guard_scope FOR ALL`** + `BEFORE TRUNCATE`; в SQLite используется таблица запечатывания `fin_entry_seal` + отложенный `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED` | `tests/parity/t12_deferred_balance_worm.rs`: проводка с `is_sensitive`, закрытый период под `FOR SHARE` и `TRUNCATE/UPDATE` блокируются идентично |
| **`T13`** | **Transaction Pooling (`Odyssey` / `PgBouncer`)** | Сессионный `SET axioma.org_id` утекает соседнему тенанту при возврате соединения в transaction-пул, а несогласованный `PREPARE` падает с `26000` | Пролог `TenantTx` в PG 19 выставляет все 8 GUC только через транзакционный `set_config(..., true)` за 1 RTT (проверяется `pooler_tx_lint` в `aifina-ci`) | `tests/parity/t13_pooler_guc_isolation.rs`: чередование 100 транзакций 10 тенантов через пулер даёт `0` утечек GUC |
| **`T14`** | **Idempotent Upsert + `lease_token` Fencing** | `ON CONFLICT DO NOTHING` не возвращает строку, а перехват протухшего `IN_PROGRESS` ключа вторым воркером грозит гонкой записи от старого воркера | PG 19 `INSERT ... ON CONFLICT DO SELECT FOR UPDATE RETURNING *` (SQLite `BEGIN IMMEDIATE`) + монотонное ограждение **`lease_token`**: финальный `complete()` сверяет `WHERE lease_token = $my_lease_token` | `tests/parity/t14_rls_idempotent_upsert.rs`: зомби-воркер со старым `lease_token` отсекается без перезаписи результата нового владельца |

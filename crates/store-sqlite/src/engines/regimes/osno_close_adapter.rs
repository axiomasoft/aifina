//! OSNO `25%` (`8%` FB + `17%` RB; IT `5%`), FIFO `ru_tax_loss_pool` (`<= 50%`), and Stage 8 hook.

#![forbid(unsafe_code)]

use aifina_core::{CurrencyCode, Money, MoneyAllocation, ProblemDetails, TaxId};
use aifina_ledger::domain::month_close::inputs::PnlAndTaxLedgerFacts;
use aifina_ledger::domain::month_close::stages_tax::CurrentProfitTaxPlan;
use aifina_ledger::domain::month_close::{CloseStage, PlannedCloseEntry};
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use serde_json::{Value, json};

use super::{
    RuRegimesDriver, bad_in, ensure_unit_and_open, load_active_ru_pack, parse_money, parse_strict,
    query_table, reporting_date, req_str, run_pinned,
};
use crate::engines::vat::codec::mk_money;
use crate::engines::vat::sql_repo::Args;

const LOSS_SPEC: &str = "T:id:id T:org_id:orgId T:filing_unit_id:filingUnitId I:origin_tax_year:originTaxYear t:source_ledger_entry_id:sourceLedgerEntryId M:original_loss_minor:originalLoss M:utilized_loss_minor:utilizedLoss M:remaining_loss_minor:remainingLoss T:status:status I:created_at_ms:createdAtMs I:updated_at_ms:updatedAtMs";

pub(crate) async fn handle_record_loss_pool<D: RuRegimesDriver>(
    drv: &mut D,
    raw: &str,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let v = parse_strict(raw)?;
    let fu = TaxId::parse(req_str(&v, "filing_unit_id")?).map_err(bad_in)?;
    let yr = v
        .get("origin_tax_year")
        .and_then(Value::as_i64)
        .ok_or_else(|| bad_in("origin_tax_year"))?;
    let minor = parse_money(&v, "original_loss")?;
    let ccy = req_str(&v["original_loss"], "currency")?;
    ensure_unit_and_open(drv, &fu, v.get("period").and_then(Value::as_str)).await?;
    if !(2000..=2100).contains(&yr) || minor <= 0 {
        return Err(bad_in("invalid loss lot"));
    }
    let id = TaxId::generate();
    let args = Args::default()
        .ts(&[id.as_str(), drv.org_id().as_str(), fu.as_str()])
        .i(yr)
        .ots(v.get("source_ledger_entry_id").and_then(Value::as_str))
        .t(ccy)
        .is(&[minor, now])
        .0;
    drv.exec("INSERT INTO ru_tax_loss_pool (id,org_id,filing_unit_id,origin_tax_year,source_ledger_entry_id,currency_code,original_loss_minor,utilized_loss_minor,remaining_loss_minor,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,0,$7,'OPEN',$8,$8)", args).await?;
    Ok(
        json!({ "aggregateId": id.as_str(), "lossPoolId": id.as_str(), "originTaxYear": yr, "remainingLoss": mk_money(minor, ccy)?, "status": "OPEN" }),
    )
}

pub(crate) async fn query_loss_pool<D: RuRegimesDriver>(
    drv: &mut D,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let sql = "SELECT l.id,l.org_id,l.filing_unit_id,l.origin_tax_year,l.source_ledger_entry_id,l.currency_code,l.original_loss_minor,l.utilized_loss_minor,l.remaining_loss_minor,l.status,l.created_at_ms,l.updated_at_ms FROM ru_tax_loss_pool l JOIN tax_filing_unit fu ON fu.org_id=l.org_id AND fu.id=l.filing_unit_id WHERE l.org_id=$1 AND fu.tenant_id=$2 AND ($3::text IS NULL OR l.filing_unit_id=$3) AND ($4::text IS NULL OR l.status=$4) ORDER BY l.origin_tax_year ASC, l.id ASC";
    let ks = ["filingUnitId", "status", "lossPool"];
    query_table(drv, sql, f, ks, LOSS_SPEC).await
}

/// Inputs for Stage 8 `MonthCloseDAG` RU OSNO `25%` WASM profit tax evaluation.
pub struct Stage8CloseInput<'a> {
    /// Target `YYYY-MM` period.
    pub period: &'a str,
    /// Ledger P&L and tax facts.
    pub pnl: &'a PnlAndTaxLedgerFacts,
    /// Tax-book EBT in minor units.
    pub ebt_nu: i64,
    /// Fallback available loss if `ru_tax_loss_pool` is empty.
    pub avail_loss: i64,
    /// Pinned month-close policy.
    pub pol: &'a PinnedMonthClosePolicy,
    /// Reporting currency.
    pub cur: CurrencyCode,
    /// Current UTC epoch milliseconds.
    pub now: i64,
}

/// Stage 8 `MonthCloseDAG` hook over `RU_OSNO_PROFIT_25` + `ru_tax_loss_pool`.
pub async fn resolve_stage_8_osno_plan<D: RuRegimesDriver>(
    drv: &mut D,
    inp: Stage8CloseInput<'_>,
) -> Result<Option<CurrentProfitTaxPlan>, ProblemDetails> {
    let Stage8CloseInput {
        period,
        pnl,
        ebt_nu,
        avail_loss,
        pol,
        cur,
        now,
    } = inp;
    let reporting_date = reporting_date(period)?;
    if pol.special_tax_regime {
        return Ok(None);
    }
    let Some(pack) = load_active_ru_pack(drv).await? else {
        return Ok(None);
    };
    if pack.module_bytes.is_none() || pack.manifest.wasm_module_sha256.is_none() {
        return Ok(None);
    }
    if avail_loss < 0 {
        return Err(bad_in("loss < 0"));
    }
    let mm = |m: i64| json!({"minor": m.to_string(), "currency": cur.as_str()});
    let ytd = pnl
        .prior_ytd_tax_base_minor
        .checked_add(ebt_nu)
        .ok_or_else(|| bad_in("ytd ovf"))?;
    let fw = i128::from(pol.profit_tax_fb_rate.num()) * i128::from(pol.profit_tax_rb_rate.den());
    let rw = i128::from(pol.profit_tax_rb_rate.num()) * i128::from(pol.profit_tax_fb_rate.den());
    let (p_fb, p_rb) = if pnl.prior_ytd_current_tax_minor == 0 || (fw == 0 && rw == 0) {
        (0, 0)
    } else {
        let sh = MoneyAllocation::allocate_keyed(
            Money::new(pnl.prior_ytd_current_tax_minor, cur).map_err(bad_in)?,
            &[("FB", fw), ("RB", rw)],
        )
        .map_err(bad_in)?;
        (sh["FB"].minor, sh["RB"].minor)
    };
    let open = drv.fetch_all("SELECT l.id,l.origin_tax_year,l.remaining_loss_minor FROM ru_tax_loss_pool l JOIN tax_filing_unit fu ON fu.org_id=l.org_id AND fu.id=l.filing_unit_id WHERE l.org_id=$1 AND fu.tenant_id=$2 AND l.status='OPEN' AND l.currency_code=$3 ORDER BY l.origin_tax_year ASC, l.id ASC", Args::default().ts(&[drv.org_id().as_str(), drv.tenant_id().as_str(), cur.as_str()]).0).await?;
    let from_db = !open.is_empty();
    let mut lots: Vec<Value> = open.iter().map(|r| Ok(json!({"loss_id": r.s("id")?, "origin_year": r.i("origin_tax_year")?, "remaining": mm(r.i("remaining_loss_minor")?)}))).collect::<Result<_, ProblemDetails>>()?;
    if !from_db && avail_loss > 0 {
        lots.push(json!({"loss_id": "synthetic_close_loss", "origin_year": reporting_date.inner().year() - 1, "remaining": mm(avail_loss)}));
    }
    let mut batch = json!({"reporting_date": reporting_date, "ytd_tax_base_before_adjustments": mm(ytd), "prior_assessed_fb": mm(p_fb), "prior_assessed_rb": mm(p_rb), "loss_pool_fifo": lots});
    let (mut d_fb, mut d_rb, mut total_ytd) = (0_i64, 0_i64, 0_i64);
    for d in run_pinned(drv, &pack, "RU_OSNO_PROFIT_25", &mut batch, now).await? {
        let meta: Value = serde_json::from_str(req_str(&d, "metadata")?).map_err(bad_in)?;
        if d["entryKind"] == "TREASURY_LIABILITY" {
            let delta = parse_money(&meta, "tax_delta")?;
            if meta["budget"] == "FB" {
                d_fb = delta;
                total_ytd = parse_money(&meta, "total_tax_ytd")?;
            } else if meta["budget"] == "RB" {
                d_rb = delta;
            }
        } else if d["entryKind"] == "LOSS_CARRYFORWARD"
            && from_db
            && let Some(arr) = meta["fifo_lots"].as_array()
        {
            for lot in arr {
                let used = parse_money(lot, "used")?;
                if used <= 0 {
                    continue;
                }
                let rem = parse_money(lot, "remaining_after")?;
                let st = if rem == 0 { "EXHAUSTED" } else { "OPEN" };
                let args = Args::default()
                    .ts(&[drv.org_id().as_str(), req_str(lot, "loss_id")?])
                    .is(&[used, rem])
                    .t(st)
                    .i(now)
                    .0;
                drv.exec("UPDATE ru_tax_loss_pool SET utilized_loss_minor=utilized_loss_minor+$3,remaining_loss_minor=$4,status=$5,updated_at_ms=$6 WHERE org_id=$1 AND id=$2 AND remaining_loss_minor>=$3", args).await?;
            }
        }
    }
    let delta = d_fb.checked_add(d_rb).ok_or_else(|| bad_in("delta ovf"))?;
    let (exp_a, pay_a) = (
        pol.roles.code("current_tax_expense")?,
        pol.roles.code("profit_tax_payable")?,
    );
    let mut entries = Vec::new();
    for (lbl, amt) in [("FB", d_fb), ("RB", d_rb)] {
        if amt != 0 {
            let (dr, cr) = if amt > 0 {
                (exp_a, pay_a)
            } else {
                (pay_a, exp_a)
            };
            let desc = format!("Stage 8 OSNO ({lbl}, {period})");
            entries.push(
                PlannedCloseEntry::new(
                    CloseStage::Stage8CurrentTax,
                    dr,
                    cr,
                    amt.abs(),
                    0,
                    cur,
                    Some(period.into()),
                    desc,
                )
                .with_tax(Some("pnl_99"), None),
            );
        }
    }
    Ok(Some(CurrentProfitTaxPlan {
        period_current_tax_minor: delta,
        period_fb_minor: d_fb,
        period_rb_minor: d_rb,
        rounded_terms_k: i32::from(total_ytd > 0),
        entries,
    }))
}

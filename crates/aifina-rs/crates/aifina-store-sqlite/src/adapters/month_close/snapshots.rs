//! SQLite 3.54+ STRICT WORM snapshot persistence and lifecycle helpers for month close.

use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails};
use aifina_ledger::domain::month_close::deferred_tax::{
    DeferredTaxBalanceSnap, DeferredTaxItemSnap,
};
use aifina_ledger::domain::month_close::stages_tax::Vat170ProportionSnapshot;
use rusqlite::{Connection, params};

use super::db_err;

pub(super) fn gen_id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix).map_err(db_err)
}

pub(super) fn upsert_setting(
    conn: &Connection,
    org_id: &str,
    key: &str,
    jcs: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let id = gen_id("set")?;
    conn.execute(
        "INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES (?1,?2,?3,?4,?5,'json',1,?3) \
         ON CONFLICT (org_id,key) DO UPDATE SET value=excluded.value,declaration_version=org_setting.declaration_version+1,updated_at=excluded.updated_at",
        params![id.as_str(), org_id, now_ms, key, jcs],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn persist_vat_170_snapshot(
    conn: &Connection,
    org_id: &str,
    run_id: &PrefixedUlid,
    s: &Vat170ProportionSnapshot,
    entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("vts")?;
    conn.execute(
        "INSERT INTO tax_vat_170_proportion_snap \
         (id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
          direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
          exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
          deductible_6802_minor,capitalized_cost_minor,posted_entry_id,created_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        params![
            id.as_str(),
            org_id,
            run_id.as_str(),
            s.vat_period,
            s.taxable_revenue_minor,
            s.exempt_revenue_149_minor,
            s.direct_exempt_cost_minor,
            s.allocated_ohr_exempt_minor,
            s.total_aggregate_cost_minor,
            s.exempt_cost_share_ppm,
            i64::from(s.barrier_5pct_passed),
            s.mixed_pool_vat_19_minor,
            s.deductible_6802_minor,
            s.capitalized_cost_minor,
            entry_id.map(JournalEntryId::as_str),
            now_ms,
        ],
    )
    .map_err(db_err)?;
    Ok(id)
}

pub(super) fn persist_deferred_item_snap(
    conn: &Connection,
    org_id: &str,
    run_id: &PrefixedUlid,
    it: &DeferredTaxItemSnap,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("dti")?;
    conn.execute(
        "INSERT INTO tax_deferred_item_snap \
         (id,org_id,close_run_id,pbu18_category,pbu18_origin,profit_tax_rate_num,\
          profit_tax_rate_den,object_kind,balance_nature,object_ulid,carrying_bu_minor,\
          carrying_nu_minor,opening_td_minor,originated_td_minor,settled_td_minor,\
          closing_td_minor,deferred_tax_minor,source_document_id,created_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![
            id.as_str(),
            org_id,
            run_id.as_str(),
            it.pbu18_category,
            it.pbu18_origin.as_str(),
            it.profit_tax_rate_num,
            it.profit_tax_rate_den,
            it.object_kind,
            it.balance_nature.as_str(),
            it.object_ulid.as_str(),
            it.carrying_bu_minor,
            it.carrying_nu_minor,
            it.opening_td_minor,
            it.originated_td_minor,
            it.settled_td_minor,
            it.closing_td_minor,
            it.deferred_tax_minor,
            it.source_document_id.as_ref().map(PrefixedUlid::as_str),
            now_ms,
        ],
    )
    .map_err(db_err)?;
    Ok(id)
}

pub(super) fn persist_deferred_balance_snap(
    conn: &Connection,
    org_id: &str,
    run_id: &PrefixedUlid,
    period: &str,
    b: &DeferredTaxBalanceSnap,
    entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("dtb")?;
    conn.execute(
        "INSERT INTO tax_deferred_balance_snap \
         (id,org_id,close_run_id,posting_period,pbu18_category,pbu18_origin,\
          carrying_bu_minor,carrying_nu_minor,taxable_td_sum_minor,deductible_td_sum_minor,\
          profit_tax_rate_num,profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,\
          delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,posted_entry_id,created_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![
            id.as_str(),
            org_id,
            run_id.as_str(),
            period,
            b.pbu18_category,
            b.pbu18_origin.as_str(),
            b.carrying_bu_minor,
            b.carrying_nu_minor,
            b.taxable_td_sum_minor,
            b.deductible_td_sum_minor,
            b.profit_tax_rate_num,
            b.profit_tax_rate_den,
            b.target_ona_09_minor,
            b.target_ono_77_minor,
            b.delta_ona_09_minor,
            b.delta_ono_77_minor,
            b.rate_change_remeasure_minor,
            entry_id.map(JournalEntryId::as_str),
            now_ms,
        ],
    )
    .map_err(db_err)?;
    Ok(id)
}

pub(super) fn ensure_period_soft_closed(
    conn: &Connection,
    org: &str,
    actor: &str,
    book: &str,
    period: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT OR IGNORE INTO fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
         VALUES (?1,?2,?3,'OPEN',1,?4,?5)",
        params![org, book, period, actor, now_ms],
    )
    .map_err(db_err)?;
    let (st, ep): (String, i64) = conn
        .query_row(
            "SELECT lock_status, lock_epoch FROM fin_period_lock WHERE org_id=?1 AND book_code=?2 AND period_id=?3",
            params![org, book, period],
            |r| Ok((r.get("lock_status")?, r.get("lock_epoch")?)),
        )
        .map_err(db_err)?;
    if st == "OPEN" {
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED',lock_epoch=?4,updated_by=?5,updated_at=?6 \
             WHERE org_id=?1 AND book_code=?2 AND period_id=?3",
            params![org, book, period, ep + 1, actor, now_ms],
        )
        .map_err(db_err)?;
    } else if matches!(st.as_str(), "HARD_CLOSED" | "BFO_APPROVED_SEALED") {
        return Err(db_err("ERR_PERIOD_CLOSED"));
    }
    Ok(())
}

pub(super) fn finalize_close_run(
    conn: &Connection,
    org: &str,
    run_id: &PrefixedUlid,
    k: i32,
    residual: i64,
    completed_at_ms: i64,
) -> Result<(), ProblemDetails> {
    let n = conn
        .execute(
            "UPDATE fin_month_close_run SET status='SUCCEEDED',pbu18_rounded_terms_count=?3,\
             pbu18_identity_residual_minor=?4,completed_at=?5 \
             WHERE org_id=?1 AND id=?2 AND status='RUNNING'",
            params![
                org,
                run_id.as_str(),
                i64::from(k),
                residual,
                completed_at_ms
            ],
        )
        .map_err(db_err)?;
    if n != 1 {
        return Err(db_err("ERR_MONTH_CLOSE_FINALIZE_GUARD"));
    }
    Ok(())
}

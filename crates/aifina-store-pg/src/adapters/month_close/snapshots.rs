//! PostgreSQL 19 WORM snapshot persistence helpers for VAT Art. 170 and PBU 18/02.

use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails};
use aifina_ledger::domain::month_close::deferred_tax::{
    DeferredTaxBalanceSnap, DeferredTaxItemSnap,
};
use aifina_ledger::domain::month_close::stages_tax::Vat170ProportionSnapshot;

use super::db_err;

pub(super) fn gen_id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix).map_err(db_err)
}

pub(super) async fn upsert_setting(
    conn: &mut sqlx::PgConnection,
    org_id: &str,
    key: &str,
    jcs: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let id = gen_id("set")?;
    sqlx::query(
        "INSERT INTO public.org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES ($1,$2,$3,$4,$5,'json',1,$3) \
         ON CONFLICT (org_id,key) DO UPDATE SET value=EXCLUDED.value,declaration_version=public.org_setting.declaration_version+1,updated_at=EXCLUDED.updated_at",
    )
    .bind(id.as_str()).bind(org_id).bind(now_ms).bind(key).bind(jcs)
    .execute(&mut *conn).await.map_err(db_err)?;
    Ok(())
}

pub(super) async fn persist_vat_170_snapshot(
    conn: &mut sqlx::PgConnection,
    org_id: &str,
    run_id: &PrefixedUlid,
    s: &Vat170ProportionSnapshot,
    entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("vts")?;
    sqlx::query(
        "INSERT INTO public.tax_vat_170_proportion_snap \
         (id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
          direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
          exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
          deductible_6802_minor,capitalized_cost_minor,posted_entry_id,created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)",
    )
    .bind(id.as_str())
    .bind(org_id)
    .bind(run_id.as_str())
    .bind(&s.vat_period)
    .bind(s.taxable_revenue_minor)
    .bind(s.exempt_revenue_149_minor)
    .bind(s.direct_exempt_cost_minor)
    .bind(s.allocated_ohr_exempt_minor)
    .bind(s.total_aggregate_cost_minor)
    .bind(s.exempt_cost_share_ppm)
    .bind(s.barrier_5pct_passed)
    .bind(s.mixed_pool_vat_19_minor)
    .bind(s.deductible_6802_minor)
    .bind(s.capitalized_cost_minor)
    .bind(entry_id.map(JournalEntryId::as_str))
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(id)
}

pub(super) async fn persist_deferred_item_snap(
    conn: &mut sqlx::PgConnection,
    org_id: &str,
    run_id: &PrefixedUlid,
    it: &DeferredTaxItemSnap,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("dti")?;
    sqlx::query(
        "INSERT INTO public.tax_deferred_item_snap \
         (id,org_id,close_run_id,pbu18_category,pbu18_origin,profit_tax_rate_num,\
          profit_tax_rate_den,object_kind,balance_nature,object_ulid,carrying_bu_minor,\
          carrying_nu_minor,opening_td_minor,originated_td_minor,settled_td_minor,\
          closing_td_minor,deferred_tax_minor,source_document_id,created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
    )
    .bind(id.as_str())
    .bind(org_id)
    .bind(run_id.as_str())
    .bind(&it.pbu18_category)
    .bind(it.pbu18_origin.as_str())
    .bind(it.profit_tax_rate_num)
    .bind(it.profit_tax_rate_den)
    .bind(&it.object_kind)
    .bind(it.balance_nature.as_str())
    .bind(it.object_ulid.as_str())
    .bind(it.carrying_bu_minor)
    .bind(it.carrying_nu_minor)
    .bind(it.opening_td_minor)
    .bind(it.originated_td_minor)
    .bind(it.settled_td_minor)
    .bind(it.closing_td_minor)
    .bind(it.deferred_tax_minor)
    .bind(it.source_document_id.as_ref().map(PrefixedUlid::as_str))
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(id)
}

pub(super) async fn persist_deferred_balance_snap(
    conn: &mut sqlx::PgConnection,
    org_id: &str,
    run_id: &PrefixedUlid,
    period: &str,
    b: &DeferredTaxBalanceSnap,
    entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let id = gen_id("dtb")?;
    sqlx::query(
        "INSERT INTO public.tax_deferred_balance_snap \
         (id,org_id,close_run_id,posting_period,pbu18_category,pbu18_origin,\
          carrying_bu_minor,carrying_nu_minor,taxable_td_sum_minor,deductible_td_sum_minor,\
          profit_tax_rate_num,profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,\
          delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,posted_entry_id,created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
    )
    .bind(id.as_str())
    .bind(org_id)
    .bind(run_id.as_str())
    .bind(period)
    .bind(&b.pbu18_category)
    .bind(b.pbu18_origin.as_str())
    .bind(b.carrying_bu_minor)
    .bind(b.carrying_nu_minor)
    .bind(b.taxable_td_sum_minor)
    .bind(b.deductible_td_sum_minor)
    .bind(b.profit_tax_rate_num)
    .bind(b.profit_tax_rate_den)
    .bind(b.target_ona_09_minor)
    .bind(b.target_ono_77_minor)
    .bind(b.delta_ona_09_minor)
    .bind(b.delta_ono_77_minor)
    .bind(b.rate_change_remeasure_minor)
    .bind(entry_id.map(JournalEntryId::as_str))
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(id)
}

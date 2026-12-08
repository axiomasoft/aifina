//! PG 19 DB guards (incomplete RUNNING run, offsetting PBU 18 categories, WORM),
//! redacted HR PII verification, org/license setup, mock EgressPort, and rollback snapshot helpers.

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_pg::{PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue};
use aifina_testkit::month_close_scenario::RAW_HIRE_PII_TOKENS;
use serde_json::json;

/// Controlled mock `EgressPort` for FNS NPD receipt confirmation and SFR EFS-1 delivery.
pub(super) struct MockEgressPort {
    pub(super) npd_inn: String,
    pub(super) npd_issued_on: String,
    pub(super) npd_amount_minor: i64,
}

impl EgressPort for MockEgressPort {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, aifina_core::ProblemDetails>> {
        let body = if req.connector_key == "fns_npd" {
            let uuid = req.target_uri.rsplit('/').next().unwrap_or("npd-1");
            json!({
                "receiptUuid": uuid,
                "payeeInn": self.npd_inn,
                "issuedOn": self.npd_issued_on,
                "amount": {"currency": "RUB", "minor": self.npd_amount_minor.to_string()},
                "status": "VALID"
            })
        } else {
            json!({"delivered": true, "deliveryReceiptId": "SFR-PG-DEL-001"})
        };
        let bytes = serde_json::to_vec(&body).unwrap_or_default();
        Box::pin(async move {
            Ok(EgressResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body_bytes: bytes,
            })
        })
    }
}

/// Snapshot of durable PG 19 state for exact rollback comparison across late failures.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PgRollbackSnap {
    pub(super) period_state: (String, i64),
    pub(super) runs: Vec<(String, String)>,
    pub(super) entries: i64,
    pub(super) seals: i64,
    pub(super) vat_snaps: i64,
    pub(super) dt_items: i64,
    pub(super) dt_bals: i64,
    pub(super) outbox: i64,
    pub(super) receipts: i64,
}

pub(super) async fn capture_pg_rollback_snap(
    admin: &PgPool,
    org: &str,
    period: &str,
) -> Result<PgRollbackSnap, String> {
    let period_state: (String, i64) = sqlx::query_as(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2",
    )
    .bind(org)
    .bind(period)
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())?;
    let runs: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, status FROM public.fin_month_close_run WHERE org_id=$1 AND posting_period=$2 ORDER BY started_at, id",
    )
    .bind(org)
    .bind(period)
    .fetch_all(admin)
    .await
    .map_err(|e| e.to_string())?;
    let mut counts = [0_i64; 7];
    for (idx, tbl) in [
        "fin_journal_entry",
        "fin_entry_seal",
        "tax_vat_170_proportion_snap",
        "tax_deferred_item_snap",
        "tax_deferred_balance_snap",
        "sys_outbox",
        "cmd_receipt",
    ]
    .into_iter()
    .enumerate()
    {
        counts[idx] = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM public.{tbl} WHERE org_id=$1"
        )))
        .bind(org)
        .fetch_one(admin)
        .await
        .map_err(|e| format!("{tbl}: {e}"))?;
    }
    Ok(PgRollbackSnap {
        period_state,
        runs,
        entries: counts[0],
        seals: counts[1],
        vat_snaps: counts[2],
        dt_items: counts[3],
        dt_bals: counts[4],
        outbox: counts[5],
        receipts: counts[6],
    })
}

/// Seeds a real PG `lic_state` + `lic_scope_state` + `lic_org_scope_binding` with deliberate
/// `license_epoch` distinct from `fin_period_lock.lock_epoch`, and updates `core_organization` to `RUB`.
pub(super) async fn configure_pg_org_rub_and_license(
    admin: &PgPool,
    ctx: &TenantCtx,
    license_epoch: i64,
    period_lock_epoch: i64,
) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.ref_currency (id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES ('cur_01J00000000000000000000002','RUB','643',2,'HALF_UP','HALF_UP',1000) ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE public.core_organization SET functional_currency='RUB' WHERE id=$1")
        .bind(ctx.org_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let lid = PrefixedUlid::generate("lic").map_err(|e| e.to_string())?;
    let bid = PrefixedUlid::generate("lob").map_err(|e| e.to_string())?;
    let sk = format!("scope:{}", ctx.org_id.as_str());
    let sha = "c".repeat(64);
    sqlx::query(
        "INSERT INTO public.lic_state (id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) \
         VALUES ($1,1000,'VERIFIED_ACTIVE',1000,$2,$3,$4,$5,'{}','VALID') ON CONFLICT (id) DO NOTHING",
    )
    .bind(lid.as_str())
    .bind(&sk)
    .bind(ctx.tenant_id.as_str())
    .bind(license_epoch)
    .bind(&sha)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.lic_scope_state (scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) \
         VALUES ($1,$2,$3,$4,$5,'{}','VALID',1000) ON CONFLICT (scope_key) DO UPDATE SET last_accepted_envelope_seq=EXCLUDED.last_accepted_envelope_seq",
    )
    .bind(&sk)
    .bind(lid.as_str())
    .bind(ctx.tenant_id.as_str())
    .bind(license_epoch)
    .bind(&sha)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.lic_org_scope_binding (id,org_id,scope_key,account_id,quota_rank,over_quota_demoted,updated_at) \
         VALUES ($1,$2,$3,$4,1,FALSE,1000) ON CONFLICT (org_id) DO UPDATE SET scope_key=EXCLUDED.scope_key",
    )
    .bind(bid.as_str())
    .bind(ctx.org_id.as_str())
    .bind(&sk)
    .bind(ctx.tenant_id.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
         VALUES ($1,'RSBU','2026-03','OPEN',$2,$3,1000) ON CONFLICT (org_id,book_code,period_id) DO UPDATE SET lock_epoch=EXCLUDED.lock_epoch",
    )
    .bind(ctx.org_id.as_str())
    .bind(period_lock_epoch)
    .bind(ctx.actor_id.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Verifies zero raw HR PII outside `hr_pii_vault` across PG outbox, changelog, journal, person, EFS-1.
pub(super) async fn assert_pg_zero_raw_pii(admin: &PgPool, org: &str) -> Result<(), String> {
    let queries = [
        (
            "cmd_receipt",
            "SELECT COALESCE(result_json,'') FROM public.cmd_receipt WHERE org_id=$1",
        ),
        (
            "sys_outbox",
            "SELECT payload_jcs FROM public.sys_outbox WHERE org_id=$1",
        ),
        (
            "sync_entity_changelog",
            "SELECT payload_jcs FROM public.sync_entity_changelog WHERE org_id=$1",
        ),
        (
            "fin_journal_entry",
            "SELECT COALESCE(description,'') FROM public.fin_journal_entry WHERE org_id=$1",
        ),
        (
            "hr_person",
            "SELECT snils_blind_idx || '|' || COALESCE(inn_blind_idx,'') FROM public.hr_person WHERE org_id=$1",
        ),
        (
            "hr_efs1_outbox",
            "SELECT signed_event_id || '|' || COALESCE(xml_vaulter_ref,'') FROM public.hr_efs1_outbox WHERE org_id=$1",
        ),
    ];
    for (tbl, sql) in queries {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(org)
            .fetch_all(admin)
            .await
            .map_err(|e| format!("{tbl}: {e}"))?;
        for txt in rows {
            for tok in RAW_HIRE_PII_TOKENS {
                assert!(
                    !txt.contains(tok),
                    "raw HR PII `{tok}` leaked into {tbl}: {txt}"
                );
            }
        }
    }
    Ok(())
}

/// Verifies PG DB guards under `axioma_app`: forged SUCCEEDED insert, valid RUNNING row with missing
/// stages/effects, offsetting per-category 09/77 balance errors, and WORM delete rejection.
pub(super) async fn assert_pg_guards_under_axioma_app(
    pool: &PgPool,
    owner: &TenantCtx,
) -> Result<(), String> {
    let begin_w = async || -> Result<TenantTx<'_>, String> {
        let p = TenantPrologueCtx::from_verified_tenant_ctx(owner, 1, false)
            .map_err(|e| e.to_string())?;
        TenantTx::begin(pool, TenantTxPrologue::write(p))
            .await
            .map_err(|e| e.to_string())
    };
    let mut tx1 = begin_w().await?;
    let forged = sqlx::query(
        "INSERT INTO public.fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
         VALUES ('mcr_01J00000000000000000000099',$1,'RSBU','2026-07',repeat('a',64),'SUCCEEDED',1)",
    )
    .bind(owner.org_id.as_str())
    .execute(tx1.conn())
    .await;
    assert!(forged.is_err(), "forged SUCCEEDED insert must be blocked");
    tx1.rollback().await.map_err(|e| e.to_string())?;

    // Valid RUNNING row with missing stages/effects CANNOT finalize via `finalize_month_close_run`!
    let mut tx2 = begin_w().await?;
    let inc = "mcr_01J00000000000000000000098";
    sqlx::query(
        "INSERT INTO public.fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
         VALUES ($1,$2,'RSBU','2026-07',repeat('b',64),'RUNNING',10)",
    )
    .bind(inc)
    .bind(owner.org_id.as_str())
    .execute(tx2.conn())
    .await
    .map_err(|e| e.to_string())?;
    let fin_inc = sqlx::query("SELECT axioma.finalize_month_close_run($1, 0, 0, 20)")
        .bind(inc)
        .execute(tx2.conn())
        .await;
    assert!(
        fin_inc.is_err(),
        "valid RUNNING row with missing stages/effects must fail finalization"
    );
    tx2.rollback().await.map_err(|e| e.to_string())?;

    // Valid RUNNING row with ALL 14 stages recorded + SOFT_CLOSED, but offsetting +100/-100 PBU 18 errors -> REJECTED!
    let mut tx3 = begin_w().await?;
    let off = "mcr_01J00000000000000000000097";
    sqlx::query(
        "INSERT INTO public.fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,precheck_36_report_jcs,status,started_at) \
         VALUES ($1,$2,'RSBU','2026-07',repeat('c',64),'{\"checksEvaluated\":36,\"findings\":[],\"passed\":true,\"postingPeriod\":\"2026-07\"}','RUNNING',10)",
    )
    .bind(off)
    .bind(owner.org_id.as_str())
    .execute(tx3.conn())
    .await
    .map_err(|e| e.to_string())?;
    for st in [
        "STAGE0_PRECHECK",
        "STAGE1A_ASSETS",
        "STAGE1B_PREPAID_DEFERRED",
        "STAGE1C_VACATION_RESERVE",
        "STAGE1D_AVCO_TRUE_UP",
        "STAGE2_FX_REVALUATION",
        "STAGE3_DOUBTFUL_DEBT",
        "STAGE4_NORMATIVE_EXPENSES",
        "STAGE5_COST_POOLS",
        "STAGE6_ADMIN_SELLING",
        "STAGE7_FINANCIAL_RESULT",
        "STAGE8_CURRENT_TAX",
        "STAGE9_DEFERRED_TAX",
        "STAGE10_FINALIZE",
    ] {
        sqlx::query("SELECT axioma.record_month_close_stage($1, $2)")
            .bind(off)
            .bind(st)
            .execute(tx3.conn())
            .await
            .map_err(|e| e.to_string())?;
    }
    sqlx::query("SELECT axioma.ensure_period_soft_closed_from_run($1,'RSBU','2026-07',10)")
        .bind(off)
        .execute(tx3.conn())
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.tax_deferred_balance_snap (id,org_id,close_run_id,posting_period,pbu18_category,pbu18_origin,carrying_bu_minor,carrying_nu_minor,taxable_td_sum_minor,deductible_td_sum_minor,profit_tax_rate_num,profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,created_at) \
         VALUES ('tdb_01J00000000000000000000091',$1,$2,'2026-07','CAT_A','pnl_99',0,0,0,0,25,100,0,100,0,0,0,10), \
                ('tdb_01J00000000000000000000092',$1,$2,'2026-07','CAT_B','pnl_99',0,0,0,0,25,100,100,0,0,0,0,10)",
    )
    .bind(owner.org_id.as_str())
    .bind(off)
    .execute(tx3.conn())
    .await
    .map_err(|e| e.to_string())?;
    let fin_off = sqlx::query("SELECT axioma.finalize_month_close_run($1, 0, 0, 20)")
        .bind(off)
        .execute(tx3.conn())
        .await;
    assert!(
        fin_off.is_err(),
        "offsetting per-category 09/77 errors must fail PG finalization"
    );
    tx3.rollback().await.map_err(|e| e.to_string())?;

    let mut tx4 = begin_w().await?;
    let worm = sqlx::query("DELETE FROM public.tax_vat_170_proportion_snap WHERE org_id=$1")
        .bind(owner.org_id.as_str())
        .execute(tx4.conn())
        .await;
    assert!(worm.is_err(), "WORM VAT 170 delete must be blocked");
    tx4.rollback().await.map_err(|e| e.to_string())?;
    Ok(())
}

//! Direct SQL under verified tenant GUCs, scope filtering, and serialized close/post admission.
use super::{command, query};
use aifina_core::TenantCtx;
use aifina_store_pg::{
    PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx, TenantTxPrologue,
};
use aifina_testkit::{document_scenario::Call, journal_scenario::JournalScenario};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
type Error = Box<dyn std::error::Error>;
pub(super) async fn begin<'a>(pool: &'a PgPool, c: &TenantCtx) -> Result<TenantTx<'a>, Error> {
    Ok(TenantTx::begin(
        pool,
        TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?),
    )
    .await?)
}
pub(super) async fn exercise(
    admin: &PgPool,
    pool: &PgPool,
    bus: &PgCommandBus,
    reads: &PgSemanticQuery,
    c: &TenantCtx,
    other: &TenantCtx,
    scenario: &JournalScenario,
) -> Result<(), Error> {
    for table in [
        "fin_posting_group",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_entry_seal",
        "fin_journal_corr_pair",
        "fin_group_anchor",
        "fin_journal_sequence",
        "fin_storno_ceiling",
        "fin_period_lock",
        "fin_tax_period_lock",
        "fin_soft_post_admission",
        "rpt_rollup_account_day",
        "rpt_rollup_corr_month",
        "rpt_rollup_analytic_month",
    ] {
        let paired:bool=sqlx::query_scalar("SELECT c.relrowsecurity AND c.relforcerowsecurity AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_tenant' AND NOT polpermissive) AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select' AND polpermissive) FROM pg_class c WHERE c.oid=to_regclass($1)").bind(table).fetch_one(pool).await?;
        assert!(paired, "missing paired FORCE RLS on {table}");
    }
    let mut setup = begin(admin, c).await?;
    sqlx::query("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,created_at,updated_at)
        SELECT $3,e.org_id,e.book_code,'AP_BILL',k.party_id,k.id,$4,e.id,e.economic_date,e.functional_currency,951,951,951,951,0,0,1,1
        FROM fin_journal_entry e JOIN cat_contract k ON k.org_id=e.org_id WHERE e.org_id=$1 AND e.id=$2 LIMIT 1")
        .bind(c.org_id.as_str()).bind(&scenario.race_target).bind(aifina_core::PrefixedUlid::generate("oit")?.to_string()).bind(aifina_core::DocumentId::generate().to_string()).execute(setup.conn()).await?;
    sqlx::query(
        "UPDATE fin_open_item SET open_amount_minor=950 WHERE org_id=$1 AND source_entry_id=$2",
    )
    .bind(c.org_id.as_str())
    .bind(&scenario.race_target)
    .execute(setup.conn())
    .await?;
    setup.commit().await?;
    let reversal = super::command(
        bus,
        c,
        aifina_testkit::document_scenario::Call::new(
            "ledger.red_storno",
            "allocated",
            json!({"entryId":scenario.race_target,"occurredOn":"2026-03-06","reason":"correction"}),
        ),
    )
    .await
    .err()
    .ok_or("allocated item reversed")?;
    assert!(
        reversal.contains("storno_requires_unallocation"),
        "{reversal}"
    );
    let mut reset = begin(admin, c).await?;
    sqlx::query("UPDATE fin_open_item SET open_amount_minor=orig_amount_minor WHERE org_id=$1 AND source_entry_id=$2")
        .bind(c.org_id.as_str())
        .bind(&scenario.race_target)
        .execute(reset.conn())
        .await?;
    reset.commit().await?;
    let mut restricted = c.clone();
    restricted.read_sensitive = false;
    for (actor, visible) in [(c, true), (&restricted, false), (other, false)] {
        let entry = query(
            reads,
            actor,
            "fin.journal_entry",
            json!({"entryId":scenario.sensitive_entry}),
        )
        .await?;
        assert_eq!(!entry.is_null(), visible);
        let mut tx = begin(pool, actor).await?;
        for (relation, minimum) in [
            ("fin_journal_line", 3),
            ("fin_journal_corr_pair", 2),
            ("rpt_rollup_account_day", 1),
            ("rpt_rollup_analytic_month", 1),
            ("rpt_rollup_corr_month", 1),
        ] {
            let sql = format!("SELECT count(*) FROM {relation} WHERE org_id=$1 AND entry_id=$2");
            let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(c.org_id.as_str())
                .bind(&scenario.sensitive_entry)
                .fetch_one(tx.conn())
                .await?;
            if visible {
                assert!(count >= minimum, "{relation}")
            } else {
                assert_eq!(count, 0, "{relation}")
            }
        }
        tx.rollback().await?;
    }
    let scope = query(
        reads,
        &restricted,
        "fin.trial_balance",
        json!({"currency":"RUB"}),
    )
    .await?;
    assert_ne!(scope, scenario.balance);
    for sql in [
        "UPDATE fin_journal_entry SET description=description",
        "DELETE FROM fin_journal_line",
        "DELETE FROM fin_entry_seal",
        "UPDATE fin_storno_ceiling SET cum_amount_minor=0",
        "INSERT INTO fin_posting_line SELECT * FROM fin_journal_line LIMIT 1",
        "INSERT INTO fin_journal_corr_pair SELECT * FROM fin_journal_corr_pair LIMIT 1",
    ] {
        let mut tx = begin(pool, c).await?;
        let error = sqlx::query(AssertSqlSafe(sql.to_owned()))
            .execute(tx.conn())
            .await
            .err()
            .ok_or("protected DML")?;
        assert!(
            error.to_string().contains("permission denied")
                || error.to_string().contains("SEALED")
                || error.to_string().contains("IMMUTABLE"),
            "{sql}: {error}"
        );
        tx.rollback().await?;
    }
    let mut tx = begin(pool, c).await?;
    let error = sqlx::query("INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES($1,1)")
        .bind(other.org_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("foreign write")?;
    assert!(error.to_string().contains("row-level security"));
    tx.rollback().await?;
    // The writer encounters the statutory lock after management admission. Closing rolls back both books.
    let mut closing = begin(admin, c).await?;
    sqlx::query("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES($1,'RSBU','2026-04','HARD_CLOSED',1,'close',1)").bind(c.org_id.as_str()).execute(closing.conn()).await?;
    let mut late = scenario.manual.clone();
    late["occurredOn"] = json!("2026-04-06");
    let post = command(
        bus,
        c,
        Call::new("ledger.post_manual_memo", "late-close", late),
    );
    let complete = async {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        closing.commit().await
    };
    let (result, commit) = tokio::join!(post, complete);
    commit?;
    assert!(result.err().is_some_and(|e| e.contains("period_closed")));
    assert_eq!(
        query(reads, c, "fin.trial_balance", json!({"currency":"RUB"})).await?,
        scenario.balance
    );
    let mut tx = begin(pool, c).await?;
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-late-close'",
    )
    .bind(c.org_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(receipts, 0);
    tx.rollback().await?;
    let mut tx = begin(admin, c).await?;
    let error = sqlx::query(
        "UPDATE fin_period_lock SET lock_epoch=lock_epoch WHERE org_id=$1 AND period_id='2026-04'",
    )
    .bind(c.org_id.as_str())
    .execute(tx.conn())
    .await
    .err()
    .ok_or("epoch must increase")?;
    assert!(error.to_string().contains("ERR_PERIOD_EPOCH"));
    tx.rollback().await?;
    let mut tx = begin(admin, c).await?;
    sqlx::query("INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash) VALUES($1,'VAT','2026-Q2','DECLARATION_FILED',1,$2,$3,$3)").bind(c.org_id.as_str()).bind(c.org_id.as_str()).bind("a".repeat(64)).execute(tx.conn()).await?;
    tx.commit().await?;
    let mut tx = begin(admin, c).await?;
    sqlx::query("UPDATE fin_period_lock SET lock_status='BFO_APPROVED_SEALED',lock_epoch=lock_epoch+1 WHERE org_id=$1 AND book_code='RSBU' AND period_id='2026-04'").bind(c.org_id.as_str()).execute(tx.conn()).await?;
    tx.commit().await?;
    let mut sealed = scenario.manual.clone();
    sealed["occurredOn"] = json!("2026-04-06");
    let denied = command(
        bus,
        c,
        Call::new("ledger.post_manual_memo", "sealed-bfo", sealed),
    )
    .await;
    assert!(denied.err().is_some_and(|e| e.contains("period_closed")));
    let mut filed = scenario.manual.clone();
    filed["vatPeriod"] = Value::from("2026-Q2");
    let denied = command(
        bus,
        c,
        Call::new("ledger.post_manual_memo", "filed-main", filed.clone()),
    )
    .await;
    assert!(denied.err().is_some_and(|e| e.contains("period_closed")));
    filed["vatSheetKind"] = Value::from("additional_sheet");
    command(
        bus,
        c,
        Call::new("ledger.post_manual_memo", "corrected-sheet", filed),
    )
    .await?;
    Ok(())
}

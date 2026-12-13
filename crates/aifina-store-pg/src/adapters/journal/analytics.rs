//! PostgreSQL report planning and execution on a routed TenantTx.
use crate::{PgStoreError, PlacementRouter, TenantPrologueCtx, TenantTx, begin_write_tx};
pub use aifina_analytics::turnover::VIEW;
use aifina_analytics::turnover::{COST, Group, cost_error};
use aifina_authz::{ReadAuditEntry, SensitivityLevel};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{QueryPage, QueryRequest};
use aifina_store_sqlite::adapters::journal::analytics::LedgerRead;
use serde_json::Value;
use sqlx::{Arguments, AssertSqlSafe, Row, postgres::PgArguments};

const ROLLUP: &str = include_str!("../../../sql/universal_journal/queries/analytics_turnover.sql");
fn statement(cube: bool) -> String {
    if cube {
        ROLLUP.replace("GROUP BY ROLLUP(", "GROUP BY CUBE(")
    } else {
        ROLLUP.to_owned()
    }
}
fn db(e: impl ToString) -> ProblemDetails {
    PgStoreError::Backend(e.to_string()).to_problem_details()
}
fn scan_rows(node: &Value) -> Result<u64, ProblemDetails> {
    if matches!(
        node["Relation Name"].as_str(),
        Some("rpt_bucket_delta" | "rpt_turnover_bucket")
    ) && !["Filter", "Index Cond", "Recheck Cond"].iter().any(|key| {
        node[*key]
            .as_str()
            .is_some_and(|condition| condition.contains("org_id"))
    }) {
        return Err(cost_error("unscoped turnover scan"));
    }
    let mut total = node["Plan Rows"]
        .as_u64()
        .ok_or_else(|| cost_error("missing Plan Rows"))?;
    if let Some(children) = node["Plans"].as_array() {
        for child in children {
            total = total
                .checked_add(scan_rows(child)?)
                .ok_or_else(|| cost_error("scan estimate overflow"))?;
        }
    }
    Ok(total)
}

async fn read(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    plan: &LedgerRead,
) -> Result<QueryPage, ProblemDetails> {
    let p = match plan {
        LedgerRead::Findings(q) => {
            return Ok(QueryPage {
                data: crate::adapters::month_close::query(tx.conn(), ctx, q.clone()).await?,
                next_cursor: None,
            });
        }
        LedgerRead::Report(report) => {
            return crate::adapters::reports::query(tx, ctx, report).await;
        }
        LedgerRead::Turnover(p) => p,
    };
    let org = ctx.org_id.as_str();
    let latest = sqlx::query_scalar(
        "SELECT coalesce(max(committed_seq),0) FROM fin_journal_sequence WHERE org_id=$1",
    )
    .bind(org)
    .fetch_one(tx.conn())
    .await
    .map_err(db)?;
    let seq = p.horizon(latest)?;
    if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
        let (partial, minor): (bool, Option<i64>) = sqlx::query_as(
            "SELECT partial_scope,sealed_minor FROM axioma.turnover_contour($1,$2,$3,$4,$5)",
        )
        .bind(&p.book)
        .bind(p.currency.as_str())
        .bind(&p.start)
        .bind(&p.end)
        .bind(seq)
        .fetch_one(tx.conn())
        .await
        .map_err(db)?;
        if partial {
            return p.partial_page(minor);
        }
    }
    let sql = statement(p.cube);
    let mut args = PgArguments::default();
    for s in [org, &p.book, p.currency.as_str(), &p.start, &p.end] {
        args.add(s).map_err(db)?;
    }
    args.add(seq).map_err(db)?;
    let explain_row = sqlx::query_with(
        AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")),
        args.clone(),
    )
    .fetch_one(tx.conn())
    .await
    .map_err(db)?;
    let explain: Value = serde_json::from_slice(
        explain_row
            .try_get_raw(0)
            .map_err(db)?
            .as_bytes()
            .map_err(db)?,
    )
    .map_err(db)?;
    COST.assess(1, 1, scan_rows(&explain[0]["Plan"])?)
        .map_err(cost_error)?;
    let rows: Vec<Group> = sqlx::query_as_with(AssertSqlSafe(sql), args)
        .fetch_all(tx.conn())
        .await
        .map_err(db)?;
    p.page(&ctx.org_id, seq, rows)
}

/// Route analytics reads through the normal consistency barrier or audited primary transaction.
pub(crate) async fn execute(
    router: &PlacementRouter,
    ctx: &TenantCtx,
    q: QueryRequest,
    timeout: u32,
) -> Result<QueryPage, ProblemDetails> {
    let lsn = q.filters["minWalLsn"].as_str().map(str::to_owned);
    let view = q.view_key.clone();
    let p = LedgerRead::compile(ctx, q)?;
    let route = router
        .resolve(ctx.org_id.as_str())
        .await
        .map_err(|e| e.to_problem_details())?;
    if let Some((path, key)) = router.sqlite_pod_for(&route.pod_id) {
        let ctx = ctx.clone();
        return tokio::task::spawn_blocking(move || {
            use crate::migration::snapshot_and_cdc_sqlite::{
                open_sqlite_migrator, open_sqlite_migrator_ro,
            };
            let query = |conn: &rusqlite::Connection| {
                aifina_store_sqlite::adapters::journal::analytics::verify_placement(
                    conn,
                    ctx.org_id.as_str(),
                    route.placement_epoch,
                )?;
                p.execute(conn, &ctx)
            };
            if ctx.read_sensitive {
                let mut writer = open_sqlite_migrator(&path, key.as_ref())
                    .map_err(|e| e.to_problem_details())?;
                let tx = writer
                    .conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(db)?;
                let page = query(&tx)?;
                tx.commit().map_err(db)?;
                Ok(page)
            } else {
                let conn = open_sqlite_migrator_ro(&path, key.as_ref())
                    .map_err(|e| e.to_problem_details())?;
                let tx = conn.unchecked_transaction().map_err(db)?;
                query(&tx)
            }
        })
        .await
        .map_err(db)?;
    }
    if ctx.read_sensitive {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::current_pg_sandbox_mode(),
        )
        .map_err(|e| e.to_problem_details())?;
        let mut tx = begin_write_tx(&route.rw_pool, &prologue)
            .await
            .map_err(|e| e.to_problem_details())?;
        let page = read(&mut tx, ctx, &p).await?;
        let audit = ReadAuditEntry {
            id: PrefixedUlid::generate("aud").map_err(db)?.to_string(),
            org_id: ctx.org_id.clone(),
            user_id: ctx.actor_id.to_string(),
            actor_kind: ctx.actor_kind,
            initiator_user_id: None,
            resource_type: "analytics".into(),
            resource_id: view,
            sensitivity: SensitivityLevel::SensitiveArticle,
            occurred_at_ms: jiff::Timestamp::now().as_millisecond(),
            channel: "semantic_query".into(),
            row_count: i64::try_from(page.data["rows"].as_array().map_or(0, Vec::len))
                .map_err(db)?,
        };
        let audit_error = || {
            ProblemDetails::from_code(
                "aifina.analytics.audit_obligation_failed",
                "Analytics read audit failed",
            )
            .with_status(503)
        };
        crate::insert_authz_read_audit_in_tx(&mut tx, &audit)
            .await
            .map_err(|_| audit_error())?;
        tx.commit().await.map_err(|e| match e {
            PgStoreError::Backend(_) => audit_error(),
            other => other.to_problem_details(),
        })?;
        return Ok(page);
    }
    let actor = ctx.clone();
    let (page, _) = router
        .execute_consistent_read(
            ctx,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
            lsn.as_deref(),
            timeout,
            move |tx| {
                Box::pin(async move { read(tx, &actor, &p).await.map_err(PgStoreError::Metadata) })
            },
        )
        .await
        .map_err(|e| e.to_problem_details())?;
    Ok(page)
}

/// Publish one batch for a placed organization under its normal write-admission fence.
pub async fn compact(
    router: &PlacementRouter,
    tenant: String,
    org: String,
    epoch: i64,
) -> Result<(), PgStoreError> {
    let route = router.resolve(&org).await?;
    if let Some((path, key)) = router.sqlite_pod_for(&route.pod_id) {
        return tokio::task::spawn_blocking(move || {
            let mut writer = crate::migration::snapshot_and_cdc_sqlite::open_sqlite_migrator(
                &path,
                key.as_ref(),
            )?;
            let tx = writer
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(super::migration::backend)?;
            aifina_store_sqlite::adapters::journal::analytics::compact_placed(&tx, &org, epoch)
                .map_err(PgStoreError::Metadata)?;
            tx.commit().map_err(super::migration::backend)
        })
        .await
        .map_err(super::migration::backend)?;
    }
    let ctx = TenantPrologueCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: "sys:rollup".into(),
        active_persona: "sys.worker".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: epoch,
    };
    let mut tx = begin_write_tx(&route.rw_pool, &ctx).await?;
    sqlx::query("SELECT axioma.compact_turnover()")
        .execute(tx.conn())
        .await
        .map_err(super::migration::backend)?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn analytics_smoke_plans_are_scoped_and_costed() {
        for (cube, grouping) in [(true, "CUBE"), (false, "ROLLUP")] {
            let sql = statement(cube);
            assert!(sql.contains(&format!(
                "GROUP BY {grouping}(period_id,account_version_id)"
            )));
            assert!(sql.contains("GROUPING(period_id,account_version_id)"));
            assert_eq!(sql.matches("org_id=$1").count(), 2);
            assert_eq!(sql.matches("committed_seq<=$6").count(), 2);
        }
        for (estimate, cells, accepted) in [
            (999_999, 4999, true),
            (1_000_000, 5000, true),
            (1_000_001, 5000, false),
            (1_000_000, 5001, false),
        ] {
            let plan = serde_json::json!({"Plan Rows":1,"Plans":[{"Plan Rows":estimate-1}]});
            let rows = scan_rows(&plan).expect("plan");
            assert_eq!(rows, estimate);
            let result = COST.assess(cells, 1, rows);
            if accepted {
                assert!(result.is_ok());
            } else {
                assert_eq!(result, Err("ERR_QUERY_COST"));
            }
        }
        assert_eq!(COST.assess(u64::MAX, 2, 1), Err("ERR_QUERY_COST"));
        for node in [
            serde_json::json!({"Plan Rows":u64::MAX,"Plans":[{"Plan Rows":1}]}),
            serde_json::json!({"Plan Rows":1,"Plans":[{}]}),
            serde_json::json!({"Plan Rows":1,"Node Type":"Seq Scan","Relation Name":"rpt_bucket_delta","Filter":"book_code = 'MGMT'"}),
            serde_json::json!({"Plan Rows":1,"Node Type":"Index Scan","Relation Name":"rpt_turnover_bucket","Index Cond":"period_id = $1"}),
        ] {
            let error = scan_rows(&node).expect_err("invalid estimate");
            assert_eq!(
                (error.status, error.code.as_str()),
                (422, "aifina.analytics.cost_ceiling_exceeded")
            );
        }
    }
}

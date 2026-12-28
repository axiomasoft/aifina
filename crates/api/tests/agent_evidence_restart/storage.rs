//! Inspect schema and effects independently of the MCP response.
use super::*;
use aifina_store_pg::{TenantPrologueCtx, begin_write_tx};

const FK:&str="SELECT t.relname||':'||pg_get_constraintdef(c.oid)||':'||c.convalidated||':'||has_table_privilege('axioma_app',t.oid,'INSERT')
    FROM pg_constraint c JOIN pg_class t ON t.oid=c.conrelid WHERE c.contype='f'
    AND t.relname IN ('agt_session','agt_run','agt_events') ORDER BY 1";

async fn check(db: &PgPool, org: &str) -> Check {
    let rows: Vec<String> = sqlx::query_scalar(HISTORY).bind(org).fetch_all(db).await?;
    assert_eq!(rows, [OLD]);
    Ok(())
}
pub(super) async fn upgrade(pg: &TestPg19, contexts: &[&TenantCtx]) -> Check<PgPool> {
    let fresh = journal_host::initialize(pg, &[]).await?;
    let reference: Vec<String> = sqlx::query_scalar(FK).fetch_all(&fresh).await?;
    assert_eq!(reference.len(), 4);
    assert!(
        reference
            .iter()
            .any(|k| k.contains("REFERENCES agt_confirmation_tokens(org_id, run_id, id)"))
    );
    sqlx::query("CREATE DATABASE evidence_history")
        .execute(&fresh)
        .await?;
    fresh.close().await;
    let dsn = pg.dsn(UPGRADED, "postgres", "metadata_admin");
    let admin = PgPool::connect(&dsn).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        aifina_store_pg::PG19_SDK_BASELINE_TABLES_RLS_SQL,
        "ALTER TABLE agt_events DROP COLUMN confirmation_id, DROP COLUMN hitl_decision",
    ] {
        sqlx::raw_sql(ddl).execute(&admin).await?;
    }
    let ctx = contexts[0];
    let org = ctx.org_id.as_str();
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1)").execute(&admin).await?;
    sqlx::query(COMPANY)
        .bind(org)
        .bind(ctx.tenant_id.as_str())
        .execute(&admin)
        .await?;
    for sql in HISTORIC {
        sqlx::query(sql).bind(org).execute(&admin).await?;
    }
    check(&admin, org).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        check(&admin, org).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>(FK)
                .fetch_all(&admin)
                .await?,
            reference
        );
        let nulls:i64=sqlx::query_scalar("SELECT count(*) FROM agt_events WHERE org_id=$1 AND confirmation_id IS NULL AND hitl_decision IS NULL").bind(org).fetch_one(&admin).await?;
        assert_eq!(nulls, 1);
    }
    for c in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    admin.close().await;
    let admin = PgPool::connect(&dsn).await?;
    check(&admin, org).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(FK)
            .fetch_all(&admin)
            .await?,
        reference
    );
    Ok(admin)
}

fn state(err: sqlx::Error, code: &str) {
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(code),
        "{err}"
    );
}

pub(super) async fn isolation(pool: &PgPool, contexts: &[&TenantCtx]) -> Check {
    let org = contexts[0].org_id.as_str();
    let prologue = |ctx: &TenantCtx| TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false);
    let mut tx = begin_write_tx(pool, &prologue(contexts[0])?).await?;
    let paired:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class t WHERE relnamespace='public'::regnamespace
        AND relname IN ('agt_session','agt_run','agt_events','agt_taint_envelope','cllm_metering_records','custody_blob')
        AND current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE') AND relrowsecurity AND relforcerowsecurity AND row_security_active(t.oid)
        AND has_table_privilege('axioma_app',t.oid,'SELECT') AND has_table_privilege('axioma_app',t.oid,'INSERT')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='RESTRICTIVE' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')").fetch_one(tx.conn()).await?;
    assert_eq!(paired, 6);
    let grants:(bool,bool)=sqlx::query_as("SELECT has_table_privilege(current_user,'agt_session','UPDATE'),has_table_privilege(current_user,'agt_events','UPDATE')").fetch_one(tx.conn()).await?;
    assert_eq!(grants, (true, false));
    let err = sqlx::query(ORPHAN_CONFIRMATION)
        .bind(org)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("orphan confirmation")?;
    state(err, "23503");
    tx.rollback().await?;
    for c in contexts {
        let own = c.org_id.as_str() == org;
        let mut tx = begin_write_tx(pool, &prologue(c)?).await?;
        let rows: Vec<i64> = sqlx::query_scalar(
            "SELECT ARRAY[
            (SELECT count(*) FROM agt_session WHERE org_id=$1),
            (SELECT count(*) FROM agt_run WHERE org_id=$1),
            (SELECT count(*) FROM agt_events WHERE org_id=$1),
            (SELECT count(*) FROM agt_taint_envelope WHERE org_id=$1),
            (SELECT count(*) FROM cllm_metering_records WHERE org_id=$1),
            (SELECT count(*) FROM custody_blob WHERE org_id=$1)]",
        )
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
        if own {
            assert_eq!(rows[..5], [2, 3, 3, 1, 2]);
            assert!(rows[5] >= 1);
        } else {
            assert_eq!(rows, [0; 6]);
        }
        let n=sqlx::query("UPDATE agt_session SET is_tainted=TRUE WHERE org_id=$1 AND id='ses_01J00000000000000000000003'").bind(org).execute(tx.conn()).await?.rows_affected();
        assert_eq!(n, u64::from(own));
        tx.rollback().await?;
        if !own {
            for (target, code) in [(org, "42501"), (c.org_id.as_str(), "23503")] {
                let mut tx = begin_write_tx(pool, &prologue(c)?).await?;
                let e = sqlx::query(INSERT)
                    .bind(target)
                    .bind("evt_01J00000000000000000000009")
                    .bind("{}")
                    .bind("{}")
                    .bind("{}")
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("foreign insert")?;
                state(e, code);
                tx.rollback().await?;
            }
        }
    }
    for axis in 0..3 {
        for delta in [-1, 0, 1] {
            let [a, b, c] = boundary(axis, delta)?;
            let mut tx = begin_write_tx(pool, &prologue(contexts[0])?).await?;
            let result = sqlx::query(INSERT)
                .bind(org)
                .bind("evt_01J00000000000000000000009")
                .bind(a)
                .bind(b)
                .bind(c)
                .execute(tx.conn())
                .await;
            if delta == 1 {
                state(result.err().ok_or("oversized event")?, "23514");
            } else {
                assert_eq!(result?.rows_affected(), 1);
            }
            tx.rollback().await?;
        }
    }
    Ok(())
}

pub(super) async fn observe(admin: &PgPool, org: &str, winners: i64) -> Check<Vec<u8>> {
    let counts:Vec<i64>=sqlx::query_scalar("SELECT ARRAY[
        (SELECT count(*) FROM agt_events WHERE org_id=$1 AND tool_name<>'history'),
        (SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND command_type='agent.record_tool_result'),
        (SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='agent.record_tool_result'),
        (SELECT count(*) FROM cllm_metering_records WHERE org_id=$1 AND state='settled'),
        (SELECT count(*) FROM agt_events e JOIN cmd_receipt c ON c.org_id=e.org_id AND c.idempotency_key=e.metadata::jsonb->>'request'
         JOIN sys_outbox o ON o.org_id=e.org_id AND o.topic=c.command_type AND o.payload_jcs::jsonb->>'fingerprint'=e.metadata::jsonb->>'fingerprint'
         WHERE e.org_id=$1 AND c.status='COMPLETED' AND c.result_json::jsonb->'toolResult'=e.result::jsonb)]").bind(org).fetch_one(admin).await?;
    assert_eq!(counts, [winners; 5]);
    let (result,cipher):(String,Vec<u8>)=sqlx::query_as("SELECT e.result,v.pii_surrogate_vault_cipher FROM agt_events e JOIN agt_run r ON (r.org_id,r.id)=(e.org_id,e.run_id)
        JOIN agt_taint_envelope v ON (v.org_id,v.session_id)=(r.org_id,r.session_id) WHERE e.org_id=$1 AND e.tool_name=$2").bind(org).bind(PREVIEW).fetch_one(admin).await?;
    assert_eq!(result, EXCESS);
    assert!(cipher.len() > 40);
    Ok(cipher)
}

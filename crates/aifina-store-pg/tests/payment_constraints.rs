//! Inspect upgraded and fresh PG19 payment constraints through the application role.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Use the shared bank parent seed only")]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "support/pg_databases.rs"]
mod pg_databases;
#[path = "../../aifina-store-sqlite/tests/support/payment_shapes.rs"]
mod shapes;
pub mod support;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, TenantPrologueCtx,
    adapters::tax, apply_data_plane_p23_migrations, begin_write_tx,
};
use pg_databases::TestDatabases;
use shapes::*;
use sqlx::{AssertSqlSafe, PgPool};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

fn scope(org: &str, tenant: &str) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: org.into(),
        tenant_id: tenant.into(),
        actor_id: aifina_core::ActorId::from_parts(1, 0, 3).to_string(),
        active_persona: "builtin.chief_accountant".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}
fn state(error: sqlx::Error, want: &str) {
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(want),
        "{error}"
    );
}

#[tokio::test]
async fn payment_checks_after_upgrade_and_pool_restart() -> Test {
    for (name, old) in [("deployed", true), ("current_release", false)] {
        let pg = TestDatabases::create("payment-constraints", name, None, async |_| Ok(())).await?;
        let admin = pg.superuser(pg.src_db).await?;
        if old {
            let table = predecessor(include_bytes!(
                "../sql/finbridge/tests/installed_receipts.zip"
            ))?;
            let start = PG19_SDK_BASELINE_TABLES_RLS_SQL
                .find("CREATE TABLE IF NOT EXISTS public.bnk_payment_order_58n (")
                .ok_or("missing table")?;
            let (before, tail) = PG19_SDK_BASELINE_TABLES_RLS_SQL.split_at(start);
            let (_, after) = tail.split_once(';').ok_or("missing table terminator")?;
            let baseline = format!("{before}{table}{after}");
            for ddl in [
                PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
                &baseline,
                DATA_PLANE_IDEMPOTENCY_DDL_SQL,
                ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
            ] {
                sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
            }
        } else {
            apply_dp_ddl(&admin).await?;
        }
        let sibling = "org_01J00000000000000000000002";
        let other = "org_01J00000000000000000000003";
        let foreign = "ten_01J00000000000000000000002";
        for (org, ten) in [(ORG, TENANT), (sibling, TENANT), (other, foreign)] {
            seed_pg_org_and_accounts(&admin, ten, org, 1, "ACTIVE", false).await?;
        }
        let dsn = pg.dsn(name, "aifina_runtime", "aifina_rt_pw");
        let pool = PgPool::connect(&dsn).await?;
        let owner = scope(ORG, TENANT);
        let mut tx = begin_write_tx(&pool, &owner).await?;
        sqlx::raw_sql(AssertSqlSafe(bank_day::parents(ORG)))
            .execute(tx.conn())
            .await?;
        sqlx::query(INSERT).execute(tx.conn()).await?;
        if old {
            sqlx::query(LEGACY_BAD).execute(tx.conn()).await?;
        }
        tx.commit().await?;
        if old {
            let err = apply_data_plane_p23_migrations(&admin)
                .await
                .expect_err("bad predecessor");
            assert!(err.to_string().contains("payment_requisites"), "{err}");
            let mut tx = begin_write_tx(&pool, &owner).await?;
            assert_eq!(
                sqlx::query(REPAIR)
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                1
            );
            tx.commit().await?;
            apply_data_plane_p23_migrations(&admin).await?;
        }
        pool.close().await;
        tax::migrate(&admin).await?;
        admin.close().await;
        let pool = PgPool::connect(&dsn).await?;
        let mut tx = begin_write_tx(&pool, &owner).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(PRESERVED)
                .fetch_one(tx.conn())
                .await?,
            1
        );
        assert!(sqlx::query_scalar::<_,bool>("SELECT relrowsecurity AND relforcerowsecurity AND row_security_active(oid) FROM pg_class WHERE oid='bnk_payment_order_58n'::regclass").fetch_one(tx.conn()).await?);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pg_policy WHERE polrelid='bnk_payment_order_58n'::regclass AND polroles=ARRAY['axioma_app'::regrole::oid] AND ((NOT polpermissive AND polcmd='*') OR (polpermissive AND polcmd IN ('r','a','w')))").fetch_one(tx.conn()).await?,4);
        for (fields, valid) in VALID
            .iter()
            .map(|s| (s, true))
            .chain(INVALID.iter().map(|s| (s, false)))
        {
            sqlx::query("SAVEPOINT probe").execute(tx.conn()).await?;
            let result = sqlx::query(AssertSqlSafe(format!(
                "UPDATE bnk_payment_order_58n SET {fields}"
            )))
            .execute(tx.conn())
            .await;
            if valid {
                assert_eq!(result?.rows_affected(), 1);
            } else {
                state(result.expect_err(fields), "23514");
            }
            sqlx::query("ROLLBACK TO probe").execute(tx.conn()).await?;
        }
        state(
            sqlx::query(WRONG_ACCOUNT)
                .execute(tx.conn())
                .await
                .expect_err("foreign key"),
            "23503",
        );
        tx.rollback().await?;
        let ctx = aifina_core::TenantCtx {
            org_id: ORG.parse()?,
            tenant_id: TENANT.parse()?,
            actor_id: owner.actor_id.parse()?,
            actor_kind: aifina_core::ActorKind::Human,
            session_id: aifina_core::SessionId::from_parts(1, 0, 4),
            active_role_id: owner.active_persona.clone(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let mut tx = begin_write_tx(&pool, &owner).await?;
        for edit in bank_day::edits() {
            let e = tax::command(
                tx.conn(),
                &ctx,
                edit.key,
                &edit.body,
                &edit.idempotency,
                1000,
            )
            .await
            .expect_err("edited unified order");
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.bank.payment_58n_invalid")
            );
        }
        let mut enp = bank_day::order(true);
        enp.body["form"]["orderId"] = serde_json::json!("pay_01J00000000000000000000044");
        for (call, expected) in [
            (
                enp,
                r#"{"aggregateId":"pay_01J00000000000000000000044","status":"DRAFT"}"#,
            ),
            (
                bank_day::order(false),
                r#"{"aggregateId":"pay_01J00000000000000000000043","status":"DRAFT"}"#,
            ),
        ] {
            assert_eq!(
                tax::command(
                    tx.conn(),
                    &ctx,
                    call.key,
                    &call.body,
                    &call.idempotency,
                    1000
                )
                .await?,
                expected
            );
        }
        tx.commit().await?;
        for c in [scope(sibling, TENANT), scope(other, foreign)] {
            let mut tx = begin_write_tx(&pool, &c).await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM bnk_payment_order_58n")
                    .fetch_one(tx.conn())
                    .await?,
                0
            );
            assert_eq!(
                sqlx::query(REPAIR)
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                0
            );
            state(
                sqlx::query(INSERT)
                    .execute(tx.conn())
                    .await
                    .expect_err("tenant fence"),
                "42501",
            );
            tx.rollback().await?;
        }
        pool.close().await;
    }
    Ok(())
}

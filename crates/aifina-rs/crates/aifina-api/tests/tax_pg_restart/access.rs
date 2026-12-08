//! Query each tax table under both runtime policies using the real eight-GUC prologue.
use aifina_core::TenantCtx;
use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
use sqlx::{AssertSqlSafe, PgPool};

pub(super) async fn seal(
    pool: &PgPool,
    owner: &TenantCtx,
    post: impl Future<Output = Result<(String, bool), String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(owner, 1, false)?;
    let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(p)).await?;
    assert_eq!(
        sqlx::query(aifina_testkit::tax_scenario::SEAL)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        1
    );
    let sealer: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(tx.conn())
        .await?;
    let wait_for_contention = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(sealer)
        .fetch_one(pool)
        .await?
        {}
        Ok::<(), sqlx::Error>(())
    };
    let finish_seal = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), wait_for_contention).await??;
        tx.commit().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let (closed, posted) = tokio::join!(finish_seal, post);
    closed?;
    assert!(
        matches!(posted, Err(ref e) if e.contains("aifina.tax.period_locked")),
        "{posted:?}"
    );
    Ok(())
}

pub(super) async fn verify(
    pool: &PgPool,
    owner: &TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let foreign = super::ctx();
    for role in ["axioma_app", "axioma_ledger_guard"] {
        for ctx in [owner, &foreign] {
            let p = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
            let mut tx = TenantTx::begin(pool, TenantTxPrologue::read(p)).await?;
            sqlx::query(AssertSqlSafe(format!("SET LOCAL ROLE {role}")))
                .execute(tx.conn())
                .await?;
            for table in aifina_schema_gen::tax_tables::tax_tables() {
                if table.name == "tax_jurisdiction" {
                    continue;
                }
                let query = format!("SELECT COUNT(*) FROM public.{} WHERE org_id=$1", table.name);
                let count: i64 = sqlx::query_scalar(AssertSqlSafe(query))
                    .bind(owner.org_id.as_str())
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(
                    count > 0,
                    ctx.org_id == owner.org_id,
                    "{} under {role}",
                    table.name
                );
            }
            tx.rollback().await?;
        }
        for table in aifina_schema_gen::tax_tables::tax_tables() {
            let p = TenantPrologueCtx::from_verified_tenant_ctx(owner, 1, false)?;
            let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(p)).await?;
            sqlx::query(AssertSqlSafe(format!("SET LOCAL ROLE {role}")))
                .execute(tx.conn())
                .await?;
            let result = if table.name == "tax_jurisdiction" {
                sqlx::query("INSERT INTO tax_jurisdiction SELECT * FROM tax_jurisdiction")
                    .execute(tx.conn())
                    .await
            } else {
                let name = table.name;
                let cols = table
                    .columns
                    .iter()
                    .map(|c| {
                        if c.name == "org_id" {
                            "CAST($1 AS TEXT)"
                        } else {
                            c.name
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "INSERT INTO public.{name} SELECT {cols} FROM public.{name} WHERE org_id=$2 LIMIT 1"
                );
                sqlx::query(AssertSqlSafe(sql))
                    .bind(foreign.org_id.as_str())
                    .bind(owner.org_id.as_str())
                    .execute(tx.conn())
                    .await
            };
            assert!(
                result.is_err(),
                "foreign write permitted on {} under {role}",
                table.name
            );
            tx.rollback().await?;
        }
    }
    let p = TenantPrologueCtx::from_verified_tenant_ctx(owner, 1, false)?;
    for &statement in super::tax_guards::IMMUTABLE {
        let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(p.clone())).await?;
        sqlx::query("SET LOCAL ROLE axioma_app")
            .execute(tx.conn())
            .await?;
        let err = sqlx::query(statement)
            .execute(tx.conn())
            .await
            .err()
            .ok_or(statement)?;
        if statement.starts_with("INSERT INTO tax_ledger_entry") {
            assert!(
                err.to_string().contains("aifina.tax.period_locked"),
                "{err}"
            );
        }
        tx.rollback().await?;
    }
    Ok(())
}

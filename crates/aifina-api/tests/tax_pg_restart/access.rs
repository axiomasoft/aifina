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

async fn role_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantCtx,
    role: &str,
    write: bool,
) -> Result<TenantTx<'a>, Box<dyn std::error::Error>> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
    let pr = if write {
        TenantTxPrologue::write(p)
    } else {
        TenantTxPrologue::read(p)
    };
    let mut tx = TenantTx::begin(pool, pr).await?;
    sqlx::query(AssertSqlSafe(format!("SET LOCAL ROLE {role}")))
        .execute(tx.conn())
        .await?;
    Ok(tx)
}

pub(super) async fn verify(
    pool: &PgPool,
    owner: &TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let foreign = super::ctx();
    let tables = aifina_schema_gen::tax_tables::tax_tables();
    for role in ["axioma_app", "axioma_ledger_guard"] {
        for ctx in [owner, &foreign] {
            let mut tx = role_tx(pool, ctx, role, false).await?;
            for table in &tables {
                if table.name == "tax_jurisdiction" {
                    continue;
                }
                let q = format!("SELECT COUNT(*) FROM public.{} WHERE org_id=$1", table.name);
                let n: i64 = sqlx::query_scalar(AssertSqlSafe(q))
                    .bind(owner.org_id.as_str())
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(
                    n > 0,
                    ctx.org_id == owner.org_id,
                    "{} under {role}",
                    table.name
                );
            }
            tx.rollback().await?;
        }
        for table in &tables {
            let mut tx = role_tx(pool, owner, role, true).await?;
            let res = if table.name == "tax_jurisdiction" {
                sqlx::query("INSERT INTO tax_jurisdiction SELECT * FROM tax_jurisdiction")
                    .execute(tx.conn())
                    .await
            } else {
                let cols: Vec<_> = table
                    .columns
                    .iter()
                    .map(|c| {
                        if c.name == "org_id" {
                            "CAST($1 AS TEXT)"
                        } else {
                            c.name
                        }
                    })
                    .collect();
                let sql = format!(
                    "INSERT INTO public.{} SELECT {} FROM public.{} WHERE org_id=$2 LIMIT 1",
                    table.name,
                    cols.join(","),
                    table.name
                );
                sqlx::query(AssertSqlSafe(sql))
                    .bind(foreign.org_id.as_str())
                    .bind(owner.org_id.as_str())
                    .execute(tx.conn())
                    .await
            };
            assert!(
                res.is_err(),
                "foreign write permitted on {} under {role}",
                table.name
            );
            tx.rollback().await?;
        }
        let mut tx = role_tx(pool, owner, role, true).await?;
        let global_ins = sqlx::query("INSERT INTO public.tax_rule(id,org_id,created_at,rule_key,tax_code,valid_from,recorded_at,applicability,date_basis,rate_num,rate_den,rounding_mode,legal_source_id,content_package_id) VALUES('tax_01J00000000000000000000999',NULL,1,'g','g','2020-01-01',1,'all','economic_date',1,10,'HALF_UP','tax_01J00000000000000000000999','tax_01J00000000000000000000999')").execute(tx.conn()).await;
        assert!(
            global_ins.is_err(),
            "global catalog insert permitted under {role}"
        );
        tx.rollback().await?;
    }
    for &s in super::tax_guards::IMMUTABLE {
        let mut tx = role_tx(pool, owner, "axioma_app", true).await?;
        let err = sqlx::query(s).execute(tx.conn()).await.err().ok_or(s)?;
        if s.starts_with("INSERT INTO tax_ledger_entry") {
            assert!(
                err.to_string().contains("aifina.tax.period_locked"),
                "{err}"
            );
        }
        tx.rollback().await?;
    }
    Ok(())
}

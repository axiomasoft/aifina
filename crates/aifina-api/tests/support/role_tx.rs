//! Exercise the real scoped transaction under an explicit database role.
use aifina_core::TenantCtx;
use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
use sqlx::{AssertSqlSafe, PgPool};

pub(super) async fn role_tx<'a>(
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

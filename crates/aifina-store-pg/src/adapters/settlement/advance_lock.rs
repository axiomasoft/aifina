//! Signed Sibling settlement events on the admitted tenant transaction.
use super::PgSettlementRepository;
use crate::{TenantTx, adapters::tax::transaction::Transaction};
use aifina_bridges::sibling::{advance_lock::TOPIC, deal::invalid, uuid_v7};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_store_sqlite::adapters::settlement::advance_lock;
use aifina_tax::ports::TaxStorePort;

pub(super) async fn write(
    repo: &mut PgSettlementRepository<'_>,
    raw: &str,
    result: &str,
) -> Result<(), ProblemDetails> {
    let Some(mut advance) =
        advance_lock::posted(&mut Transaction(repo.conn), repo.ctx, raw, result).await?
    else {
        return Ok(());
    };
    let at = advance
        .payment_date
        .to_utc_midnight_ms()
        .map_err(super::db_err)?;
    let ctx = repo.ctx;
    let rows = sqlx::query_as(aifina_store_sqlite::adapters::sibling::identity::LINK_SQL)
        .bind(ctx.org_id.as_str())
        .bind("deal")
        .bind(&advance.deal)
        .bind(at)
        .bind(&advance.external_system)
        .bind(ctx.tenant_id.as_str())
        .fetch_all(&mut *repo.conn)
        .await
        .map_err(super::pg_err)?;
    advance_lock::bind_deal(ctx, &mut advance, rows, at)?;
    let event = aifina_bridges::sibling::advance_lock::project(repo, advance, repo.now_ms).await?;
    let envelope = event.signed(&advance_lock::signing_key()?)?;
    let deal = event.deal_uuid.to_string();
    let org = ctx.org_id.as_str();
    Transaction(repo.conn)
        .lock(org, &format!("sibling/{deal}"))
        .await?;
    let count = sqlx::query(advance_lock::APPEND)
        .bind(org)
        .bind(ctx.tenant_id.as_str())
        .bind(event.event_id.as_str())
        .bind(repo.now_ms)
        .bind(TOPIC)
        .bind(deal)
        .bind(envelope)
        .execute(&mut *repo.conn)
        .await
        .map_err(super::pg_err)?
        .rows_affected();
    if count != 1 {
        return Err(invalid("payment outbox scope mismatch"));
    }
    Ok(())
}

/// Read pending push deliveries or the full cursor history on the admitted tenant transaction.
pub async fn page(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    deal: &str,
    after: i64,
    pending_only: bool,
) -> Result<Vec<(i64, String)>, ProblemDetails> {
    uuid_v7(deal)?;
    sqlx::query_as(advance_lock::PAGE)
        .bind(ctx.org_id.as_str())
        .bind(ctx.tenant_id.as_str())
        .bind(deal)
        .bind(TOPIC)
        .bind(after)
        .bind(&ctx.visible_direction_ids)
        .bind(ctx.read_sensitive)
        .bind(pending_only)
        .fetch_all(tx.conn())
        .await
        .map_err(super::pg_err)
}

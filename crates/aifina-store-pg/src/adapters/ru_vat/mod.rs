//! PostgreSQL 19 RU VAT 2026 operational books, `76.AV` coordinator, Stage 6V WASM, and migrations.

pub(crate) mod driver;
mod migration;
pub(crate) mod stage_6v;

pub use aifina_store_sqlite::engines::vat::dispatch::{command_ability, query_ability};
pub use migration::migrate;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::QueryPage;
use aifina_store_sqlite::engines::vat::RuAdvanceVat76Coordinator;
use aifina_store_sqlite::engines::vat::codec::map_db_error;
use aifina_store_sqlite::engines::vat::row_codec::query_view;
use aifina_store_sqlite::engines::vat::sql_repo::SqlRuVatRepo;
use serde_json::Value;
use sqlx::PgConnection;

pub(crate) use driver::PgVatDriver;

/// Dispatches a registered `ru.vat.*` command inside the caller's admitted PostgreSQL `TenantTx`.
pub async fn command(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    let Some(ability) = command_ability(key) else {
        return Ok(None);
    };
    aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
    crate::adapters::tax::verify_org(conn, ctx)
        .await
        .map_err(|e| e.to_problem_details())?;
    if key == "ru.vat.advance.clear"
        && let Some(doc) = payload["sourceDocId"].as_str()
        && sqlx::query_scalar::<_, bool>(aifina_store_sqlite::adapters::finbridge::ISSUED_SHIPMENT)
            .bind(ctx.tenant_id.as_str())
            .bind(ctx.org_id.as_str())
            .bind(doc)
            .fetch_one(&mut *conn)
            .await
            .map_err(map_db_error)?
    {
        return Err(aifina_store_sqlite::adapters::finbridge::issued_shipment_conflict());
    }
    let raw = canonicalize_jcs_string(payload).map_err(map_db_error)?;
    let mut repo = SqlRuVatRepo(PgVatDriver::with_ctx(conn, ctx, idempotency));
    aifina_store_sqlite::engines::vat::dispatch::dispatch(
        &mut repo,
        &ctx.org_id,
        key,
        &raw,
        idempotency,
        now_ms,
    )
    .await
}

/// Executes a registered `ru.vat.*` semantic query inside a tenant-scoped PG read transaction.
pub async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(key), false)?;
    crate::adapters::tax::verify_org(conn, ctx)
        .await
        .map_err(|e| e.to_problem_details())?;
    let mut drv = PgVatDriver::with_ctx(conn, ctx, "");
    Ok(QueryPage {
        data: query_view(&mut drv, key, filters).await?,
        next_cursor: None,
    })
}

/// Loads [`RuAdvanceVat76Coordinator`] from the active installed RU VAT pack if present.
pub(crate) async fn load_optional_ru_coordinator(
    conn: &mut PgConnection,
    org: &str,
) -> Result<Option<RuAdvanceVat76Coordinator>, ProblemDetails> {
    match stage_6v::load_optional_ru_pack_config(conn, org).await? {
        Some(pack) => RuAdvanceVat76Coordinator::from_pack(&pack).map(Some),
        None => Ok(None),
    }
}

impl aifina_store_sqlite::engines::usn::UsnStore for super::tax::transaction::Transaction<'_> {
    async fn purchase_claim(
        &mut self,
        ctx: &TenantCtx,
        raw: &str,
        key: &str,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        let mut repo = SqlRuVatRepo(PgVatDriver::with_ctx(self.0, ctx, key));
        let claim = aifina_store_sqlite::engines::vat::dispatch::dispatch(
            &mut repo,
            &ctx.org_id,
            "ru.vat.purchase_book.claim",
            raw,
            key,
            now,
        );
        claim
            .await?
            .ok_or_else(|| map_db_error("missing VAT claim handler"))?;
        Ok(())
    }
}

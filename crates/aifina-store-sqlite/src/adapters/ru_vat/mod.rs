//! SQLite 3.54+ STRICT RU VAT 2026 operational books, `76.AV` coordinator, Stage 6V WASM, and migrations.

pub(crate) mod driver;
mod migration;
pub(crate) mod stage_6v;
#[cfg(test)]
mod upgrade_tests;

pub use aifina_pack_ru_connector::vat::dispatch::{command_ability, query_ability};
pub use migration::migrate;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_pack_ru_connector::vat::RuAdvanceVat76Coordinator;
use aifina_pack_ru_connector::vat::codec::map_db_error as db_err;
use aifina_pack_ru_connector::vat::row_codec::query_view;
use aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo;
use aifina_ports::QueryPage;
use futures_util::FutureExt;
use rusqlite::Connection;
use serde_json::Value;

pub(crate) use driver::SqliteVatDriver;

/// Dispatches a registered `ru.vat.*` command inside the caller's active `LocalImmediateTx`.
pub fn command(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    let Some(ability) = command_ability(key) else {
        return Ok(None);
    };
    if conn.is_autocommit() {
        return Err(db_err("active transaction required"));
    }
    aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), true)?;
    if key == "ru.vat.advance.clear"
        && let Some(doc) = payload["sourceDocId"].as_str()
        && conn
            .query_row(
                super::finbridge::ISSUED_SHIPMENT,
                [ctx.tenant_id.as_str(), ctx.org_id.as_str(), doc],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
    {
        return Err(super::finbridge::issued_shipment_conflict());
    }
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = SqlRuVatRepo(SqliteVatDriver::with_ctx(conn, ctx, idempotency));
    let res = aifina_pack_ru_connector::vat::dispatch::dispatch(
        &mut repo,
        &ctx.org_id,
        key,
        &raw,
        idempotency,
        now_ms,
    )
    .now_or_never()
    .ok_or_else(|| db_err("unexpected asynchronous storage call"))??;
    if let Some(ref result) = res {
        let item: Value = serde_json::from_str(result).map_err(db_err)?;
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            rusqlite::params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                item["aggregateId"].as_str(),
                result
            ],
        )
        .map_err(db_err)?;
    }
    Ok(res)
}

/// Register the authenticated rounded-zero capture on the existing local writer.
pub async fn register_rounded_advance(
    conn: &Connection,
    ctx: &TenantCtx,
    capture: &aifina_pack_ru_connector::vat::rounded_advance::RoundedAdvanceCapture<'_>,
    now_ms: i64,
) -> Result<aifina_pack_ru_connector::vat::rounded_advance::RegisteredAdvance, ProblemDetails> {
    super::settlement::locks::verify_writer_lock(conn)?;
    let mut repo = SqlRuVatRepo(SqliteVatDriver::with_ctx(
        conn,
        ctx,
        &capture.fact.details().source_fact_ref,
    ));
    repo.register_rounded_advance(ctx, capture, now_ms, true)
        .await
}

/// Executes a registered `ru.vat.*` semantic query inside a standalone SQLite read snapshot.
pub fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(key), true)?;
    let mut drv = SqliteVatDriver::with_ctx(conn, ctx, "");
    let data = query_view(&mut drv, key, filters)
        .now_or_never()
        .ok_or_else(|| db_err("unexpected async query"))??;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

/// Loads [`RuAdvanceVat76Coordinator`] from the active installed RU VAT pack if present.
pub(crate) fn load_optional_ru_coordinator(
    conn: &Connection,
    org: &str,
) -> Result<Option<RuAdvanceVat76Coordinator>, ProblemDetails> {
    match stage_6v::load_optional_ru_pack_config(conn, org)? {
        Some(pack) => RuAdvanceVat76Coordinator::from_pack(&pack).map(Some),
        None => Ok(None),
    }
}

impl aifina_pack_ru_connector::usn::UsnStore for super::tax::transaction::Transaction<'_> {
    fn purchase_claim(
        &mut self,
        ctx: &TenantCtx,
        raw: &str,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        let mut repo = SqlRuVatRepo(SqliteVatDriver::with_ctx(self.0, ctx, key));
        let claim = aifina_pack_ru_connector::vat::dispatch::dispatch(
            &mut repo,
            &ctx.org_id,
            "ru.vat.purchase_book.claim",
            raw,
            key,
            now,
        );
        std::future::ready(
            claim
                .now_or_never()
                .ok_or_else(|| db_err("asynchronous SQLite VAT claim"))
                .and_then(|res| res?.ok_or_else(|| db_err("missing VAT claim handler")))
                .map(|_| ()),
        )
    }
}

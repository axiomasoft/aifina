//! Legal evidence on the routed transaction with the verified eight-GUC context.
use super::tax::transaction::Transaction;
use crate::{PgStoreError, PlacementRouter, TenantTx};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_docs::adapters::legal_evidence;
use aifina_ports::{QueryPage, QueryRequest};
pub(crate) async fn query(
    router: &PlacementRouter,
    ctx: &TenantCtx,
    q: QueryRequest,
    wait: u32,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(
        ctx,
        legal_evidence::query_ability(&q.view_key),
        false,
    )?;
    let verified = ctx.clone();
    router
        .execute_consistent_read(
            ctx,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
            None,
            wait,
            move |tx| {
                Box::pin(async move {
                    legal_evidence::query(&mut Transaction(tx.conn()), &verified, q, false)
                        .await
                        .map_err(PgStoreError::Metadata)
                })
            },
        )
        .await
        .map(|(p, _)| p)
        .map_err(|e| e.to_problem_details())
}
pub(crate) async fn write(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    k: &str,
    payload: &serde_json::Value,
    req: &str,
    c: Option<&aifina_store_sqlite::engines::art54_1_ru_registries::dossier::Completed>,
) -> Result<String, PgStoreError> {
    if k == legal_evidence::IMPORT {
        // Global immutable keys can overlap even across distinct packs and organizations.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('legal.sources.import'))")
            .execute(tx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    }
    aifina_store_sqlite::adapters::legal_evidence::write(
        &mut Transaction(tx.conn()),
        ctx,
        k,
        payload,
        req,
        c,
        false,
    )
    .await
    .map_err(|error| {
        if k == legal_evidence::IMPORT && error.code == "aifina.tax.conflict" {
            PgStoreError::Metadata(
                ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Immutable legal source differs",
                )
                .with_status(409),
            )
        } else {
            PgStoreError::Metadata(error)
        }
    })
}

pub mod seal;

//! Dated legal reads and tenant-scoped counterparty checks on the active transaction.
use super::hitl::{denied, invalid};
use crate::engines::art54_1_ru_registries::dossier::{Completed, Deal};
use aifina_core::{
    BusinessDate, PartyId, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
pub use aifina_docs::adapters::legal_evidence::*;
use aifina_ports::{QueryPage, QueryRequest};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::TaxStorePort,
};
use futures_util::FutureExt;
use serde_json::{Value, json};
mod import;

/// Only a held dossier for the current counterparty, applicable date and amount opens the gate.
pub(super) async fn green(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    party: &PartyId,
    date: BusinessDate,
    amount: aifina_core::Money,
    prepayment: bool,
) -> Result<bool, ProblemDetails> {
    let rows=db.rows("SELECT disposition,fresh_through,deal_jcs FROM pty_due_diligence_check WHERE org_id=$1 AND party_id=$2 AND checked_on<=$3 ORDER BY checked_on DESC,id DESC LIMIT 1",vec![ctx.org_id.as_str().into(),party.as_str().into(),date.to_string().into()]).await?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let deal: Deal = serde_json::from_str(&row["deal_jcs"]).map_err(invalid)?;
    Ok(row["disposition"] == "Green"
        && date <= BusinessDate::parse(&row["fresh_through"]).map_err(invalid)?
        && deal.amount == amount
        && (!prepayment || deal.prepayment))
}
/// Execute in the original receipt transaction. A replay has already returned before this point.
pub async fn write(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    request: &str,
    prepared: Option<&Completed>,
    local: bool,
) -> Result<String, ProblemDetails> {
    authorize(ctx, command_ability(key), local)?;
    verify_org(db, ctx).await?;
    if key == IMPORT {
        return import::install(db, payload, local).await;
    }
    let c = prepared.ok_or_else(denied)?;
    let raw = canonicalize_jcs_string(&c.deal).map_err(invalid)?;
    let color = serde_json::to_value(c.disposition).map_err(invalid)?;
    db.execute("INSERT INTO pty_due_diligence_check (org_id,id,party_id,request_key,request_digest,checked_on,fresh_through,disposition,score,deal_jcs,dossier_ref) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",vec![ctx.org_id.as_str().into(),c.id.as_str().into(),c.deal.party_id.as_str().into(),request.into(),jcs_sha256_hex(payload).map_err(invalid)?.into(),c.deal.as_of.to_string().into(),c.fresh_through.to_string().into(),color.as_str().ok_or_else(denied)?.into(),i64::from(c.score).into(),raw.into(),c.dossier_ref.0.as_str().into()]).await?;
    canonicalize_jcs_string(&json!({"aggregateId":c.id,"disposition":c.disposition,"score":c.score,"dossierRef":c.dossier_ref})).map_err(invalid)
}
/// Native read on the reader's snapshot.
pub fn read(
    db: &rusqlite::Connection,
    ctx: &TenantCtx,
    q: QueryRequest,
) -> Result<QueryPage, ProblemDetails> {
    query(&mut super::tax::transaction::Transaction(db), ctx, q, true)
        .now_or_never()
        .ok_or_else(|| invalid("SQLite reader yielded"))?
}
/// Native mutation on the admitted immediate writer.
pub fn sqlite(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    k: &str,
    payload: &Value,
    req: &str,
    c: Option<&Completed>,
) -> Result<String, ProblemDetails> {
    write(
        &mut super::tax::transaction::Transaction(tx.conn().map_err(invalid)?),
        ctx,
        k,
        payload,
        req,
        c,
        true,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite writer yielded"))?
}

/// Resume a completed request before egress. Only evidence collected by the host reaches the writer.
pub async fn prepare(
    query: &dyn aifina_ports::SemanticQuery,
    custody: &dyn aifina_ports::FileCustodyPort,
    ctx: &TenantCtx,
    cmd: &aifina_ports::CommandEnvelope,
    payload: &Value,
    host: impl FnOnce() -> Result<
        std::sync::Arc<crate::engines::art54_1_ru_registries::RegistryHost>,
        ProblemDetails,
    >,
    now: i64,
) -> Result<Option<Completed>, ProblemDetails> {
    use crate::engines::art54_1_ru_registries::{Registry, dossier};
    if cmd.command_key != REFRESH {
        return Ok(None);
    }
    let deal: Deal = serde_json::from_value(payload.clone()).map_err(invalid)?;
    let filters = json!({"key":cmd.idempotency_key,"party_id":deal.party_id,"digest":jcs_sha256_hex(payload).map_err(invalid)?});
    let page = query
        .execute(
            ctx,
            QueryRequest {
                view_key: REQUEST.into(),
                filters,
                cursor: None,
                limit: 1,
            },
        )
        .await?;
    if page.data["completed"] == true {
        return Ok(None);
    }
    let host = host()?;
    let registry = Registry {
        config: &host.config,
        gateway: host.gateway.as_ref(),
        custody,
    };
    dossier::prepare(
        &registry,
        &host.signer,
        &ctx.org_id,
        deal,
        &cmd.idempotency_key,
        BusinessDate::from_utc_ms(now).map_err(invalid)?,
    )
    .await
    .map(Some)
}

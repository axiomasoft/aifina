//! Wake the post-commit relay for this tenant using the configured controlled egress gateway.
use crate::{adapters::payroll_egress::PayrollGateway, router::ApiState};
use aifina_core::{OrgId, ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse, QueryRequest};
use aifina_store_pg::adapters::ru_tks::PgDeliveryStore;
use aifina_store_sqlite::engines::tks::delivery::{Operators, deliver};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    gateway_config: PathBuf,
    operators: Operators,
}
/// Only the fixed destinations in the local operator configuration can reach the mTLS gateway.
struct Gateway(PayrollGateway, Operators);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let endpoint = match r.connector_key.as_str() {
                "KONTUR_EXTERN" => Some(&self.1.kontur),
                "ASTRAL_PLATFORM" => self.1.astral.as_ref(),
                _ => None,
            };
            if !endpoint.is_some_and(|e| {
                e.uri == r.target_uri && Some(e.pin.as_str()) == r.tls_pin_sha256.as_deref()
            }) {
                return Err(ProblemDetails::from_code(
                    "aifina.tks.egress_denied",
                    "unconfigured TKS destination",
                )
                .with_status(403));
            }
            self.0.forward(r).await
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        self.0.lookup_delivery_receipt(org, key)
    }
}
pub(super) fn wake(state: Arc<ApiState>, ctx: TenantCtx, outbound: bool) {
    let Some(path) = std::env::var_os("AIFINA_TKS_OPERATOR_CONFIG") else {
        return;
    };
    tokio::spawn(async move {
        if let Err(e) = aifina_store_pg::with_pg_custody_context(
            ctx.clone(),
            false,
            aifina_store_sqlite::engines::tks::authority::with_signers(
                state.ukep.clone(),
                drain(&state, &ctx, PathBuf::from(path), outbound),
            ),
        )
        .await
        {
            tracing::warn!(org=%ctx.org_id,code=%e.code,"TKS delivery pending");
        }
    });
}
async fn drain(
    state: &ApiState,
    ctx: &TenantCtx,
    path: PathBuf,
    outbound: bool,
) -> Result<(), ProblemDetails> {
    let fail =
        |_| ProblemDetails::from_code("aifina.tks.config", "operator configuration unavailable");
    let config: Config =
        serde_json::from_slice(&std::fs::read(path).map_err(fail)?).map_err(|_| {
            ProblemDetails::from_code("aifina.tks.config", "invalid operator configuration")
        })?;
    let gateway = Gateway(
        PayrollGateway::open(&config.gateway_config)?,
        config.operators,
    );
    if !gateway.1.verification_keys.is_empty()
        && let Err(e) = gateway
            .1
            .poll(
                ctx,
                state.command_bus.as_ref(),
                state.semantic_query.as_ref(),
                &gateway,
                None,
            )
            .await
    {
        tracing::warn!(org=%ctx.org_id,code=%e.code,"TKS inbox pending");
    }
    if !outbound {
        return Ok(());
    }
    let router = state
        .placement_router
        .as_ref()
        .ok_or_else(|| ProblemDetails::from_code("aifina.tks.store", "missing placement router"))?;
    let store = PgDeliveryStore(router, &state.admission_control);
    let page = state
        .semantic_query
        .execute(
            ctx,
            QueryRequest {
                view_key: "ru.tks.outbox".into(),
                filters: serde_json::json!({}),
                limit: 100,
                cursor: None,
            },
        )
        .await?;
    #[derive(Deserialize)]
    struct Row {
        id: TaxId,
        state: String,
    }
    let rows: Vec<Row> = serde_json::from_value(page.data)
        .map_err(|_| ProblemDetails::from_code("aifina.tks.store", "invalid outbox projection"))?;
    for row in rows
        .into_iter()
        .filter(|r| matches!(r.state.as_str(), "SENT" | "QUEUED"))
    {
        if let Err(e) = deliver(
            &store,
            ctx,
            &row.id,
            &gateway.1,
            &gateway,
            state.custody.as_ref(),
            jiff::Timestamp::now().as_millisecond(),
        )
        .await
        {
            tracing::warn!(submission=%row.id,code=%e.code,"TKS delivery requires reconciliation");
        }
    }
    Ok(())
}

//! Authenticated statutory inbox, interactive approval and post-commit relay.
use crate::router::dispatch_idempotent_command as dispatch;
use crate::{
    adapters::payroll_egress::{PayrollGateway, PinnedGateway},
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::ApiState,
    wire::jcs_problem_response,
};
use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{
    CustodyBlobRef, EgressPort, EntitlementPort, HumanActorProof, OneTimeSignChallenge,
};
use aifina_store_pg::adapters::payroll::delivery_claim::{Admission, PgClaims};
use aifina_store_sqlite::adapters::payroll::delivery_claim::{Signer, evidence};
use aifina_store_sqlite::engines::{
    sedo::{
        approval::{self, Authority},
        delivery::deliver,
    },
    tks::{approval::forbidden, delivery::OperatorEndpoint},
};
use axum::extract::{Extension, State};
use axum::{Router, http::StatusCode, response::Response, routing::post};
use serde::Deserialize;
use serde_json::json;
use std::{path::PathBuf, sync::Arc};
type Result<T> = std::result::Result<T, ProblemDetails>;

#[cfg(test)]
mod smoke;

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/payroll/statutory/inbox",
            post(|State(s), Extension(c)| respond(inbox(s, c))),
        )
        .route(
            "/api/v1/payroll/statutory/reply/prepare-sign",
            post(|State(s), Extension(c)| respond(reply(s, c))),
        )
}
async fn respond(work: impl Future<Output = Result<Response>>) -> Response {
    work.await.unwrap_or_else(|e| jcs_problem_response(&e))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Settings {
    gateway_config: PathBuf,
    delivery: OperatorEndpoint,
}
fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.gateway_unavailable", "Gateway unavailable")
        .with_status(503)
}
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.invalid_message", e.to_string()).with_status(422)
}
fn open() -> Result<(PayrollGateway, OperatorEndpoint)> {
    let path =
        PathBuf::from(std::env::var_os("AIFINA_STATUTORY_GATEWAY_CONFIG").ok_or_else(unavailable)?);
    let cfg: Settings = serde_json::from_slice(&std::fs::read(&path).map_err(|_| unavailable())?)
        .map_err(invalid)?;
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    Ok((
        PayrollGateway::open(&dir.join(cfg.gateway_config))?,
        cfg.delivery,
    ))
}
fn admit(s: &ApiState, ctx: &TenantCtx) -> Result<()> {
    if !ctx.read_sensitive {
        return Err(forbidden());
    }
    let now = current_epoch_secs(s);
    let trace =
        s.authz
            .evaluate_and_record_trace(ctx, "hr.order.manage", &Default::default(), now)?;
    trace.1.map_or(Ok(()), Err)
}
async fn inbox(s: Arc<ApiState>, mut c: PipelineRequestContext) -> Result<Response> {
    let ctx = c.tenant_ctx.clone();
    admit(&s, &ctx)?;
    let msg = c.parsed_body["messageId"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid("missing message ID"))?;
    let (g, _) = open()?;
    let mut event = evidence(&g, &ctx, &format!("statutory.inbox/{msg}")).await?;
    if event["messageId"] != msg {
        return Err(forbidden());
    }
    let bytes = canonicalize_jcs_bytes(&event).map_err(invalid)?;
    let digest = jcs_sha256_hex(&event).map_err(invalid)?;
    let custody = s
        .custody
        .put_immutable_blob(&ctx.org_id, &bytes, "application/json", &digest)
        .await?;
    event["custodyRef"] = json!(custody.blob_ref);
    let auth = Admission::Gateway(jcs_sha256_hex(&event).map_err(invalid)?);
    c.parsed_body = event;
    let key = "payroll.benefit.event";
    let work = dispatch(
        s,
        c,
        key,
        StatusCode::OK,
        |p| json!({"messageId":p["messageId"]}),
    );
    Ok(auth.run(ctx, work).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplyRequest {
    case_id: PrefixedUlid,
    effect_key: PrefixedUlid,
    custody_ref: CustodyBlobRef,
    mandate: String,
}
async fn reply(s: Arc<ApiState>, mut c: PipelineRequestContext) -> Result<Response> {
    let ctx = c.tenant_ctx.clone();
    let now = current_epoch_secs(&s);
    let proof = c.human_actor_proof.as_ref().ok_or_else(forbidden)?;
    let ev = s.authz.with_lock(|st| {
        if ctx.actor_kind != ActorKind::Human
            || st.ai_delegated_sessions.contains(ctx.session_id.as_str())
        {
            return Err(forbidden());
        }
        st.trusted_mfa
            .get(&proof.proof_token)
            .cloned()
            .ok_or_else(forbidden)
    })?;
    admit(&s, &ctx)?;
    let req: ReplyRequest = serde_json::from_value(c.parsed_body.clone()).map_err(invalid)?;
    let bytes = s
        .custody
        .get_blob_stream(&ctx.org_id, &req.custody_ref, None, None)
        .await?;
    let op = approval::operation(&ctx, &req.case_id, &req.effect_key, &req.mandate, &bytes)?;
    if ev.bound_operation.as_ref() != Some(&op) {
        return Err(forbidden());
    }
    let router = s.placement_router.clone().ok_or_else(unavailable)?;
    let license = s.entitlement_store.as_ref().ok_or_else(unavailable)?;
    if !license
        .check_slot_enabled(&ctx.org_id, "conf:payroll_zup")
        .await?
    {
        return Err(forbidden());
    }
    let (g, endpoint) = open()?;
    let signed = sign(&g, &ctx, &req, &bytes, &op, (proof, &ev), now).await?;
    c.parsed_body = json!({"caseId":req.case_id,"messageId":req.effect_key,"custodyRef":req.custody_ref,"mandate":req.mandate});
    let receipt = |p: &serde_json::Value| json!({"effectKey":p["messageId"]});
    let work = dispatch(
        s.clone(),
        c,
        "payroll.benefit.reply",
        StatusCode::ACCEPTED,
        receipt,
    );
    let response = Admission::Signed(Arc::new(signed))
        .run(ctx.clone(), work)
        .await;
    if response.status().is_success() {
        tokio::spawn(async move {
            let store = PgClaims(&router, &s.admission_control, &ctx);
            let gateway = PinnedGateway(g);
            let key = req.effect_key;
            if let Err(e) = deliver(&store, &ctx.org_id, &key, &endpoint, &gateway).await {
                tracing::warn!(org=%ctx.org_id,effect=%key,code=%e.code,"Statutory reply awaiting delivery");
            }
        });
    }
    Ok(response)
}

async fn sign(
    g: &dyn EgressPort,
    ctx: &TenantCtx,
    req: &ReplyRequest,
    bytes: &[u8],
    op: &str,
    factors: (&HumanActorProof, &aifina_authz::TrustedMfaEvidence),
    now: i64,
) -> Result<approval::SignedReply> {
    let key = format!("statutory.authority/{}/{op}", ctx.session_id);
    let v = evidence(g, ctx, &key).await?;
    if v["mandateValidated"] != true
        || v["binding"] != op
        || v["actorId"] != ctx.actor_id.as_str()
        || v["sessionId"] != ctx.session_id.as_str()
        || v["mandate"]["mchdGuid"] != req.mandate
    {
        return Err(forbidden());
    }
    let signer = Signer {
        gateway: g,
        ctx,
        cert: serde_json::from_value(v["certificate"].clone()).map_err(invalid)?,
        operation: op,
    };
    let mandate = serde_json::from_value(v["mandate"].clone()).map_err(invalid)?;
    let authority = Authority {
        principal: v["principal"].as_str().ok_or_else(forbidden)?,
        authority_code: v["authorityCode"].as_str().ok_or_else(forbidden)?,
        certificate: &signer.cert,
        mandate: &mandate,
    };
    let challenge: OneTimeSignChallenge =
        serde_json::from_value(v["challenge"].clone()).map_err(invalid)?;
    if challenge.issued_at_epoch_seconds > now
        || !now
            .checked_sub(challenge.issued_at_epoch_seconds)
            .is_some_and(|age| age < challenge.ttl_seconds.min(60))
    {
        return Err(forbidden());
    }
    approval::sign(
        ctx,
        &req.case_id,
        &req.effect_key,
        bytes,
        authority,
        Some(factors),
        false,
        (&signer, &challenge),
        now,
    )
    .await
}

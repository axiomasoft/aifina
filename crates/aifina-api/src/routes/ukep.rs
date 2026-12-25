//! Interactive signing routes on the authenticated EDO command bus.
pub(crate) mod device;
use crate::{
    adapters::payroll_egress::PayrollGateway,
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::ProblemDetails;
use aifina_store_sqlite::engines::ukep::{self, Runtime};
use axum::{
    Router,
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use zeroize::Zeroizing;

pub(super) const PREPARE: &str = "/api/v1/edo/envelopes/{envId}/prepare-sign";
pub(super) const SUBMIT: &str = "/api/v1/edo/envelopes/{envId}/submit-signature";
pub(super) const VALIDATE: &str = "/api/v1/edo/mchd/validate";
pub(super) const MANDATES: &str = "/api/v1/edo/mchd";
pub(super) const SIGNATURES: &str = "/api/v1/edo/signatures";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(PREPARE, post(prepare))
        .route(SUBMIT, post(submit))
        .route(VALIDATE, post(validate))
        .route(MANDATES, get(mandates))
        .route(SIGNATURES, get(signatures))
}
#[utoipa::path(post,path="/api/v1/edo/envelopes/{envId}/prepare-sign",tag="edo",params(("envId"=String,Path),("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=String,Header),("Origin"=String,Header),("X-Signing-Device"=String,Header,description="Enrolled Ed25519 public key, base64url without padding")),request_body=Object,responses((status=200,description="Original payloadB64, 60-second signing challenge and signingIntent JWS"),(status=403,description="Interactive approval required")))]
pub(crate) async fn prepare(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    headers: axum::http::HeaderMap,
) -> Response {
    if std::env::var("AIFINA_UKEP_PREPARE_DISABLED").as_deref() == Ok("1")
        || s.ukep_prepare_disabled
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.edo.prepare_disabled",
                "Creating new signing intents is disabled; receipt verification remains available",
            )
            .with_status(503),
        );
    }
    run(s, c, ukep::PREPARE, Some(headers)).await
}
#[utoipa::path(post,path="/api/v1/edo/envelopes/{envId}/submit-signature", operation_id="edo_envelope_submit_signature",tag="edo",params(("envId"=String,Path),("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=String,Header),("Origin"=String,Header),("X-Signing-Device"=String,Header,description="Enrolled Ed25519 public key, base64url without padding"),("X-Signing-Intent"=String,Header,description="Compact signingIntent returned by prepare-sign"),("X-Signing-Approval"=String,Header,description="Device Ed25519 signature over JCS {intent,signature}, base64url without padding")),request_body(content=Object,description="Issued challenge and detached BES signature"),responses((status=200,description="Verified CAdES-X Long Type 1"),(status=403,description="Interactive approval required"),(status=409,description="Challenge already consumed")))]
pub(crate) async fn submit(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    // The device JWS is authenticated before replay. A completed receipt
    // remains retrievable, but only a live intent may initiate new work.
    let now = crate::middleware::current_epoch_secs(&s);
    let age = c.parsed_body["challenge"]["issuedAtEpochSeconds"]
        .as_i64()
        .and_then(|issued| now.checked_sub(issued));
    if age.is_none_or(|seconds| !(0..60).contains(&seconds)) {
        return jcs_problem_response(&device::denied());
    }
    run(s, c, ukep::SUBMIT, None).await
}
#[utoipa::path(post,path="/api/v1/edo/mchd/validate",tag="edo",params(("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=String,Header)),request_body(content=Object,description="envelopeId of the incoming signed document"),responses((status=200,description="Verified or held with one US 2007 delivery"),(status=503,description="Registry unavailable, retry pending")))]
pub(crate) async fn validate(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    run(s, c, ukep::VALIDATE, None).await
}
#[utoipa::path(get,path="/api/v1/edo/mchd",tag="edo",responses((status=200,description="Organization mandate display. ACTIVE expires after 300 seconds.")))]
pub(crate) async fn mandates(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    super::personas::execute_query_view(s, c, ukep::MANDATES, json!({})).await
}
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignaturesQuery {
    #[serde(default)]
    envelope_id: Option<String>,
}
#[utoipa::path(get,path="/api/v1/edo/signatures",tag="edo",params(("envelopeId"=Option<String>,Query,description="Optional envelope ID filter")),responses((status=200,description="Verified UKEP signatures and immutable signed-original custody references")))]
pub(crate) async fn signatures(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(query): Query<SignaturesQuery>,
) -> Response {
    let filters = match query.envelope_id {
        Some(env_id) => json!({"envelopeId": env_id}),
        None => json!({}),
    };
    super::personas::execute_query_view(s, c, ukep::SIGNATURES, filters).await
}
async fn run(
    s: Arc<ApiState>,
    c: PipelineRequestContext,
    key: &str,
    headers: Option<axum::http::HeaderMap>,
) -> Response {
    let Some(runtime) = s.ukep.as_ref() else {
        return jcs_problem_response(&ukep::unavailable());
    };
    let factors = c.human_actor_proof.clone().and_then(|p| {
        s.authz
            .with_lock(|st| Ok(st.trusted_mfa.get(&p.proof_token).cloned()))
            .ok()
            .flatten()
            .map(|ev| (p, ev))
    });
    let preflight = runtime.preflight(
        &c.tenant_ctx,
        key,
        &c.parsed_body,
        (s.semantic_query.as_ref(), s.custody.as_ref()),
        factors.as_ref(),
        false,
    );
    let p = match aifina_store_pg::with_pg_custody_context(c.tenant_ctx.clone(), false, preflight)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            if key == ukep::SUBMIT
                && let (Some(devices), Some(challenge_id)) = (
                    s.signing_devices.as_ref(),
                    c.parsed_body["challenge"]["challengeId"].as_str(),
                )
            {
                devices.invalidate_challenge(challenge_id);
            }
            return jcs_problem_response(&e);
        }
    };
    let status = if p.pending() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let verified_context = p.signing_context();
    let mut data = json!(p.receipt());
    if let Some(headers) = headers {
        let intent = s
            .signing_devices
            .as_ref()
            .ok_or_else(ukep::unavailable)
            .and_then(|devices| {
                devices.issue(
                    &c.tenant_ctx,
                    &headers,
                    &c.parsed_body,
                    &data,
                    verified_context.as_ref(),
                )
            });
        match intent {
            Ok((jws, summary)) => {
                data["signingIntent"] = json!(jws);
                data["signingContext"] = summary;
            }
            Err(e) => return jcs_problem_response(&e),
        }
    }
    let hold = (data["status"] == "IN_HOLD_MCHD_2007").then(|| {
        format!(
            "mchd-2007-{}",
            c.parsed_body["envelopeId"].as_str().unwrap_or_default()
        )
    });
    let ctx = c.tenant_ctx.clone();
    let result = p
        .run(dispatch_idempotent_command(
            s.clone(),
            c,
            key,
            status,
            |_| data,
        ))
        .await;
    if result.status().is_success()
        && let (Some(key), Some(relay)) = (hold, s.edo.clone())
    {
        tokio::spawn(async move {
            let work = relay.0.deliver(
                &ctx,
                &key,
                relay.1.as_ref(),
                s.custody.as_ref(),
                jiff::Timestamp::now(),
            );
            if let Err(e) = aifina_store_pg::with_pg_custody_context(ctx.clone(), false, work).await
            {
                tracing::warn!(org=%ctx.org_id,code=%e.code,"MChD hold receipt pending")
            }
        });
    }
    result
}
pub(crate) fn open(path: &Path, state: &mut ApiState) -> Result<(), ProblemDetails> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Config {
        settings: ukep::Settings,
        #[serde(default)]
        signing_devices: Vec<device::Enrollment>,
        challenge_key_file: PathBuf,
        gateway_config: PathBuf,
        schema_dir: PathBuf,
    }
    let cfg: Config =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| ukep::unavailable())?)
            .map_err(|_| ukep::unavailable())?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let seed = Zeroizing::new(
        std::fs::read(dir.join(cfg.challenge_key_file)).map_err(|_| ukep::unavailable())?,
    );
    let key = SigningKey::from_bytes(
        seed.as_slice()
            .try_into()
            .map_err(|_| ukep::unavailable())?,
    );
    let worker =
        aifina_parser_sandbox::resolve_parser_worker_binary().ok_or_else(ukep::unavailable)?;
    let schemas = dir
        .join(cfg.schema_dir)
        .canonicalize()
        .map_err(|_| ukep::unavailable())?;
    let validator = aifina_parser_sandbox::SandboxedParserHost::new(worker, Some(schemas));
    let gateway = PayrollGateway::open(&dir.join(cfg.gateway_config))?;
    let devices = device::Devices::new(key.clone(), cfg.signing_devices)?;
    state.ukep = Some(Arc::new(Runtime::new(
        cfg.settings,
        key,
        Arc::new(super::bank_runtime::Gateway(gateway)),
        Arc::new(validator),
    )?));
    state.signing_devices = Some(devices);
    Ok(())
}

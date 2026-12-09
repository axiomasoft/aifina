//! Meter one opt-in report explanation. The provider receives only a masked prompt and report summary.
use super::assistant_transport::SessionVault;
use crate::{
    adapters::payroll_egress::{PayrollGateway, PinnedGateway},
    mcp::McpServices,
};
use aifina_core::{ActorId, SessionId};
use aifina_core::{
    ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_licensing::assistant_window::AssistantTariff;
use aifina_ports::{
    EgressHttpMethod, EgressPort, EgressRequest,
    assistant_metering::{MeteringIntent, ProviderDecision},
};
use aifina_store_sqlite::adapters::assistant_metering::{Change, Transition, operation};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.assistant.provider_unavailable",
        "Provider acknowledgement unavailable",
    )
    .with_status(503)
}
pub(crate) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Provider disabled on this installation",
    )
    .with_status(403)
}
#[derive(Deserialize, serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Profile {
    Airgap {
        peer_uid: u32,
    },
    Cloud {
        gateway_config: PathBuf,
        endpoint: String,
        pin: String,
        limits: [i64; 5],
        rates: [i64; 5],
    },
}
/// Deployment-selected inference endpoint. An unconfigured host supports deterministic reports.
pub struct AssistantHost {
    profile: Profile,
    gateway: Option<Box<dyn EgressPort>>,
}
impl AssistantHost {
    /// Read trusted operator configuration at production host startup.
    pub fn configured() -> Result<Option<Self>, ProblemDetails> {
        let Some(path) = std::env::var_os("AIFINA_ASSISTANT_CONFIG").map(PathBuf::from) else {
            return Ok(None);
        };
        let raw = std::fs::read(&path).map_err(|_| unavailable())?;
        Self::from_config(&raw, |config| {
            let gateway = PayrollGateway::open(&path.with_file_name(config))?;
            Ok(Box::new(PinnedGateway(gateway)))
        })
        .map(Some)
    }
    /// Bind an operator-supplied profile to the host's authenticated gateway.
    pub fn from_config(
        raw: &[u8],
        open: impl FnOnce(&std::path::Path) -> Result<Box<dyn EgressPort>, ProblemDetails>,
    ) -> Result<Self, ProblemDetails> {
        aifina_core::scan_json_strict(raw).map_err(|_| unavailable())?;
        let profile: Profile = serde_json::from_slice(raw).map_err(|_| unavailable())?;
        let gateway = match &profile {
            Profile::Airgap { .. } => None,
            Profile::Cloud {
                gateway_config,
                endpoint,
                pin,
                limits,
                rates,
            } => {
                let url = reqwest::Url::parse(endpoint).map_err(|_| unavailable())?;
                if url.scheme() != "https"
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.fragment().is_some()
                    || pin.len() != 64
                    || !pin.bytes().all(|b| b.is_ascii_hexdigit())
                    || limits[2] == 0
                    || AssistantTariff::charge_buckets(*rates, *limits)? == 0
                {
                    return Err(unavailable());
                }
                Some(open(gateway_config)?)
            }
        };
        Ok(Self { profile, gateway })
    }
    pub(crate) fn select(&self, requested: &str) -> Result<ProviderDecision, ProblemDetails> {
        match (&self.profile, requested) {
            (Profile::Airgap { .. }, "local") => Ok(ProviderDecision::Local),
            (Profile::Cloud { .. }, "cloud") => Ok(ProviderDecision::Cloud),
            _ => Err(denied()),
        }
    }
    fn terms(&self) -> ([i64; 5], [i64; 5]) {
        match self.profile {
            Profile::Cloud { limits, rates, .. } => (limits, rates),
            Profile::Airgap { .. } => ([i64::MAX; 5], [0; 5]),
        }
    }
    async fn exchange(
        &self,
        ctx: &TenantCtx,
        key: &str,
        prompt: &Value,
        replay: bool,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let body=canonicalize_jcs_bytes(&json!({"action":if replay{"receipt"}else{"inference"},"operationKey":key,"prompt":prompt,"limits":self.terms().0.map(|v|v.to_string())})).map_err(|_|unavailable())?;
        if body.len() > 1_048_576 {
            return Err(unavailable());
        }
        match &self.profile {
            Profile::Airgap { peer_uid } => super::local_ai_transport::exchange(*peer_uid, &body)
                .await
                .map_err(|_| unavailable()),
            Profile::Cloud { endpoint, pin, .. } => {
                let gateway = self.gateway.as_ref().ok_or_else(unavailable)?;
                let response = if replay {
                    gateway
                        .lookup_delivery_receipt(&ctx.org_id, key)
                        .await?
                        .ok_or_else(unavailable)?
                } else {
                    gateway
                        .send_signed_or_pinned_request(&EgressRequest {
                            org_id: ctx.org_id.clone(),
                            connector_key: "assistant".into(),
                            method: EgressHttpMethod::Post,
                            target_uri: endpoint.clone(),
                            headers: [("Idempotency-Key".into(), key.into())].into(),
                            body_bytes: Some(body),
                            enforce_draft_only_payload_guard: false,
                            tls_pin_sha256: Some(pin.clone()),
                        })
                        .await?
                };
                if !(200..300).contains(&response.status_code) {
                    return Err(unavailable());
                }
                Ok(response.body_bytes)
            }
        }
    }
    pub(crate) async fn explain(
        &self,
        host: &McpServices<'_>,
        ctx: &TenantCtx,
        mut intent: MeteringIntent,
        prompt: &Value,
        stored: &Value,
        vault: &mut SessionVault<'_>,
    ) -> Result<Value, ProblemDetails> {
        let (limits, rates) = self.terms();
        intent.provider_terms = Some(jcs_sha256_hex(&self.profile).map_err(|_| unavailable())?);
        intent.step = 1;
        intent.reserve = AssistantTariff::charge_buckets(rates, limits)?;
        let key = operation(&intent);
        intent.fingerprint = jcs_sha256_hex(&(&intent.fingerprint, &intent.provider_terms, prompt))
            .map_err(|_| unavailable())?;
        let fingerprint = intent.fingerprint.clone();
        let phase = |t: Transition| {
            t.for_window(&key, &fingerprint)
                .commit(host.command_bus, ctx)
        };
        Change::open(intent).commit(host.command_bus, ctx).await?;
        if stored["state"] == "released" {
            return Err(denied());
        }
        let evidence = if let Some(raw) = stored["evidence"].as_str() {
            serde_json::from_str(raw).map_err(|_| unavailable())?
        } else {
            phase(Transition::Reserve).await?;
            let send = phase(Transition::Send).await?;
            let bytes = self
                .exchange(ctx, &key, prompt, send.idempotency_replayed)
                .await?;
            let (evidence, observed) = self.observation(&key, &bytes, vault)?;
            phase(observed).await?;
            evidence
        };
        phase(Transition::Settle).await?;
        Ok(evidence["text"].clone())
    }
    fn observation(
        &self,
        key: &str,
        bytes: &[u8],
        vault: &mut SessionVault<'_>,
    ) -> Result<(Value, Transition), ProblemDetails> {
        let (limits, rates) = self.terms();
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Reply {
            operation_key: String,
            provider_id: String,
            text: String,
            usage: [i64; 5],
        }
        aifina_core::scan_json_strict(bytes).map_err(|_| unavailable())?;
        let reply: Reply = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
        if reply.operation_key != key
            || reply.provider_id.is_empty()
            || reply
                .usage
                .iter()
                .zip(limits)
                .any(|(n, max)| !(0..=max).contains(n))
        {
            return Err(unavailable());
        }
        let mut text = Value::String(reply.text);
        let counts = reply.usage;
        vault.mask(&mut text);
        let evidence = json!({"text":text,"usage":counts.map(|v|v.to_string())});
        let observed = Transition::Observe {
            actual: AssistantTariff::charge_buckets(rates, counts)?,
            provider: reply.provider_id,
            usage: canonicalize_jcs_string(&evidence).map_err(|_| unavailable())?,
            vault: vault.snapshot()?,
        };
        Ok((evidence, observed))
    }
}
/// Resolve expired unsent holds, durable observations, and provider acknowledgements.
pub async fn recover(host: &McpServices<'_>, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    use aifina_store_sqlite::adapters::{agent_events::project, assistant_metering::PENDING};
    let pending = project(host.semantic_query, ctx, PENDING).await?;
    for row in pending.data.as_array().ok_or_else(unavailable)? {
        let field = |k: &str| row[k].as_str().ok_or_else(unavailable);
        let mut owner = ctx.clone();
        owner.actor_id = ActorId::parse(field("actor_id")?).map_err(|_| unavailable())?;
        owner.session_id = SessionId::parse(field("session_id")?).map_err(|_| unavailable())?;
        let key = field("operation_key")?;
        let fingerprint = field("request_fingerprint")?;
        let advance = |t: Transition| {
            t.for_window(key, fingerprint)
                .commit(host.command_bus, &owner)
        };
        let result = async {
            let state = field("state")?;
            if state == "sending" {
                let runtime = host.assistant.ok_or_else(unavailable)?;
                if jcs_sha256_hex(&runtime.profile).map_err(|_| unavailable())?
                    != field("provider_terms")?
                {
                    return Err(unavailable());
                }
                let bytes = runtime.exchange(&owner, key, &Value::Null, true).await?;
                let run = project(host.semantic_query, &owner, field("run_id")?).await?;
                let mut vault =
                    SessionVault::load(&owner, host, run.data["sessionCipher"].as_str())?;
                advance(runtime.observation(key, &bytes, &mut vault)?.1).await?;
            }
            let terminal = match state {
                "intent" | "reserved" => Transition::Release,
                "sending" | "observed" => Transition::Settle,
                _ => return Err(unavailable()),
            };
            advance(terminal).await?;
            Ok::<_, ProblemDetails>(())
        }
        .await;
        if let Err(p) = result {
            tracing::warn!(org=%ctx.org_id,code=%p.code,"Assistant window awaits reconciliation");
        }
    }
    Ok(())
}

//! Claim the signed effect under the writer fence, then perform network I/O after commit.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::future::Future;

use aifina_core::{OrgId, ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{
    CustodyHoldMode, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    TksPdoReceipt,
};

use crate::invalid;

/// TLS-pinned operator ingress, provisioned by the host.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorEndpoint {
    /// Allowlisted HTTPS URI of the operator's signed-container gateway.
    pub uri: String,
    /// Configured SHA-256 SPKI pin.
    pub pin: String,
}

/// Ordered endpoints; disable the primary before the first attempt for planned failover.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operators {
    /// Primary Astral gateway when healthy.
    pub astral: Option<OperatorEndpoint>,
    /// Kontur Extern standby gateway.
    pub kontur: OperatorEndpoint,
}

impl Operators {
    pub(super) fn selected(&self) -> (&'static str, &OperatorEndpoint) {
        self.astral
            .as_ref()
            .map_or(("KONTUR_EXTERN", &self.kontur), |e| ("ASTRAL_PLATFORM", e))
    }
}

/// One short transaction on the admitted writer.
#[derive(Clone)]
pub enum Transition {
    /// Read immutable signed material before claiming the network call.
    Inspect,
    /// Reserve a single send. Acquiring an existing reservation permits status lookup only.
    Claim(&'static str),
    /// Persist the operator receipt and custody reference.
    Acknowledge(TksPdoReceipt, String),
}

/// Claim result returned only after transaction commit.
pub enum Claim {
    /// Single winning claim owns the network call.
    Send(String),
    /// A previous send has an unknown outcome.
    Lookup,
    /// Operator receipt is already durable.
    Complete,
}

/// Execute one transition under a current SQLite or PG writer fence.
pub trait DeliveryStore {
    /// Caller returns after committing the transition and releasing the connection.
    fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> impl Future<Output = Result<Claim, ProblemDetails>> + Send;
}

/// Dispatch one authorized, committed event. Unknown ACKs stay reserved across providers.
pub async fn deliver(
    store: &impl DeliveryStore,
    ctx: &TenantCtx,
    id: &TaxId,
    ops: &Operators,
    egress: &dyn EgressPort,
    custody: &dyn FileCustodyPort,
    now: i64,
) -> Result<(), ProblemDetails> {
    let verified = match store.transition(ctx, id, Transition::Inspect, now).await? {
        Claim::Send(raw) => {
            verify_signatures(&raw, now)?;
            Some(raw)
        }
        Claim::Lookup | Claim::Complete => None,
    };
    let claim = |provider| store.transition(ctx, id, Transition::Claim(provider), now);
    let Some(response) = submit_or_lookup(&ctx.org_id, id, ops, egress, verified, claim).await?
    else {
        return Ok(());
    };
    if !(200..300).contains(&response.status_code) {
        return Err(invalid("operator acceptance unresolved"));
    }
    let pdo: TksPdoReceipt = serde_json::from_slice(&response.body_bytes).map_err(invalid)?;
    if pdo.submission_id != *id.as_prefixed() {
        return Err(invalid("operator returned an unrelated receipt"));
    }
    let blob = custody
        .put_immutable_blob(
            &ctx.org_id,
            &response.body_bytes,
            "application/json",
            id.as_str(),
        )
        .await?;
    let until = (now / 1000)
        .checked_add(6 * 366 * 86400)
        .ok_or_else(|| invalid("retention timestamp overflow"))?;
    let hold = custody
        .apply_retention_hold(
            &ctx.org_id,
            &blob.blob_ref,
            CustodyHoldMode::LegalHold,
            until,
        )
        .await?;
    if !hold.locked_http_423 || hold.retain_until_epoch_seconds < until {
        return Err(invalid("operator receipt hold failed"));
    }
    store
        .transition(ctx, id, Transition::Acknowledge(pdo, blob.blob_ref.0), now)
        .await?;
    Ok(())
}

async fn submit_or_lookup<F>(
    org: &OrgId,
    id: &TaxId,
    ops: &Operators,
    egress: &dyn EgressPort,
    verified: Option<String>,
    claim: impl FnOnce(&'static str) -> F,
) -> Result<Option<EgressResponse>, ProblemDetails>
where
    F: Future<Output = Result<Claim, ProblemDetails>>,
{
    let (provider, endpoint) = ops.selected();
    let request = verified
        .map(|payload| endpoint.request(org, id.as_str(), provider, payload.into_bytes()))
        .transpose()?;
    match claim(provider).await? {
        Claim::Complete => Ok(None),
        Claim::Lookup => {
            let response = egress
                .lookup_delivery_receipt(org, id.as_str())
                .await?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.tks.ack_unresolved",
                        "delivery quarantined pending original operator acknowledgement",
                    )
                    .with_status(409)
                })?;
            Ok(Some(response))
        }
        Claim::Send(payload) => {
            let request = request
                .filter(|request| request.body_bytes.as_deref() == Some(payload.as_bytes()))
                .ok_or_else(|| invalid("claim differs from verified signed effect"))?;
            egress
                .send_signed_or_pinned_request(&request)
                .await
                .map(Some)
        }
    }
}

impl OperatorEndpoint {
    /// Validates that the operator endpoint uses HTTPS with a host and 64-hex SPKI pin.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let syntax_violation = Cell::new(false);
        let valid_url = url::Url::options()
            .syntax_violation_callback(Some(&|_| syntax_violation.set(true)))
            .parse(&self.uri)
            .is_ok_and(|url| url.has_host() && url.fragment().is_none());
        if !self.uri.starts_with("https://")
            || !valid_url
            || syntax_violation.get()
            || self.pin.len() != 64
            || !self.pin.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("invalid pinned operator endpoint"));
        }
        Ok(())
    }

    /// Builds a pinned [`EgressRequest`] for this operator endpoint.
    pub fn request(
        &self,
        org: &OrgId,
        key: &str,
        provider: &str,
        body: Vec<u8>,
    ) -> Result<EgressRequest, ProblemDetails> {
        self.validate()?;
        Ok(EgressRequest {
            org_id: org.clone(),
            connector_key: provider.into(),
            method: EgressHttpMethod::Post,
            target_uri: self.uri.clone(),
            headers: BTreeMap::from([
                ("Idempotency-Key".into(), key.into()),
                ("Content-Type".into(), "application/json".into()),
            ]),
            body_bytes: Some(body),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(self.pin.clone()),
        })
    }
}

fn verify_signatures(raw: &str, now: i64) -> Result<(), ProblemDetails> {
    use aifina_crypto_gost::{SkziCryptoProvider, SkziIdentity};
    use aifina_ports::{CadesLevel, CmsSignature, CryptoProvider, MchdAttachment};
    use base64::{Engine, engine::general_purpose::STANDARD};
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        xml_b64: String,
        signature_b64: String,
        mchd: Option<MchdAttachment>,
    }
    let p: Payload = serde_json::from_str(raw).map_err(invalid)?;
    let timestamp = jiff::Timestamp::from_millisecond(now).map_err(invalid)?;
    let date = timestamp.to_zoned(jiff::tz::TimeZone::UTC).date();
    let mut crypto = SkziCryptoProvider::new(
        SkziIdentity {
            product: "CryptoPro CSP".into(),
            version: std::env::var("AIFINA_TKS_CSP_VERSION")
                .map_err(|_| invalid("missing installed CSP version"))?,
        },
        aifina_core::BusinessDate::parse(&date.to_string()).map_err(invalid)?,
        now / 1000,
    );
    if let Ok(path) = std::env::var("AIFINA_TKS_LIBCADES") {
        crypto.libcades_path = path;
    }
    let check = |bytes: &[u8], der_bytes: Vec<u8>| {
        let r = crypto.verify_detached(
            bytes,
            &CmsSignature {
                der_bytes,
                level: CadesLevel::CadesBes,
                detached: true,
            },
        )?;
        if r.valid {
            Ok(())
        } else {
            Err(invalid("invalid detached QES"))
        }
    };
    check(
        &STANDARD.decode(p.xml_b64).map_err(invalid)?,
        STANDARD.decode(p.signature_b64).map_err(invalid)?,
    )?;
    if let Some(m) = p.mchd {
        check(&m.xml_bytes, m.signature_bytes)?;
    }
    Ok(())
}

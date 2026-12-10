//! Claim the signed effect under the writer fence, then perform network I/O after commit.
use super::{invalid, submission_orchestrator::TOPIC};
use aifina_core::{OrgId, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CustodyHoldMode, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    TksPdoReceipt,
};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::json;
use std::cell::Cell;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// TLS-pinned operator ingress, provisioned by the host.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorEndpoint {
    /// Allowlisted HTTPS URI of the operator's signed-container gateway.
    pub uri: String,
    /// Configured SHA-256 SPKI pin.
    pub pin: String,
}
/// Ordered endpoints; disable the primary before the first attempt for planned failover.
#[derive(serde::Deserialize)]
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
/// Shared SQL state machine. A crash in SENT requires reconciling the original delivery key.
pub async fn transition(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    change: Transition,
    now: i64,
) -> Result<Claim, ProblemDetails> {
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let args = || vec![org.into(), id.as_str().into()];
    db.lock(org, id.as_str()).await?;
    let rows=db.rows("SELECT d.state,d.operator_name,e.payload_jcs FROM ru_tks_docflow d JOIN sys_outbox e ON e.org_id=d.org_id AND e.event_id=COALESCE(d.submission_id,d.id) WHERE d.org_id=$1 AND d.id=$2 AND e.topic=$3",vec![org.into(),id.as_str().into(),TOPIC.into()]).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("unknown signed effect"));
    };
    let get = |k| {
        row.get(k)
            .map(String::as_str)
            .ok_or_else(|| invalid("invalid stored effect"))
    };
    match (get("state")?, change) {
        ("DELIVERED_OPERATOR", _) => Ok(Claim::Complete),
        ("QUEUED", Transition::Inspect) => Ok(Claim::Send(get("payload_jcs")?.to_owned())),
        ("SENT", Transition::Inspect) => Ok(Claim::Lookup),
        ("SENT", Transition::Claim(_)) => Ok(Claim::Lookup),
        ("QUEUED", Transition::Claim(provider)) => {
            if db.execute("UPDATE ru_tks_docflow SET state='SENT',operator_name=$3,updated_at_ms=$4 WHERE org_id=$1 AND id=$2 AND state='QUEUED'",vec![org.into(),id.as_str().into(),provider.into(),now.into()]).await?!=1{return Err(invalid("claim lost"));}
            Ok(Claim::Send(get("payload_jcs")?.to_owned()))
        }
        ("SENT", Transition::Acknowledge(pdo, custody)) => {
            if pdo.submission_id.as_str() != id.as_str()
                || pdo.operator_name != get("operator_name")?
                || pdo.docflow_id.trim().is_empty()
            {
                return Err(invalid(
                    "PDO does not match the reserved operator and submission",
                ));
            }
            let accepted = pdo
                .accepted_at_epoch_seconds
                .checked_mul(1000)
                .ok_or_else(|| invalid("invalid PDO timestamp"))?;
            db.execute("UPDATE ru_tks_docflow SET state='DELIVERED_OPERATOR',operator_docflow_id=$3,updated_at_ms=$4 WHERE org_id=$1 AND id=$2 AND state='SENT'",vec![org.into(),id.as_str().into(),pdo.docflow_id.clone().into(),accepted.into()]).await?;
            db.execute(
                "UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2",
                args(),
            )
            .await?;
            crate::archive::submission::acknowledge(db, ctx, id, accepted).await?;
            let receipt = canonicalize_jcs_string(&json!({"pdo":pdo,"custodyRef":custody}))
                .map_err(invalid)?;
            db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,'ru.tks.pdo',$3,'SENT',$4,$4)",vec![TaxId::generate().to_string().into(),org.into(),receipt.into(),now.into()]).await?;
            Ok(Claim::Complete)
        }
        _ => Err(invalid("invalid TKS delivery transition")),
    }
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

pub(crate) async fn send(
    egress: &dyn EgressPort,
    org: &OrgId,
    key: &str,
    provider: &str,
    endpoint: &OperatorEndpoint,
    body: Vec<u8>,
) -> Result<EgressResponse, ProblemDetails> {
    let request = endpoint.request(org, key, provider, body)?;
    egress.send_signed_or_pinned_request(&request).await
}

impl OperatorEndpoint {
    pub(crate) fn validate(&self) -> Result<(), ProblemDetails> {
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

    pub(crate) fn request(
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

//! Verified preflight capabilities are scoped to one authenticated dispatch. The writer
//! consumes the unique challenge and CPRR request together with the receipt and outbox.
use crate::engines::edo_commands::{invalid, jcs};
use aifina_core::{ActorKind, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{CustodyBlobRef, EdoEnvelopeRef, OneTimeSignChallenge, QueryPage};
use aifina_tax::ports::{Param, TaxStorePort};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
mod mandate;
mod recovery;
mod runtime;
pub(crate) use mandate::RegistryCheck;
pub use runtime::{Factors, Runtime, Settings};

/// Issue a scoped JWS over the original bytes.
pub const PREPARE: &str = "edo.signature.prepare";
/// Commit a verified detached signature.
pub const SUBMIT: &str = "edo.document.sign_ukep";
/// Complete one due, previously signed offline BES by envelopeId and signatureId.
/// Retry a transient provider failure using the same body and idempotency key.
pub const ENHANCE: &str = "edo.signature.enhance";
/// Validate the incoming signature and its mandate.
pub const VALIDATE: &str = "edo.mchd.validate";
/// Read organization-local mandate status for display.
pub const MANDATES: &str = "edo.mchd";
/// Inspect signed and staged envelopes.
pub const SIGNATURES: &str = "edo.signatures";
/// Read a prepared challenge and its immutable payload reference on the native bridge.
pub const CHALLENGE: &str = "edo.signature.challenge";
const SOURCE: &str = "edo.envelope.signing_source";
/// Capability required by direct and transport dispatch.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        PREPARE | SUBMIT | ENHANCE => Some(SUBMIT),
        VALIDATE => Some("edo.mchd.manage"),
        _ => None,
    }
}
/// Capability required by a semantic view.
pub fn query_ability(key: &str) -> Option<&'static str> {
    if key == recovery::WORK {
        return Some(SUBMIT);
    }
    matches!(key, SOURCE | SIGNATURES | MANDATES | CHALLENGE).then_some("edo.envelope.read")
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "verified organization-scoped operation required",
    )
    .with_status(403)
}
/// Fail closed when a required provider is unavailable.
pub fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "signature or registry service unavailable",
    )
    .with_status(503)
}
fn conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.edo.conflict",
        "envelope changed or one-time evidence already consumed",
    )
    .with_status(409)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Source {
    state: String,
    #[serde(default)]
    counterparty: String,
    envelope: EdoEnvelopeRef,
    artifacts: Vec<CustodyBlobRef>,
}
async fn source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<Source, ProblemDetails> {
    let rows=db.rows("SELECT e.box_id,e.message_id,e.entity_id,e.counterparty_participant_id,a.edo_state,a.custody_refs_jcs FROM doc_edo_envelope e JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id WHERE e.org_id=$1 AND e.id=$2 AND e.entity_id IS NOT NULL AND a.edo_state <> 'QUARANTINED_BY_OPERATOR'",vec![ctx.org_id.as_str().into(),id.as_str().into()]).await?;
    let row = rows.first().ok_or_else(|| {
        ProblemDetails::from_code("aifina.edo.not_found", "envelope absent").with_status(404)
    })?;
    Ok(Source {
        state: row["edo_state"].clone(),
        counterparty: row["counterparty_participant_id"].clone(),
        envelope: crate::engines::edo_commands::stored_envelope(row),
        artifacts: serde_json::from_str(&row["custody_refs_jcs"]).map_err(invalid)?,
    })
}
async fn scope(db: &mut impl TaxStorePort, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    crate::engines::edo_commands::mailbox_scope(db, ctx, denied).await
}
/// Read under the existing tenant transaction. ACTIVE is a five-minute display projection.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    scope(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let envelope_id = || serde_json::from_value(filters["envelopeId"].clone()).map_err(invalid);
    let data = match key {
        recovery::WORK => recovery::read(db, ctx, filters, now).await?,
        SOURCE => serde_json::to_value(source(db, ctx, &envelope_id()?).await?).map_err(invalid)?,
        CHALLENGE => {
            let env: DocumentId = envelope_id()?;
            let rows = db
                .rows(
                    "SELECT challenge_jcs,payload_ref FROM doc_ukep_challenge
                WHERE org_id=$1 AND envelope_id=$2 AND actor_id=$3 AND session_id=$4
                ORDER BY id DESC LIMIT 1",
                    vec![
                        org.into(),
                        env.as_str().into(),
                        ctx.actor_id.as_str().into(),
                        ctx.session_id.as_str().into(),
                    ],
                )
                .await?;
            let row = rows
                .first()
                .ok_or_else(|| invalid("no signing challenge"))?;
            let challenge: OneTimeSignChallenge =
                serde_json::from_str(&row["challenge_jcs"]).map_err(invalid)?;
            json!({"challenge":challenge,"payloadRef":row["payload_ref"]})
        }
        SIGNATURES => {
            let env_filter = filters
                .get("envelopeId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (sql, args) = if let Some(env_id) = env_filter {
                (
                    "SELECT s.id,s.envelope_id,s.actor_id,s.challenge_id,s.signer_vault_id,
                    COALESCE(s.mchd_id,'') AS mchd_id,s.payload_streebog256,s.cades_level,
                    COALESCE(CAST(s.t_sig_ms AS TEXT),'') AS t_sig_ms,s.inspection_jcs,
                    COALESCE(a.custody_refs_jcs,'[]') AS signed_original_refs_jcs,
                    COALESCE(q.state,'') AS queue_state
                    FROM doc_ukep_signature s
                    LEFT JOIN doc_edo_artifact a ON a.org_id=s.org_id AND a.id=s.envelope_id
                    LEFT JOIN local_cades_enhance_queue q ON q.org_id=s.org_id AND q.signature_id=s.id
                    WHERE s.org_id=$1 AND s.envelope_id=$2 ORDER BY s.id DESC LIMIT 100",
                    vec![org.into(), env_id.into()],
                )
            } else {
                (
                    "SELECT s.id,s.envelope_id,s.actor_id,s.challenge_id,s.signer_vault_id,
                    COALESCE(s.mchd_id,'') AS mchd_id,s.payload_streebog256,s.cades_level,
                    COALESCE(CAST(s.t_sig_ms AS TEXT),'') AS t_sig_ms,s.inspection_jcs,
                    COALESCE(a.custody_refs_jcs,'[]') AS signed_original_refs_jcs,
                    COALESCE(q.state,'') AS queue_state
                    FROM doc_ukep_signature s
                    LEFT JOIN doc_edo_artifact a ON a.org_id=s.org_id AND a.id=s.envelope_id
                    LEFT JOIN local_cades_enhance_queue q ON q.org_id=s.org_id AND q.signature_id=s.id
                    WHERE s.org_id=$1 ORDER BY s.id DESC LIMIT 100",
                    vec![org.into()],
                )
            };
            let rows = db.query_rows(sql, args).await?;
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                let mchd_id = row.s("mchd_id")?;
                let t_sig_ms = row.s("t_sig_ms")?;
                let queue_state = row.s("queue_state")?;
                items.push(json!({
                    "id": row.s("id")?,
                    "envelope_id": row.s("envelope_id")?,
                    "actor_id": row.s("actor_id")?,
                    "challenge_id": row.s("challenge_id")?,
                    "signer_vault_id": row.s("signer_vault_id")?,
                    "mchd_id": (!mchd_id.is_empty()).then_some(mchd_id),
                    "payload_streebog256": hex::encode(row.blob("payload_streebog256")?),
                    "cades_level": row.s("cades_level")?,
                    "t_sig_ms": (!t_sig_ms.is_empty()).then_some(t_sig_ms),
                    "inspection_jcs": row.s("inspection_jcs")?,
                    "signed_original_refs_jcs": row.s("signed_original_refs_jcs")?,
                    "queue_state": (!queue_state.is_empty()).then_some(queue_state),
                }));
            }
            json!(items)
        }
        MANDATES => {
            let rows = db
                .rows(
                    "SELECT r.id,r.mchd_guid,r.representative_vault_id,
                CASE WHEN c.status='ACTIVE' AND (c.received_at_ms<$2 OR c.received_at_ms>$3)
                THEN 'UNKNOWN' ELSE c.status END AS status FROM doc_mchd_registry r
                LEFT JOIN doc_mchd_cache c ON c.org_id=r.org_id AND c.id=(
                    SELECT x.id FROM doc_mchd_cache x WHERE x.org_id=r.org_id AND x.mchd_id=r.id
                    ORDER BY x.received_at_ms DESC,x.id DESC LIMIT 1)
                WHERE r.org_id=$1 ORDER BY r.id DESC LIMIT 100",
                    vec![org.into(), now.saturating_sub(300_000).into(), now.into()],
                )
                .await?;
            json!(rows)
        }
        _ => return Err(invalid("unknown signing view")),
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

enum Claim {
    New(OneTimeSignChallenge),
    Recovery(Box<recovery::Work>),
}
enum Action {
    Prepare(OneTimeSignChallenge, Vec<u8>, Value),
    Replay,
    Signature {
        principal: String,
        cert_thumbprint: String,
        requires_mandate: bool,
        claim: Claim,
        vault: PrefixedUlid,
        digest: [u8; 32],
        cms: Vec<u8>,
        time: Option<i64>,
    },
    Validate,
}
/// An opaque result of preflight against original custody bytes and trusted services.
pub struct Prepared {
    ctx: TenantCtx,
    key: String,
    envelope_id: DocumentId,
    source: Source,
    body_hash: [u8; 32],
    binding: Option<String>,
    expires: i64,
    action: Action,
    mandate: Option<RegistryCheck>,
}
tokio::task_local! {static VERIFIED: Arc<Prepared>;}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt<'a> {
    aggregate_id: &'a DocumentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    challenge: Option<&'a OneTimeSignChallenge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload_b64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_original_ref: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload_streebog256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cert_thumbprint: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mandate_id: Option<&'a str>,
}
impl Prepared {
    /// Execute the writer with the verified facts available only to this request.
    pub async fn run<F: std::future::Future>(self, work: F) -> F::Output {
        VERIFIED.scope(Arc::new(self), work).await
    }
    fn challenge_jcs(&self, c: &OneTimeSignChallenge) -> Result<String, ProblemDetails> {
        let mut stored = serde_json::to_value(c).map_err(invalid)?;
        if let Some(binding) = &self.binding {
            stored["signerBinding"] = json!(binding);
        }
        jcs(&stored)
    }
    /// True when the receipt must report a committed retry.
    pub fn pending(&self) -> bool {
        matches!(self.mandate, Some(RegistryCheck::Pending))
    }
    /// Server-verified signing context derived from stored envelope, custody artifact, and mandate.
    pub fn signing_context(&self) -> Option<Value> {
        match &self.action {
            Action::Prepare(_, _, ctx) => Some(ctx.clone()),
            _ => None,
        }
    }
    /// Canonical receipt data, available to the transport only after successful dispatch.
    pub fn receipt(&self) -> impl Serialize + '_ {
        let mut r = Receipt {
            aggregate_id: &self.envelope_id,
            challenge: None,
            payload_b64: None,
            status: None,
            signed_original_ref: None,
            payload_streebog256: None,
            cert_thumbprint: None,
            mandate_id: None,
        };
        match &self.action {
            Action::Prepare(c, bytes, _) => {
                r.challenge = Some(c);
                r.payload_b64 = Some(STANDARD.encode(bytes));
            }
            Action::Signature {
                cert_thumbprint,
                digest,
                time,
                ..
            } => {
                r.status = Some(if time.is_some() {
                    "CADES_X_LONG_TYPE1"
                } else {
                    "CADES_BES_STAGED_OFFLINE"
                });
                r.signed_original_ref = self.source.artifacts.first().map(|a| a.0.as_str());
                r.payload_streebog256 = Some(hex::encode(digest));
                r.cert_thumbprint = Some(cert_thumbprint.as_str());
                r.mandate_id = self.mandate.as_ref().and_then(RegistryCheck::id);
            }
            Action::Replay => {}
            Action::Validate => r.status = self.mandate.as_ref().map(RegistryCheck::state),
        }
        r
    }
}
fn body_hash(body: &Value) -> Result<[u8; 32], ProblemDetails> {
    Ok(aifina_crypto_gost::streebog_256(
        &aifina_core::canonicalize_jcs_bytes(body).map_err(invalid)?,
    ))
}
/// Check the verified request before serving a cached command receipt.
pub fn admit(ctx: &TenantCtx, key: &str, body: &Value, now_ms: i64) -> Result<(), ProblemDetails> {
    if command_ability(key).is_some() {
        verified(ctx, key, body, now_ms)?;
    }
    Ok(())
}
fn verified(
    ctx: &TenantCtx,
    key: &str,
    body: &Value,
    now: i64,
) -> Result<Arc<Prepared>, ProblemDetails> {
    let p = VERIFIED.try_with(Arc::clone).map_err(|_| denied())?;
    if &p.ctx != ctx
        || key != p.key
        || now.div_euclid(1000) >= p.expires
        || body_hash(body)? != p.body_hash
    {
        return Err(denied());
    }
    Ok(p)
}
/// Atomically consume verified facts inside TenantTx or LocalImmediateTx.
pub async fn command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    body: &Value,
    now: i64,
) -> Result<String, ProblemDetails> {
    let p = verified(ctx, key, body, now)?;
    scope(db, ctx).await?;
    if matches!(p.action, Action::Replay) {
        return Err(conflict());
    }
    let id = p.envelope_id.as_str();
    let org = ctx.org_id.as_str();
    db.lock(org, id).await?;
    if source(db, ctx, &p.envelope_id).await? != p.source {
        return Err(conflict());
    }
    if let Action::Prepare(c, _, _) = &p.action {
        db.execute("INSERT INTO doc_ukep_challenge(org_id,id,envelope_id,actor_id,session_id,challenge_jcs,payload_ref) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),c.challenge_id.as_str().into(),id.into(),ctx.actor_id.as_str().into(),ctx.session_id.as_str().into(),p.challenge_jcs(c)?.into(),p.source.artifacts[0].0.as_str().into()]).await?;
    }
    if let (Action::Validate, Some(check)) = (&p.action, &p.mandate) {
        db.execute(
            "UPDATE doc_edo_artifact SET edo_state=$3 WHERE org_id=$1 AND id=$2",
            vec![org.into(), id.into(), check.state().into()],
        )
        .await?;
    }
    if let Some(check) = &p.mandate {
        check.save(db, ctx, Some(&p.envelope_id), now).await?;
    }
    if let Action::Signature {
        principal,
        cert_thumbprint,
        requires_mandate,
        claim,
        vault,
        digest,
        cms,
        time,
    } = &p.action
    {
        let level = if time.is_some() {
            "CADES_X_LONG_TYPE1"
        } else {
            "CADES_BES"
        };
        let mandate = p
            .mandate
            .as_ref()
            .and_then(RegistryCheck::id)
            .unwrap_or_default();
        let mut inspection = json!({
            "profile": level, "principalInn": principal, "certThumbprint": cert_thumbprint,
            "signedOriginalRef": p.source.artifacts[0].0.as_str(),
            "requiresMandate": requires_mandate,
            "mandateFiles": p.mandate.as_ref().and_then(RegistryCheck::files)
        });
        if let Some(request) = p.mandate.as_ref().and_then(RegistryCheck::request_id) {
            inspection["mandateRequestId"] = json!(request);
        }
        let challenge = match claim {
            Claim::New(c) => c,
            Claim::Recovery(work) => {
                work.complete(
                    db,
                    &p,
                    now,
                    cms,
                    time.ok_or_else(conflict)?,
                    &jcs(&inspection)?,
                )
                .await?;
                return jcs(&p.receipt());
            }
        };
        if time.is_none() {
            inspection["signerBinding"] = json!(p.binding);
        }
        let matching = db
            .rows(
                "SELECT id FROM doc_ukep_challenge WHERE org_id=$1 AND id=$2 AND envelope_id=$3
             AND actor_id=$4 AND session_id=$5 AND payload_ref=$6 AND challenge_jcs=$7",
                vec![
                    org.into(),
                    challenge.challenge_id.as_str().into(),
                    id.into(),
                    ctx.actor_id.as_str().into(),
                    ctx.session_id.as_str().into(),
                    p.source.artifacts[0].0.as_str().into(),
                    p.challenge_jcs(challenge)?.into(),
                ],
            )
            .await?;
        if matching.is_empty() {
            return Err(conflict());
        }
        let signature = DocumentId::generate();
        let n=db.execute("INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,mchd_id,payload_streebog256,cms_der,cades_level,t_sig_ms,inspection_jcs) VALUES($1,$2,$3,$4,$5,$6,NULLIF($7,''),$8,$9,$10,NULLIF($11,-1),$12) ON CONFLICT(org_id,challenge_id) DO NOTHING",vec![org.into(),signature.as_str().into(),id.into(),ctx.actor_id.as_str().into(),challenge.challenge_id.as_str().into(),vault.as_str().into(),mandate.into(),Param::Bytes(digest.to_vec()),Param::Bytes(cms.clone()),level.into(),time.unwrap_or(-1).into(),jcs(&inspection)?.into()]).await?;
        if n != 1 {
            return Err(conflict());
        }
        if time.is_none() {
            db.execute("INSERT INTO local_cades_enhance_queue(org_id,id,signature_id,next_attempt_at_ms,state) VALUES($1,$2,$3,$4,'PENDING')",vec![org.into(),DocumentId::generate().as_str().into(),signature.as_str().into(),now.into()]).await?;
        }
    }
    jcs(&p.receipt())
}

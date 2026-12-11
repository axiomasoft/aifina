//! Bind the MFA ceremony, verified mandate and qualified signer to the exact SEDO reply bytes.

use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{
    ActorKind, BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_crypto_gost::mchd_003::Mchd003Verdict;
use aifina_pack_ru_connector::tks::approval::forbidden;
use aifina_ports::{GostCertificateSummary, GostSignerPort, HumanActorProof, OneTimeSignChallenge};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::bad_pack;

type Result<T> = std::result::Result<T, ProblemDetails>;

/// Trusted org/actor certificate assignment and current validated МЧД.
pub struct Authority<'a> {
    /// Principal INN from the verified organization record.
    pub principal: &'a str,
    /// ESNSI authority code for SEDO replies in the trusted signing policy.
    pub authority_code: &'a str,
    /// Actor's assigned certificate.
    pub certificate: &'a GostCertificateSummary,
    /// Registry and signature validation result for the assigned representative.
    pub mandate: &'a Mchd003Verdict,
}

/// Exact signed outbox material. Constructed only after a bound interactive approval.
pub struct SignedReply {
    pub(super) org: OrgId,
    pub(super) case: PrefixedUlid,
    pub(super) key: PrefixedUlid,
    pub(super) body: String,
    proof: HumanActorProof,
}

impl SignedReply {
    /// Verifies that the signed reply belongs to `ctx`, `id`, and is valid at `now`.
    pub fn check(&self, ctx: &TenantCtx, id: &PrefixedUlid, now: i64) -> Result<()> {
        (ctx.actor_kind == ActorKind::Human
            && self.org == ctx.org_id
            && self.case == *id
            && self.proof.actor_user_id == ctx.actor_id
            && self.proof.session_id == ctx.session_id
            && self.proof.is_valid_at(now))
        .then_some(())
        .ok_or_else(forbidden)
    }

    /// Immutable payload to store under the approved effect key in the writer transaction.
    #[must_use]
    pub fn outbox(&self) -> (&PrefixedUlid, &str) {
        (&self.key, &self.body)
    }
}

/// Interactive operation challenge for the actual org, effect, case, mandate and bytes.
pub fn operation(
    ctx: &TenantCtx,
    case: &PrefixedUlid,
    key: &PrefixedUlid,
    mandate: &str,
    bytes: &[u8],
) -> Result<String> {
    let container = hex::encode(Sha256::digest(bytes));
    let target = ("10110", &ctx.org_id, case, key, mandate, container);
    let hash = jcs_sha256_hex(&target).map_err(bad_pack)?;
    Ok(format!("payroll.sedo.reply.{hash}"))
}

/// Sign outside the transaction using the transport-authenticated session and server factors.
#[expect(
    clippy::too_many_arguments,
    reason = "separate authenticated session, factor, mandate, exact target and hardware ports"
)]
pub async fn sign(
    ctx: &TenantCtx,
    case: &PrefixedUlid,
    key: &PrefixedUlid,
    bytes: &[u8],
    authority: Authority<'_>,
    factors: Option<(&HumanActorProof, &TrustedMfaEvidence)>,
    delegated_by_ai: bool,
    hardware: (&dyn GostSignerPort, &OneTimeSignChallenge),
    now: i64,
) -> Result<SignedReply> {
    let (proof, evidence) = factors.ok_or_else(forbidden)?;
    let cert = authority.certificate;
    let m = authority.mandate;
    let op = operation(ctx, case, key, &m.mchd_guid, bytes)?;
    let date = BusinessDate::from_utc_ms(now.checked_mul(1000).ok_or_else(forbidden)?)
        .map_err(|_| forbidden())?;
    if ctx.actor_kind != ActorKind::Human
        || delegated_by_ai
        || bytes.is_empty()
        || evidence.bound_operation.as_ref() != Some(&op)
        || m.principal_inn != authority.principal
        || m.representative_inn != cert.inn
        || !m
            .authority_codes
            .iter()
            .any(|a| a == authority.authority_code)
        || !(m.valid_from..=m.valid_to).contains(&date)
        || !(cert.valid_from_epoch_seconds..=cert.valid_to_epoch_seconds).contains(&now)
    {
        return Err(forbidden());
    }
    let binding = OperationProofBinding {
        ability_key: op,
        payment_scope: None,
        account: None,
        amount_minor: None,
    };
    HumanActorProofVerifier::verify(
        Some(proof),
        Some(evidence),
        &ctx.actor_id,
        &ctx.session_id,
        Some(&binding),
        now,
    )
    .map_err(|_| forbidden())?;
    let (signer, challenge) = hardware;
    let thumbprint = &cert.thumbprint_stribog;
    let signature = signer
        .sign_detached_cades_bes(thumbprint, bytes, cert.surface, challenge, proof)
        .await?;
    if signature.cms_bytes.is_empty()
        || signature.cert_thumbprint_stribog != cert.thumbprint_stribog
    {
        return Err(forbidden());
    }
    let body = canonicalize_jcs_string(&json!({
        "messageType": "10110",
        "caseId": case,
        "effectKey": key,
        "container": STANDARD.encode(bytes),
        "signature": STANDARD.encode(signature.cms_bytes),
        "mandate": m.mchd_guid
    }))
    .map_err(bad_pack)?;
    Ok(SignedReply {
        org: ctx.org_id.clone(),
        case: case.clone(),
        key: key.clone(),
        body,
        proof: proof.clone(),
    })
}

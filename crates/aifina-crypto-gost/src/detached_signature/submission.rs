use super::*;
use aifina_core::{ActorId, OrgId, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_ports::{DetachedCadesBesSignature, EdoEnvelopeRef, OneTimeSignChallenge};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};

/// Server-resolved identity and document selected for an interactive signature.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningTarget {
    /// Authenticated human actor.
    pub actor: ActorId,
    /// Organization owning the envelope.
    pub org: OrgId,
    /// Tax identifier of the legal entity owning the envelope.
    pub principal_inn: String,
    /// Operator box, message and entity identifiers.
    pub envelope: EdoEnvelopeRef,
    /// Thumbprint of the authorized signing certificate.
    pub cert_thumbprint: String,
}

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}

fn signing_input(
    target: &SigningTarget,
    challenge: &OneTimeSignChallenge,
    payload: &[u8],
) -> Result<String, ProblemDetails> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Claims<'a> {
        target: &'a SigningTarget,
        jti: &'a PrefixedUlid,
        iat: i64,
        exp: i64,
        streebog256: String,
    }
    let iat = challenge.issued_at_epoch_seconds;
    let claims = Claims {
        target,
        jti: &challenge.challenge_id,
        iat,
        exp: iat
            .checked_add(60)
            .ok_or_else(|| invalid("Challenge time overflow"))?,
        streebog256: hex::encode(streebog_256(payload)),
    };
    let header = B64.encode(br#"{"alg":"EdDSA","typ":"aifina-ukep+jwt"}"#);
    let bytes = canonicalize_jcs_bytes(&claims).map_err(invalid)?;
    Ok(format!("{header}.{}", B64.encode(bytes)))
}

/// Issue a local 60-second Ed25519 JWS over the exact original bytes and signing target.
pub fn prepare_signature(
    target: &SigningTarget,
    payload: &[u8],
    now: i64,
    issuer: &SigningKey,
) -> Result<OneTimeSignChallenge, ProblemDetails> {
    if payload.is_empty()
        || target.envelope.box_id.0.trim().is_empty()
        || target.envelope.message_id.trim().is_empty()
        || target.envelope.entity_id.trim().is_empty()
        || target.principal_inn.trim().is_empty()
        || hex::decode(&target.cert_thumbprint).map_or(true, |v| v.len() != 32)
    {
        return Err(invalid("Missing signing target, certificate or payload"));
    }
    let mut challenge = OneTimeSignChallenge {
        challenge_id: PrefixedUlid::generate("chl").map_err(invalid)?,
        jws_compact: String::new(),
        issued_at_epoch_seconds: now,
        ttl_seconds: 60,
    };
    let input = signing_input(target, &challenge, payload)?;
    challenge.jws_compact = format!(
        "{input}.{}",
        B64.encode(issuer.sign(input.as_bytes()).to_bytes())
    );
    Ok(challenge)
}

/// Trusted session context and original document supplied by the submission handler.
pub struct SignatureSubmission<'a> {
    /// Current server-resolved target (including actor and certificate assignment).
    pub target: &'a SigningTarget,
    /// Legal entity selected for the authenticated signing session (SOD-08).
    pub session_org: &'a OrgId,
    /// Tax identity selected for that session.
    pub session_inn: &'a str,
    /// Step-up token bound to the authenticated session by the MFA verifier.
    pub proof: &'a HumanActorProof,
    /// Unmodified payload, including original encoding and line endings.
    pub payload: &'a [u8],
    /// Local 60-second challenge echoed by the client.
    pub challenge: &'a OneTimeSignChallenge,
    /// Trusted submission time.
    pub now_seconds: i64,
}

/// A verified BES that can be enhanced without prompting the signer again.
pub struct VerifiedDetachedBes {
    signature: CmsSignature,
    metadata: CmsMetadata,
}

/// Verify the signed challenge, human step-up, SOD-08 and detached BES, then atomically
/// consume the challenge ID. Verifiers and replay storage are supplied by trusted adapters.
pub fn submit_signature(
    submission: &SignatureSubmission<'_>,
    bes: &DetachedCadesBesSignature,
    issuer: &VerifyingKey,
    verify_mfa: impl FnOnce(&HumanActorProof) -> Result<(), ProblemDetails>,
    consume_once: impl FnOnce(&PrefixedUlid) -> Result<bool, ProblemDetails>,
    crypto: &dyn CryptoProvider,
) -> Result<VerifiedDetachedBes, ProblemDetails> {
    let s = submission;
    if s.proof.actor_user_id != s.target.actor || !s.proof.is_valid_at(s.now_seconds) {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "Valid human confirmation required",
        ));
    }
    verify_mfa(s.proof)?;
    if s.session_org != &s.target.org || s.session_inn != s.target.principal_inn {
        return Err(aifina_core::problem_from_code(
            "aifina.auth.tax_hygiene_cross_inn_ban",
            "Signing session belongs to another legal entity",
        ));
    }
    let c = s.challenge;
    let age = s.now_seconds.checked_sub(c.issued_at_epoch_seconds);
    if c.ttl_seconds != 60 || age.is_none_or(|a| !(0..60).contains(&a)) {
        return Err(invalid("Signing challenge outside validity interval"));
    }
    let expected = signing_input(s.target, c, s.payload)?;
    let (claims, raw) = c
        .jws_compact
        .rsplit_once('.')
        .ok_or_else(|| invalid("Missing challenge signature"))?;
    if claims != expected {
        return Err(invalid("Signing challenge binding mismatch"));
    }
    let sig = Signature::from_slice(&B64.decode(raw).map_err(invalid)?).map_err(invalid)?;
    issuer
        .verify_strict(claims.as_bytes(), &sig)
        .map_err(invalid)?;
    let signature = CmsSignature {
        der_bytes: bes.cms_bytes.clone(),
        detached: true,
        level: CadesLevel::CadesBes,
    };
    let report = crypto.verify_detached(s.payload, &signature)?;
    let metadata = crypto.inspect_cms_metadata(&signature)?;
    let digest = match metadata.digest_oid.as_str() {
        "1.2.643.7.1.1.2.2" => hex::encode(streebog_256(s.payload)),
        "1.2.643.7.1.1.2.3" => hex::encode(streebog_512(s.payload)),
        _ => return Err(invalid("Expected a GOST 2012 payload digest")),
    };
    if !report.valid
        || report.status_code != 0
        || report.cades_level != CadesLevel::CadesBes
        || metadata.detected_level() != CadesLevel::CadesBes
        || !metadata.has_signing_cert_v2
        || metadata.content_digest_hex != digest
        || metadata.signature_value_digest.is_empty()
        || !metadata
            .signer_thumbprint
            .eq_ignore_ascii_case(&s.target.cert_thumbprint)
        || !metadata
            .signer_thumbprint
            .eq_ignore_ascii_case(&bes.cert_thumbprint_stribog)
    {
        return Err(invalid(
            "Detached BES, certificate or payload digest mismatch",
        ));
    }
    if !consume_once(&c.challenge_id)? {
        return Err(invalid("Signing challenge already consumed"));
    }
    Ok(VerifiedDetachedBes {
        signature,
        metadata,
    })
}

impl VerifiedDetachedBes {
    /// Verified original signature, suitable for queueing when OCSP or TSP is unavailable.
    pub fn signature(&self) -> &CmsSignature {
        &self.signature
    }

    /// Return the completed signature and trusted T_sig only after verification of the
    /// enhanced profile and inspection of its timestamp, revocation values and signer binding.
    pub fn enhance(
        &self,
        payload: &[u8],
        crypto: &dyn CryptoProvider,
    ) -> Result<(CmsSignature, i64), ProblemDetails> {
        let target = CadesLevel::CadesXLongType1;
        let enhanced = crypto.enhance_cades(&self.signature, target)?;
        let report = crypto.verify_detached(payload, &enhanced)?;
        let meta = crypto.inspect_cms_metadata(&enhanced)?;
        let time = meta
            .t_sig_ms
            .ok_or_else(|| invalid("Missing signature timestamp"))?;
        if !enhanced.detached
            || !report.valid
            || report.status_code != 0
            || report.cades_level != target
            || meta.detected_level() != target
            || !meta.has_signing_cert_v2
            || report.trusted_tsp_gen_time_ms != Some(time)
            || meta.signer_thumbprint != self.metadata.signer_thumbprint
            || meta.signature_value_digest != self.metadata.signature_value_digest
            || meta.content_digest_hex != self.metadata.content_digest_hex
            || meta.digest_oid != self.metadata.digest_oid
        {
            return Err(invalid("Enhanced CMS failed X Long Type 1 verification"));
        }
        Ok((
            CmsSignature {
                level: target,
                ..enhanced
            },
            time,
        ))
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

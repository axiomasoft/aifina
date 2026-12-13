//! The provider verifies the outer JWS before prompting. The enclosed custody
//! challenge remains byte-for-byte compatible with the detached verifier.
use super::{PREPARE, SUBMIT, ukep};
use crate::{ApiState, PipelineRequestContext};
use aifina_core::{
    ActorId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Enrollment {
    actor_id: ActorId,
    org_id: OrgId,
    origin: String,
    device_key: String,
}

pub(crate) struct Devices {
    issuer: SigningKey,
    entries: Vec<Enrollment>,
}

pub(super) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "Interactive signing device approval required",
    )
    .with_status(403)
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ProblemDetails> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or_else(denied)?;
    if values.next().is_some() {
        return Err(denied());
    }
    Ok(value)
}

fn verify(key: &VerifyingKey, message: &[u8], encoded: &str) -> Result<(), ProblemDetails> {
    let raw = B64.decode(encoded).map_err(|_| denied())?;
    let signature = Signature::from_slice(&raw).map_err(|_| denied())?;
    key.verify_strict(message, &signature).map_err(|_| denied())
}

impl Enrollment {
    fn key(&self) -> Result<VerifyingKey, ProblemDetails> {
        let bytes = B64.decode(&self.device_key).map_err(|_| denied())?;
        VerifyingKey::from_bytes(&bytes.try_into().map_err(|_| denied())?).map_err(|_| denied())
    }

    fn input(
        &self,
        ctx: &TenantCtx,
        envelope: &Value,
        challenge: &Value,
    ) -> Result<String, ProblemDetails> {
        let issued = challenge["issuedAtEpochSeconds"]
            .as_i64()
            .ok_or_else(denied)?;
        let expires = issued.checked_add(60).ok_or_else(denied)?;
        let claims = json!({"actor":ctx.actor_id,"org":ctx.org_id,"tenant":ctx.tenant_id,
            "session":ctx.session_id,"origin":self.origin,"device":self.device_key,
            "envelopeId":envelope,"challenge":challenge,"exp":expires,"purpose":ukep::SUBMIT});
        let protected = B64.encode(br#"{"alg":"EdDSA","typ":"aifina-signing-device+jwt"}"#);
        Ok(format!(
            "{protected}.{}",
            B64.encode(canonicalize_jcs_bytes(&claims).map_err(|_| denied())?)
        ))
    }
}

impl Devices {
    pub(crate) fn new(
        issuer: SigningKey,
        entries: Vec<Enrollment>,
    ) -> Result<Self, ProblemDetails> {
        for entry in &entries {
            let url = reqwest::Url::parse(&entry.origin).map_err(|_| denied())?;
            if url.scheme() != "https"
                || url.origin().ascii_serialization() != entry.origin
                || entry.key()?.is_weak()
            {
                return Err(denied());
            }
        }
        Ok(Self { issuer, entries })
    }

    fn enrolled(
        &self,
        ctx: &TenantCtx,
        headers: &HeaderMap,
    ) -> Result<&Enrollment, ProblemDetails> {
        let origin = header(headers, "origin")?;
        let key = header(headers, "x-signing-device")?;
        self.entries
            .iter()
            .find(|e| {
                e.org_id == ctx.org_id
                    && e.actor_id == ctx.actor_id
                    && e.origin == origin
                    && e.device_key == key
            })
            .ok_or_else(denied)
    }

    pub(super) fn issue(
        &self,
        ctx: &TenantCtx,
        headers: &HeaderMap,
        data: &Value,
    ) -> Result<String, ProblemDetails> {
        let entry = self.enrolled(ctx, headers)?;
        let input = entry.input(ctx, &data["aggregateId"], &data["challenge"])?;
        Ok(format!(
            "{input}.{}",
            B64.encode(self.issuer.sign(input.as_bytes()).to_bytes())
        ))
    }
}

// Check the transport before the replay probe, including on cache hits. Only
// the authenticated device context contributes to the receipt fingerprint.
pub(crate) fn admit(
    state: &ApiState,
    c: &PipelineRequestContext,
    route: &str,
    headers: &HeaderMap,
    params: &mut BTreeMap<String, String>,
) -> Result<(), ProblemDetails> {
    if !matches!(route, PREPARE | SUBMIT) {
        return Ok(());
    }
    let devices = state
        .signing_devices
        .as_ref()
        .ok_or_else(ukep::unavailable)?;
    let ctx = &c.tenant_ctx;
    let entry = devices.enrolled(ctx, headers)?;
    let body = &c.parsed_body;
    if route == SUBMIT {
        if body["signature"].as_object().is_none_or(|fields| {
            fields.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "cmsBytes" | "certThumbprintStribog" | "signedAtEpochSeconds"
                )
            })
        }) {
            return Err(denied());
        }
        let jws = header(headers, "x-signing-intent")?;
        let (input, sig) = jws.rsplit_once('.').ok_or_else(denied)?;
        if input != entry.input(ctx, &body["envelopeId"], &body["challenge"])? {
            return Err(denied());
        }
        verify(&devices.issuer.verifying_key(), input.as_bytes(), sig)?;
        let approval = canonicalize_jcs_bytes(&json!({"intent":jws,"signature":body["signature"]}))
            .map_err(|_| denied())?;
        verify(
            &entry.key()?,
            &approval,
            header(headers, "x-signing-approval")?,
        )?;
    }
    let scope = jcs_sha256_hex(&(
        ctx.tenant_id.as_str(),
        ctx.actor_id.as_str(),
        ctx.session_id.as_str(),
        &entry.origin,
        &entry.device_key,
    ))
    .map_err(|_| denied())?;
    params.insert("signingScope".into(), scope);
    Ok(())
}

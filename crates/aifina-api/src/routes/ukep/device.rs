//! The provider verifies the outer JWS before prompting. The enclosed custody
//! challenge remains byte-for-byte compatible with the detached verifier.
use super::{PREPARE, SUBMIT, ukep};
use crate::{ApiState, PipelineRequestContext};
use aifina_core::{
    ActorId, CurrencyCode, Money, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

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
    revoked_challenges: Mutex<HashSet<String>>,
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct IntentBinding {
    document_revision: String,
    recipient: String,
    title: String,
    mandate_version: String,
    amount: Money,
}

pub(super) fn parse_intent_binding(body: &Value) -> Result<Option<IntentBinding>, ProblemDetails> {
    let Some(raw) = body.get("binding") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let binding: IntentBinding = serde_json::from_value(raw.clone()).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid signing intent binding; amount must use string minor units and ISO currency",
        )
        .with_status(422)
    })?;
    if binding.document_revision.trim().is_empty()
        || binding.recipient.trim().is_empty()
        || binding.title.trim().is_empty()
        || binding.mandate_version.trim().is_empty()
        || binding.amount.minor < 0
    {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Signing intent binding requires non-empty revision, recipient, title, mandateVersion and non-negative amount",
        )
        .with_status(422));
    }
    // Validate currency code explicitly (ISO 4217).
    let _ = CurrencyCode::parse(binding.amount.currency.as_str()).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid currency code in signing intent binding",
        )
        .with_status(422)
    })?;
    Ok(Some(binding))
}

fn no_signer_problem(envelope_id: &str) -> ProblemDetails {
    let instance = json!({
        "restrictedNoSigner": true,
        "draftPath": format!("/edo/envelopes/{envelope_id}"),
        "reason": "no_enrolled_signing_device",
    })
    .to_string();
    denied().with_instance(instance)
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
        binding: Option<&IntentBinding>,
    ) -> Result<String, ProblemDetails> {
        let issued = challenge["issuedAtEpochSeconds"]
            .as_i64()
            .ok_or_else(denied)?;
        let expires = issued.checked_add(60).ok_or_else(denied)?;
        let mut claims = json!({"actor":ctx.actor_id,"org":ctx.org_id,"tenant":ctx.tenant_id,
            "session":ctx.session_id,"origin":self.origin,"device":self.device_key,
            "envelopeId":envelope,"challenge":challenge,"exp":expires,"purpose":ukep::SUBMIT});
        if let Some(b) = binding {
            claims["binding"] = serde_json::to_value(b).map_err(|_| denied())?;
        }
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
        Ok(Self {
            issuer,
            entries,
            revoked_challenges: Mutex::new(HashSet::new()),
        })
    }

    pub(super) fn invalidate_challenge(&self, challenge_id: &str) {
        if !challenge_id.is_empty() {
            self.revoked_challenges
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(challenge_id.to_owned());
        }
    }

    pub(super) fn is_challenge_invalidated(&self, challenge_id: &str) -> bool {
        self.revoked_challenges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(challenge_id)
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
        body: &Value,
        data: &Value,
        verified_context: Option<&Value>,
    ) -> Result<(String, Value), ProblemDetails> {
        let entry = self.enrolled(ctx, headers)?;
        let binding = parse_intent_binding(body)?;
        let input = entry.input(
            ctx,
            &data["aggregateId"],
            &data["challenge"],
            binding.as_ref(),
        )?;
        let jws = format!(
            "{input}.{}",
            B64.encode(self.issuer.sign(input.as_bytes()).to_bytes())
        );
        let mut summary = verified_context.cloned().unwrap_or_else(|| {
            json!({
                "orgId": ctx.org_id,
                "actorId": ctx.actor_id,
                "envelopeId": data["aggregateId"],
            })
        });
        summary["deviceKey"] = json!(entry.device_key);
        summary["ttlSeconds"] = data["challenge"]["ttlSeconds"].clone();
        if let Some(b) = &binding {
            summary["binding"] = serde_json::to_value(b).map_err(|_| denied())?;
        }
        if summary.get("certThumbprint").is_none()
            && let Some(cert) = body.get("certThumbprint").and_then(Value::as_str)
        {
            summary["certThumbprint"] = json!(cert);
        }
        Ok((jws, summary))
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
    let body = &c.parsed_body;
    let binding = parse_intent_binding(body)?;
    if route == PREPARE && headers.get("x-signing-device").is_none() {
        let env_id = body["envelopeId"].as_str().unwrap_or_default();
        return Err(no_signer_problem(env_id));
    }
    let entry = devices.enrolled(ctx, headers)?;
    if route == SUBMIT {
        if let Some(challenge_id) = body["challenge"]["challengeId"].as_str()
            && devices.is_challenge_invalidated(challenge_id)
        {
            return Err(denied());
        }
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
        if input
            != entry.input(
                ctx,
                &body["envelopeId"],
                &body["challenge"],
                binding.as_ref(),
            )?
        {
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

//! Verify Proxyma's signed, normalized notification after provider-specific verification at ingress.
use aifina_core::{
    OrgId, PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Authenticated event identity. The signature binds provider, tenant and connection together.
#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Notice {
    /// Source bank code.
    pub provider: String,
    /// Organization in the verified subscription.
    pub org_id: OrgId,
    /// Subscribed connection.
    pub connection_id: PaymentId,
    /// Provider's immutable notification ID.
    pub event_id: String,
}
tokio::task_local! { static VERIFIED: Verified; }
/// Invalid ingress signature or subscription.
pub fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.unauthenticated",
        "invalid bank notification signature or subscription",
    )
    .with_status(401)
}
/// A signature checked before idempotency replay and scoped through the write transaction.
pub struct Verified {
    notice: Notice,
    key: String,
}
impl Verified {
    /// Authorize only the canonical event that was verified.
    pub async fn run<T>(self, action: impl Future<Output = T>) -> T {
        VERIFIED.scope(self, action).await
    }
    /// Idempotency key derived from the signed event.
    pub fn idempotency_key(&self) -> &str {
        &self.key
    }
}
impl Notice {
    /// Verify the signed JCS envelope and admit exactly this event at command dispatch.
    pub fn verify(&self, key: &VerifyingKey, signature: &str) -> Result<Verified, ProblemDetails> {
        let body = canonicalize_jcs_bytes(self).map_err(|_| denied())?;
        let sig = URL_SAFE_NO_PAD.decode(signature).map_err(|_| denied())?;
        key.verify_strict(&body, &Signature::from_slice(&sig).map_err(|_| denied())?)
            .map_err(|_| denied())?;
        if self.event_id.trim().is_empty()
            || self.event_id.len() > 256
            || crate::engines::bank::router()
                .select(&self.provider)
                .is_none()
        {
            return Err(denied());
        }
        Ok(Verified {
            notice: self.clone(),
            key: format!("{:x}", Sha256::digest(&body)),
        })
    }
    /// Stable delivery key independent of the transport's retry count.
    pub fn key(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(self).map_err(|_| denied())
    }
    pub(crate) fn check(&self, ctx: &TenantCtx, idem: &str) -> Result<(), ProblemDetails> {
        if self.org_id != ctx.org_id
            || !VERIFIED
                .try_with(|v| v.key == idem && &v.notice == self)
                .unwrap_or(false)
        {
            return Err(denied());
        }
        Ok(())
    }
}

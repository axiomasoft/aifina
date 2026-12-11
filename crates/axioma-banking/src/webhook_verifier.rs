//! Generic Ed25519 signed bank webhook notification verifier with task-local replay binding.

use std::future::Future;

use aifina_core::{
    OrgId, PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Authenticated bank event identity binding provider, organization, and connection together.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BankWebhookNotice {
    /// Registered bank provider code.
    pub provider: String,
    /// Organization in the verified subscription.
    pub org_id: OrgId,
    /// Subscribed bank connection identifier.
    pub connection_id: PaymentId,
    /// Provider's immutable notification identifier.
    pub event_id: String,
}

tokio::task_local! {
    static VERIFIED_NOTICE: VerifiedWebhookNotice;
}

/// Builds the canonical 401 problem response for rejected bank ingress notifications.
#[must_use]
pub fn webhook_denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.unauthenticated",
        "invalid bank notification signature or subscription",
    )
    .with_status(401)
}

/// Verified webhook envelope scoped through the command write transaction.
#[derive(Clone, Debug)]
pub struct VerifiedWebhookNotice {
    notice: BankWebhookNotice,
    idempotency_key: String,
}

impl VerifiedWebhookNotice {
    /// Runs `action` with task-local authorization bound strictly to this verified notice.
    pub async fn run<T>(self, action: impl Future<Output = T>) -> T {
        VERIFIED_NOTICE.scope(self, action).await
    }

    /// Deterministic SHA-256 JCS idempotency key derived from the signed notice.
    #[must_use]
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }

    /// Returns the verified underlying notice.
    #[must_use]
    pub fn notice(&self) -> &BankWebhookNotice {
        &self.notice
    }
}

impl BankWebhookNotice {
    /// Verifies the Ed25519 signature over the RFC 8785 JCS envelope and checks that
    /// `is_known_provider(&self.provider)` admits the provider code.
    pub fn verify(
        &self,
        key: &VerifyingKey,
        signature_b64url: &str,
        is_known_provider: impl FnOnce(&str) -> bool,
    ) -> Result<VerifiedWebhookNotice, ProblemDetails> {
        let body = canonicalize_jcs_bytes(self).map_err(|_| webhook_denied())?;
        let sig = URL_SAFE_NO_PAD
            .decode(signature_b64url)
            .map_err(|_| webhook_denied())?;
        let signature = Signature::from_slice(&sig).map_err(|_| webhook_denied())?;
        key.verify_strict(&body, &signature)
            .map_err(|_| webhook_denied())?;
        if self.event_id.trim().is_empty()
            || self.event_id.len() > 256
            || !is_known_provider(&self.provider)
        {
            return Err(webhook_denied());
        }
        Ok(VerifiedWebhookNotice {
            notice: self.clone(),
            idempotency_key: format!("{:x}", Sha256::digest(&body)),
        })
    }

    /// Computes the stable JCS SHA-256 delivery key independent of retry count.
    pub fn delivery_key(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(self).map_err(|_| webhook_denied())
    }

    /// Verifies that the active task-local verified notice matches `ctx` and `idempotency_key`.
    pub fn assert_verified(
        &self,
        ctx: &TenantCtx,
        idempotency_key: &str,
    ) -> Result<(), ProblemDetails> {
        if self.org_id != ctx.org_id
            || !VERIFIED_NOTICE
                .try_with(|v| v.idempotency_key == idempotency_key && &v.notice == self)
                .unwrap_or(false)
        {
            return Err(webhook_denied());
        }
        Ok(())
    }
}

//! Cryptographic proof of interactive human confirmation for `ai_forbidden` legal/banking actions.

use aifina_core::{ActorId, SessionId};
use serde::{Deserialize, Serialize};

/// Cryptographic proof that a human actor (never AI) explicitly confirmed
/// a high-risk external legal or banking action (`ai_forbidden = true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanActorProof {
    /// Authenticated human user prefixed ULID (`usr_...`).
    pub actor_user_id: ActorId,
    /// Active human session prefixed ULID (`ses_...`).
    pub session_id: SessionId,
    /// Non-empty signed step-up MFA / WebAuthn / confirmation token.
    pub proof_token: String,
    /// Unix epoch seconds when the human confirmation was issued.
    pub issued_at_epoch_seconds: i64,
    /// Requested max proof age in seconds (clamped to [`Self::HARD_MAX_AGE_SECONDS`]).
    pub max_age_seconds: i64,
}

impl HumanActorProof {
    /// Non-overridable hard ceiling on proof age in seconds (300s).
    pub const HARD_MAX_AGE_SECONDS: i64 = 300;

    /// Returns `true` iff `proof_token` is non-empty and not expired at `now_epoch_seconds`.
    #[must_use]
    pub fn is_valid_at(&self, now_epoch_seconds: i64) -> bool {
        if self.proof_token.trim().is_empty() {
            return false;
        }
        if self.max_age_seconds <= 0 {
            return false;
        }
        let effective_max = self.max_age_seconds.min(Self::HARD_MAX_AGE_SECONDS);
        let Some(age) = now_epoch_seconds.checked_sub(self.issued_at_epoch_seconds) else {
            return false;
        };
        (0..=effective_max).contains(&age)
    }
}

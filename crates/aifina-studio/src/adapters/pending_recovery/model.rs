//! Data model, canonical integrity sealing, and safe RFC 9457 error builders for form recovery.

use std::collections::BTreeMap;

use aifina_core::{
    ActorId, CurrencyCode, DecisionRefId, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    TenantId, canonicalize_jcs_bytes,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};

use crate::domain::form_session::StateToken;

/// Current durable recovery envelope format version.
pub const RECOVERY_FORMAT_V2: &str = "aifina.form_recovery/v2";

/// Atomic single-file bundle format storing the current envelope and full hash-chained history.
pub const RECOVERY_BUNDLE_FORMAT_V2: &str = "aifina.form_recovery_bundle/v2";

/// Upper bound when decompressing legacy v1 zstd checkpoints (protects against zip bombs).
const MAX_LEGACY_CHECKPOINT_BYTES: usize = 4 * 1024 * 1024;

/// Isolation boundary keys binding a saved draft to one user, database, document, and tab.
///
/// Ephemeral `session_id` is deliberately excluded so drafts survive client restarts and updates.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryOwnerScope {
    /// Owning control-plane tenant.
    pub tenant_id: TenantId,
    /// Owning organization / company.
    pub org_id: OrgId,
    /// Owning actor / user.
    pub actor_id: ActorId,
    /// Local or remote database identifier (never empty).
    pub database_id: String,
    /// Bound document identifier.
    pub document_id: String,
    /// Bound editor instance / tab identifier.
    pub instance_id: String,
}

impl RecoveryOwnerScope {
    /// Validate non-empty scope strings and return a canonical BLAKE3 slot filename stem.
    pub fn slot_key(&self) -> Result<String, ProblemDetails> {
        for (name, val) in [
            ("databaseId", self.database_id.as_str()),
            ("documentId", self.document_id.as_str()),
            ("instanceId", self.instance_id.as_str()),
        ] {
            if val.trim().is_empty() {
                return Err(invalid_payload(&format!("missing or empty {name}")));
            }
        }
        let bytes = canonicalize_jcs_bytes(self).map_err(|e| internal_error(e.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    pub(crate) fn matches_caller(&self, ctx: &TenantCtx, database_id: &str) -> bool {
        self.tenant_id == ctx.tenant_id
            && self.org_id == ctx.org_id
            && self.actor_id == ctx.actor_id
            && self.database_id == database_id
    }
}

/// Exact typed edit carried by an unfinished recovery attempt (zero floats).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PendingChange {
    /// Primary-document quantity encoded as exact decimal `i128` at scale `10^11`.
    Quantity {
        /// Exact decimal integer string (`10^11` scale).
        value_scaled11: String,
    },
    /// Unit price in explicit ISO 4217 currency.
    Price {
        /// Exact minor-unit money value.
        value: Money,
    },
    /// Line amount in explicit ISO 4217 currency.
    Amount {
        /// Exact minor-unit money value.
        value: Money,
    },
}

/// Persisted lifecycle state of a single edit attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum AttemptOutcome {
    /// Captured locally before dispatch.
    Unsent,
    /// Dispatched to the backend; acknowledgement not yet durably recorded.
    InFlight,
    /// Response lost or client restarted before confirmation; blocks new writes until reconciled.
    UnknownOutcome,
    /// Reconciled as applied on the owner at `applied_revision`.
    Confirmed {
        /// Authoritative working revision/sequence after application.
        applied_revision: u32,
    },
    /// Explicitly rejected by the owner.
    Rejected {
        /// Machine-readable RFC 9457 error code.
        code: String,
        /// HTTP status code.
        http_status: u16,
    },
}

/// Unfinished edit intent preserved across restarts until owner reconciliation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingAttemptIntent {
    /// Idempotency key for this single attempt.
    pub attempt_key: PrefixedUlid,
    /// Target row identifier owned by this document.
    pub row_id: PrefixedUlid,
    /// Target editable field binding.
    pub field: String,
    /// Expected working revision/sequence before applying this attempt.
    pub expected_revision: u32,
    /// Recalculation generation associated with this attempt.
    pub recalc_gen: u32,
    /// Exact typed edit payload.
    pub change: PendingChange,
    /// Current persisted attempt outcome.
    pub outcome: AttemptOutcome,
}

/// Per-row draft values and raw unprocessed input retained for safe recovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveredRowDraft {
    /// Stable row identifier.
    pub row_id: PrefixedUlid,
    /// Editable field name.
    pub field: String,
    /// Unprocessed user text preserved across restarts.
    pub raw_input: String,
    /// Last saved storage revision for this row.
    pub saved_revision: u32,
    /// Working draft revision/sequence.
    pub working_revision: u32,
    /// Latest accepted recalculation generation.
    pub recalc_gen: u32,
    /// Optional exact decimal quantity string (`10^11`).
    pub qty_scaled11: Option<String>,
    /// Optional exact unit price.
    pub price: Option<Money>,
    /// Optional exact line amount.
    pub amount: Option<Money>,
    /// Row/document currency.
    pub currency: CurrencyCode,
}

/// Serializable form of [`StateToken`] produced by [`super::super::form_checkpoint`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmbeddedStateToken {
    /// BLAKE3 hex digest of the uncompressed canonical snapshot.
    pub digest: String,
    /// Base64-encoded zstd frame produced by `form_checkpoint`.
    pub compressed_b64: String,
}

impl EmbeddedStateToken {
    /// Wrap a [`StateToken`] for canonical JSON persistence.
    #[must_use]
    pub fn from_state_token(token: &StateToken) -> Self {
        Self {
            digest: blake3::Hash::from_bytes(token.digest).to_hex().to_string(),
            compressed_b64: B64.encode(&token.compressed),
        }
    }

    /// Decode and verify the zstd frame against its BLAKE3 digest.
    pub fn verify_decompress(&self) -> Result<Vec<u8>, ProblemDetails> {
        let compressed = B64
            .decode(&self.compressed_b64)
            .map_err(|e| incompatible_format(&format!("invalid checkpoint base64: {e}")))?;
        let raw = zstd::bulk::decompress(&compressed, MAX_LEGACY_CHECKPOINT_BYTES)
            .map_err(|e| incompatible_format(&format!("invalid checkpoint zstd frame: {e}")))?;
        let actual = blake3::hash(&raw).to_hex().to_string();
        if actual != self.digest {
            return Err(incompatible_format("checkpoint digest mismatch"));
        }
        Ok(raw)
    }
}

/// Payload covered by `integrity_blake3` inside [`RecoveryEnvelope`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryPayload {
    /// Format version (`"aifina.form_recovery/v2"`).
    pub format_version: String,
    /// Owner/database/document/instance isolation keys.
    pub owner_scope: RecoveryOwnerScope,
    /// Managed form schema key (e.g. `"docs.goods_receipt"`).
    pub schema_id: String,
    /// RBAC/ABAC policy epoch captured when the draft was saved.
    pub policy_epoch: u64,
    /// Partner/staff revocation epoch captured when the draft was saved.
    pub staff_epoch: u64,
    /// Last persisted storage revision at snapshot time.
    pub base_saved_revision: u32,
    /// Working draft revision/sequence at snapshot time.
    pub base_working_revision: u32,
    /// Per-row draft state keyed by stable row ID string.
    pub rows: BTreeMap<String, RecoveredRowDraft>,
    /// Pending unfinished attempt, if any.
    pub pending_intent: Option<PendingAttemptIntent>,
    /// Scoped draft notifications (never visible to other companies or actors).
    pub notifications: Vec<String>,
    /// Optional content-addressed checkpoint from [`super::super::form_checkpoint`].
    pub checkpoint: Option<EmbeddedStateToken>,
}

/// Canonical self-verifying durable recovery envelope (v2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryEnvelope {
    /// Versioned recovery payload.
    #[serde(flatten)]
    pub payload: RecoveryPayload,
    /// BLAKE3 hex digest of canonical RFC 8785 JCS bytes of `payload`.
    pub integrity_blake3: String,
}

impl RecoveryEnvelope {
    /// Construct and seal a v2 recovery envelope from validated fields.
    pub fn seal(mut payload: RecoveryPayload) -> Result<Self, ProblemDetails> {
        payload.format_version = RECOVERY_FORMAT_V2.to_owned();
        if payload.schema_id.trim().is_empty() {
            return Err(invalid_payload("missing or empty schemaId"));
        }
        payload.owner_scope.slot_key()?;
        for (row_key, draft) in &payload.rows {
            if row_key != draft.row_id.as_str() {
                return Err(invalid_payload("row map key does not match draft.rowId"));
            }
        }
        if let Some(intent) = &payload.pending_intent
            && !payload.rows.is_empty()
            && !payload.rows.contains_key(intent.row_id.as_str())
        {
            return Err(invalid_payload(
                "pending intent references a row missing from draft state",
            ));
        }
        let integrity_blake3 = payload_digest_hex(&payload)?;
        Ok(Self {
            payload,
            integrity_blake3,
        })
    }

    /// Produce a freshly sealed envelope with confirmed intent, updated row revision/value, and valid digest.
    pub fn apply_confirmed_outcome(
        &self,
        applied_revision: u32,
        recalc_gen: u32,
        row_id: &PrefixedUlid,
        change: &PendingChange,
    ) -> Result<Self, ProblemDetails> {
        let mut payload = self.payload.clone();
        payload.base_working_revision = applied_revision;
        if let Some(intent) = payload.pending_intent.as_mut() {
            intent.outcome = AttemptOutcome::Confirmed { applied_revision };
            intent.recalc_gen = recalc_gen;
        }
        if let Some(row) = payload.rows.get_mut(row_id.as_str()) {
            row.working_revision = applied_revision;
            row.recalc_gen = recalc_gen;
            match change {
                PendingChange::Quantity { value_scaled11 } => {
                    row.qty_scaled11 = Some(value_scaled11.clone());
                }
                PendingChange::Price { value } => row.price = Some(*value),
                PendingChange::Amount { value } => row.amount = Some(*value),
            }
        }
        Self::seal(payload)
    }

    /// Serialize to canonical RFC 8785 JCS bytes.
    pub fn to_jcs_bytes(&self) -> Result<Vec<u8>, ProblemDetails> {
        canonicalize_jcs_bytes(self).map_err(|e| internal_error(e.to_string()))
    }

    /// Verify format version, BLAKE3 integrity, and optional embedded `form_checkpoint`.
    pub fn verify(&self) -> Result<(), ProblemDetails> {
        if self.payload.format_version != RECOVERY_FORMAT_V2 {
            return Err(incompatible_format(&format!(
                "unsupported formatVersion '{}'",
                self.payload.format_version
            )));
        }
        let expected = payload_digest_hex(&self.payload)?;
        if self.integrity_blake3 != expected {
            return Err(incompatible_format("recovery envelope digest mismatch"));
        }
        if let Some(cp) = &self.payload.checkpoint {
            cp.verify_decompress()?;
        }
        Ok(())
    }
}

pub(crate) fn payload_digest_hex(payload: &RecoveryPayload) -> Result<String, ProblemDetails> {
    let bytes = canonicalize_jcs_bytes(payload).map_err(|e| internal_error(e.to_string()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Safe opaque 403 error carrying only a support `decisionRef` (zero draft/id leakage).
#[must_use]
pub fn safe_access_denied() -> ProblemDetails {
    let mut problem = ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Access to the saved draft is denied. Contact support with the reference ID.",
    )
    .with_status(403)
    .with_hint(
        "Provide the support reference (decisionRef) to your administrator. No draft data was disclosed or modified.",
    );
    problem.problem_type = "urn:aifina:problem:auth:permission_denied".to_owned();
    problem.title = "Access denied".to_owned();
    problem.category = "permission_failure".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem.decision_ref = Some(DecisionRefId::generate().to_string());
    problem
}

/// 422 error for incompatible/future or tampered recovery records left untouched for compatible readers.
#[must_use]
pub fn incompatible_format(detail: &str) -> ProblemDetails {
    let mut problem = ProblemDetails::from_code("aifina.studio.incompatible_recovery_format", detail)
        .with_status(422)
        .with_hint(
            "Original recovery bytes were left untouched for a compatible reader. Writes to this slot are closed.",
        );
    problem.problem_type = "urn:aifina:problem:studio:incompatible_recovery_format".to_owned();
    problem.title = "Incompatible recovery format".to_owned();
    problem.category = "plugin_incompatible".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem
}

/// 422 error returned when writes are blocked to preserve an incompatible or legacy record.
#[must_use]
pub fn write_closed() -> ProblemDetails {
    let mut problem = ProblemDetails::from_code(
        "aifina.studio.recovery_write_closed",
        "writes are closed to preserve an incompatible or legacy recovery format",
    )
    .with_status(422)
    .with_hint("Use a compatible reader to inspect or migrate the preserved record.");
    problem.problem_type = "urn:aifina:problem:studio:recovery_write_closed".to_owned();
    problem.title = "Recovery write closed".to_owned();
    problem.category = "plugin_incompatible".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem
}

/// 409 error when an authoritative owner confirmation conflicts with the pending intent.
#[must_use]
pub fn reconciliation_mismatch(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.reconciliation_mismatch", detail)
        .with_status(409)
        .with_hint("Do not send a second edit; verify the authoritative document revision.")
}

/// 422 validation error for malformed recovery scopes or envelopes.
#[must_use]
pub fn invalid_payload(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail).with_status(422)
}

pub(crate) fn internal_error(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.invalid_session", detail).with_status(500)
}

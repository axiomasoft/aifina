//! Explicit confirmed batch posting contracts and authorization checks.
//!
//! Binds a posting attempt to an exact set of `(docId, expectedRevision, sourceKey)`
//! entries via a canonical RFC 8785 JCS digest, enforces the distinct `doc.primary.post`
//! capability (separate from approval/read-only roles), and classifies period-lock
//! refusals so callers can stop cleanly and resume only unchanged open documents.
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_core::{ActorKind, DocumentId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Ability required to post confirmed documents to the statutory/operational ledger.
pub const DOC_PRIMARY_POST_ABILITY: &str = "doc.primary.post";
/// Contract version for confirmed batch posting requests and receipts.
pub const CONFIRMED_POSTING_BATCH_VERSION: u32 = 1;

/// One explicitly confirmed document revision included in a posting batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmedDocEntry {
    /// Target document identifier.
    pub doc_id: DocumentId,
    /// Exact draft revision confirmed by the accountant before posting.
    pub expected_revision: i64,
    /// Optional upstream row key (for example a statement transaction ULID).
    #[serde(default)]
    pub source_key: Option<String>,
    /// Per-document idempotency key used for atomic F10 posting.
    pub attempt_key: String,
}

/// Explicitly confirmed batch of document revisions bound to one caller intent key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmedPostingBatch {
    /// Batch-level idempotency intent key.
    pub intent_key: String,
    /// Canonical JCS SHA-256 digest over `(org_id, canonical_entries)`.
    pub expected_digest: String,
    /// Exact confirmed documents and revisions.
    pub entries: Vec<ConfirmedDocEntry>,
}

/// Durable outcome recorded for a single document inside a confirmed posting batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BatchRowOutcome {
    /// Document and sealed journal group committed atomically.
    Posted {
        /// Committed `fin_posting_group.id`.
        posting_group_id: String,
        /// Primary sealed journal entry identifier.
        journal_entry_id: String,
        /// Number of sealed entries verified in `fin_entry_seal`.
        sealed_entry_count: usize,
        /// Revision after posting.
        posted_revision: i64,
    },
    /// Document refused because its economic period is closed or unconfigured.
    PeriodClosed {
        /// Calendar period (`YYYY-MM`) that blocked posting.
        period: String,
        /// Stable RFC 9457 error code.
        code: String,
        /// Human-readable refusal detail.
        detail: String,
    },
    /// Document revision drifted from the confirmed snapshot.
    VersionDrift {
        /// Confirmed revision.
        expected_revision: i64,
        /// Live revision read from storage (if present).
        actual_revision: Option<i64>,
    },
    /// Processing stopped because the caller's role or permission was revoked mid-batch.
    StoppedRevoked {
        /// Stable revocation error code.
        code: String,
    },
    /// Document has not been attempted yet.
    Open {
        /// Optional reason when left open after an interrupted run.
        reason: Option<String>,
    },
    /// Document failed without leaving partial ledger effects.
    Failed {
        /// Stable RFC 9457 error code.
        code: String,
        /// Human-readable refusal detail.
        detail: String,
    },
}

/// Require a distinct, writable, human `doc.primary.post` permission.
pub fn require_document_post_ability(
    ctx: &TenantCtx,
    require_human: bool,
) -> Result<(), ProblemDetails> {
    if require_human && ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Human actor required to confirm document posting",
        )
        .with_status(403));
    }
    let Some(persona) = PersonaId::parse(&ctx.active_role_id) else {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Active role is not permitted to post documents",
        )
        .with_status(403));
    };
    let spec = persona.spec();
    if spec.read_only {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Read-only role cannot post documents",
        )
        .with_status(403));
    }
    let allowed = lookup_ability(DOC_PRIMARY_POST_ABILITY)
        .is_some_and(|a| spec.ability_mask.contains_bit(a.bit_index));
    if !allowed {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Active role lacks doc.primary.post permission",
        )
        .with_status(403));
    }
    Ok(())
}

/// Compute the canonical RFC 8785 JCS SHA-256 digest of a confirmed posting batch.
pub fn compute_batch_digest(
    org_id: &str,
    entries: &[ConfirmedDocEntry],
) -> Result<String, ProblemDetails> {
    let mut canonical: Vec<(&str, i64, Option<&str>, &str)> = entries
        .iter()
        .map(|e| {
            (
                e.doc_id.as_str(),
                e.expected_revision,
                e.source_key.as_deref().map(str::trim),
                e.attempt_key.trim(),
            )
        })
        .collect();
    canonical.sort();
    jcs_sha256_hex(&(CONFIRMED_POSTING_BATCH_VERSION, org_id, canonical)).map_err(crate::invalid)
}

impl ConfirmedPostingBatch {
    /// Validate caller permission, entry uniqueness, positive revisions, and digest binding.
    pub fn validate(&self, ctx: &TenantCtx, require_human: bool) -> Result<(), ProblemDetails> {
        require_document_post_ability(ctx, require_human)?;
        if self.intent_key.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.key_missing",
                "intentKey is required",
            )
            .with_status(400));
        }
        if self.entries.is_empty() {
            return Err(
                crate::invalid("confirmed posting batch must not be empty").with_status(400)
            );
        }
        let mut docs = BTreeSet::new();
        let mut sources = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        for entry in &self.entries {
            if entry.expected_revision < 1 {
                return Err(crate::invalid("expectedRevision must be >= 1").with_status(400));
            }
            let attempt = entry.attempt_key.trim();
            if attempt.is_empty() {
                return Err(crate::invalid("attemptKey must not be empty").with_status(400));
            }
            if !docs.insert(entry.doc_id.as_str()) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.duplicate_document",
                    "Duplicate docId in confirmed posting batch",
                )
                .with_status(409));
            }
            if !attempts.insert(attempt) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.duplicate_attempt_key",
                    "Duplicate attemptKey in confirmed posting batch",
                )
                .with_status(409));
            }
            if let Some(ref src) = entry.source_key {
                let s = src.trim();
                if s.is_empty() {
                    return Err(crate::invalid("sourceKey must not be empty").with_status(400));
                }
                if !sources.insert(s) {
                    return Err(ProblemDetails::from_code(
                        "aifina.validation.duplicate_source_key",
                        "Duplicate sourceKey in confirmed posting batch",
                    )
                    .with_status(409));
                }
            }
        }
        let actual = compute_batch_digest(ctx.org_id.as_str(), &self.entries)?;
        if actual != self.expected_digest {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "Confirmed posting batch digest does not match document list or revisions",
            )
            .with_status(409));
        }
        Ok(())
    }
}

/// Returns `true` when an error indicates a closed or locked accounting period.
pub fn is_period_lock_error(err: &ProblemDetails) -> bool {
    matches!(
        err.code.as_str(),
        "aifina.ledger.period_locked" | "aifina.ledger.period_closed"
    ) || err.detail.contains("ERR_PERIOD_CLOSED")
}

//! Access verification, authoritative owner outcome parsing, and reconciliation ports/adapters.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorId, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, TenantId};
use serde_json::Value;

use super::model::{
    PendingAttemptIntent, PendingChange, RecoveryEnvelope, RecoveryOwnerScope,
    reconciliation_mismatch,
};

/// Live authorization verifier checked before disclosing, listing, or mutating any recovered draft.
pub trait RecoveryAccessVerifier {
    /// Current RBAC/ABAC policy epoch for the caller.
    fn live_policy_epoch(&self, ctx: &TenantCtx) -> u64;
    /// Current partner/staff revocation epoch for the caller.
    fn live_staff_epoch(&self, ctx: &TenantCtx) -> u64;
    /// Whether the caller currently holds read access to `schema_id` / `document_id`.
    fn can_read_document(&self, ctx: &TenantCtx, schema_id: &str, document_id: &str) -> bool;
}

/// Production host verifier driven by live caller epochs and granted `(tenant, org, actor, doc)` reads.
#[derive(Clone, Debug)]
pub struct TenantPolicyAccessVerifier {
    live_policy_epochs: BTreeMap<(TenantId, OrgId), u64>,
    live_staff_epochs: BTreeMap<(TenantId, OrgId), u64>,
    readable_docs: BTreeSet<(TenantId, OrgId, ActorId, String)>,
}

impl TenantPolicyAccessVerifier {
    /// Construct an empty fail-closed verifier.
    #[must_use]
    pub fn new() -> Self {
        Self {
            live_policy_epochs: BTreeMap::new(),
            live_staff_epochs: BTreeMap::new(),
            readable_docs: BTreeSet::new(),
        }
    }

    /// Record the current authoritative policy and staff epochs for an organization.
    pub fn set_org_epochs(&mut self, tenant: TenantId, org: OrgId, policy: u64, staff: u64) {
        self.live_policy_epochs
            .insert((tenant.clone(), org.clone()), policy);
        self.live_staff_epochs.insert((tenant, org), staff);
    }

    /// Grant document read access to one actor in one organization.
    pub fn grant_read(&mut self, tenant: TenantId, org: OrgId, actor: ActorId, doc_id: String) {
        self.readable_docs.insert((tenant, org, actor, doc_id));
    }

    /// Revoke document read access for one actor in one organization.
    pub fn revoke_read(&mut self, tenant: &TenantId, org: &OrgId, actor: &ActorId, doc_id: &str) {
        self.readable_docs.remove(&(
            tenant.clone(),
            org.clone(),
            actor.clone(),
            doc_id.to_owned(),
        ));
    }
}

impl Default for TenantPolicyAccessVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl RecoveryAccessVerifier for TenantPolicyAccessVerifier {
    fn live_policy_epoch(&self, ctx: &TenantCtx) -> u64 {
        self.live_policy_epochs
            .get(&(ctx.tenant_id.clone(), ctx.org_id.clone()))
            .copied()
            .unwrap_or(u64::MAX)
    }

    fn live_staff_epoch(&self, ctx: &TenantCtx) -> u64 {
        self.live_staff_epochs
            .get(&(ctx.tenant_id.clone(), ctx.org_id.clone()))
            .copied()
            .unwrap_or(u64::MAX)
    }

    fn can_read_document(&self, ctx: &TenantCtx, _schema_id: &str, document_id: &str) -> bool {
        self.readable_docs.contains(&(
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            ctx.actor_id.clone(),
            document_id.to_owned(),
        ))
    }
}

/// Authoritative owner outcome returned during recovery reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerOutcome {
    /// Owner explicitly confirms no committed effect for `attempt_key`.
    NotApplied,
    /// Owner confirms the exact operation was committed at `applied_revision`.
    Applied {
        /// Originating idempotency key echoed by the owner.
        attempt_key: PrefixedUlid,
        /// Target row ID echoed by the owner.
        row_id: PrefixedUlid,
        /// Target field echoed by the owner.
        field: String,
        /// Authoritative sequence/revision published by the owner.
        applied_revision: u32,
        /// Recalculation generation echoed by the owner (equals `sequence` on `form-preview`).
        recalc_gen: u32,
        /// Exact committed change echoed by the owner.
        change: PendingChange,
    },
    /// Owner holds a concurrent foreign change that must be reviewed manually.
    Conflict {
        /// Current working revision on the owner.
        remote_revision: u32,
        /// Human-readable summary of the divergence.
        remote_summary: String,
    },
    /// Owner could not be reached or has no authoritative record; keep writes blocked.
    Unavailable,
}

impl OwnerOutcome {
    /// Parse a real `POST /api/v1/ui/form-preview` or `QueryAttemptOutcome` JSON response
    /// produced by `aifina-api/src/routes/analytics.rs` (where `cascadeGen == sequence`).
    pub fn from_form_preview_response(
        scope: &RecoveryOwnerScope,
        schema_id: &str,
        intent: &PendingAttemptIntent,
        response: &Value,
    ) -> Result<Self, ProblemDetails> {
        if let Some(status) = response.get("status").and_then(Value::as_str) {
            if status == "unknown" || status == "unavailable" {
                return Ok(Self::Unavailable);
            }
            if status == "not_applied" {
                return Ok(Self::NotApplied);
            }
            if status != "applied" {
                return Err(reconciliation_mismatch(&format!(
                    "unexpected attempt outcome status '{status}'"
                )));
            }
        }
        let ack_op = response["ackClientOpId"]
            .as_str()
            .ok_or_else(|| reconciliation_mismatch("missing ackClientOpId"))?;
        let attempt_key =
            PrefixedUlid::parse(ack_op).map_err(|e| reconciliation_mismatch(&e.to_string()))?;
        if response["documentId"].as_str() != Some(scope.document_id.as_str()) {
            return Err(reconciliation_mismatch("response documentId mismatch"));
        }
        if response["schemaId"].as_str() != Some(schema_id) {
            return Err(reconciliation_mismatch("response schemaId mismatch"));
        }
        // `QueryAttemptOutcome` may originate from a prior session/instance of the same actor+doc.
        if response.get("status").and_then(Value::as_str) != Some("applied")
            && response["instanceId"].as_str() != Some(scope.instance_id.as_str())
        {
            return Err(reconciliation_mismatch("response instanceId mismatch"));
        }
        let applied_revision = u32::try_from(
            response["sequence"]
                .as_u64()
                .ok_or_else(|| reconciliation_mismatch("missing sequence"))?,
        )
        .map_err(|_| reconciliation_mismatch("sequence overflow"))?;
        let recalc_gen = u32::try_from(
            response["cascadeGen"]
                .as_u64()
                .ok_or_else(|| reconciliation_mismatch("missing cascadeGen"))?,
        )
        .map_err(|_| reconciliation_mismatch("cascadeGen overflow"))?;
        // In live `aifina-api/src/routes/analytics.rs`, single-cell edits always publish `cascadeGen == sequence`.
        if recalc_gen != applied_revision {
            return Err(reconciliation_mismatch(
                "backend cascadeGen does not match sequence",
            ));
        }
        let patch = response["patch"]
            .as_array()
            .and_then(|arr| arr.first())
            .ok_or_else(|| reconciliation_mismatch("missing patch entry"))?;
        let expected_path = format!("/rows/{}/{}", intent.row_id, intent.field);
        if patch["path"].as_str() != Some(expected_path.as_str()) {
            return Err(reconciliation_mismatch("response patch path mismatch"));
        }
        let money: Money = serde_json::from_value(patch["value"].clone())
            .map_err(|e| reconciliation_mismatch(&format!("invalid patch money: {e}")))?;
        let change = match intent.change {
            PendingChange::Price { .. } => PendingChange::Price { value: money },
            PendingChange::Amount { .. } => PendingChange::Amount { value: money },
            PendingChange::Quantity { .. } => {
                return Err(reconciliation_mismatch(
                    "form-preview patch carries money, not quantity",
                ));
            }
        };
        Ok(Self::Applied {
            attempt_key,
            row_id: intent.row_id.clone(),
            field: intent.field.clone(),
            applied_revision,
            recalc_gen,
            change,
        })
    }
}

/// Port querying the authoritative owner for an in-flight or unknown-outcome attempt.
pub trait OutcomeReconciler {
    /// Query the owner for `intent` within `scope`.
    fn query_outcome(
        &self,
        ctx: &TenantCtx,
        scope: &RecoveryOwnerScope,
        intent: &PendingAttemptIntent,
    ) -> OwnerOutcome;
}

type ReceiptKey = (TenantId, OrgId, ActorId, String, PrefixedUlid);

/// Host reconciler backed by session-independent authoritative owner receipts.
///
/// Missing receipts return [`OwnerOutcome::Unavailable`] (fail closed) instead of guessing `NotApplied`.
#[derive(Clone, Debug, Default)]
pub struct ReceiptIndexReconciler {
    receipts: BTreeMap<ReceiptKey, (String, Value)>,
}

impl ReceiptIndexReconciler {
    /// Create an empty reconciler (all unknown attempts stay blocked until recorded).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a real `form-preview` or `QueryAttemptOutcome` JSON response for later session recovery.
    pub fn record_response(
        &mut self,
        ctx: &TenantCtx,
        document_id: String,
        schema_id: String,
        attempt_key: PrefixedUlid,
        response: Value,
    ) {
        self.receipts.insert(
            (
                ctx.tenant_id.clone(),
                ctx.org_id.clone(),
                ctx.actor_id.clone(),
                document_id,
                attempt_key,
            ),
            (schema_id, response),
        );
    }
}

impl OutcomeReconciler for ReceiptIndexReconciler {
    fn query_outcome(
        &self,
        ctx: &TenantCtx,
        scope: &RecoveryOwnerScope,
        intent: &PendingAttemptIntent,
    ) -> OwnerOutcome {
        let key = (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            ctx.actor_id.clone(),
            scope.document_id.clone(),
            intent.attempt_key.clone(),
        );
        let Some((schema_id, response)) = self.receipts.get(&key) else {
            return OwnerOutcome::Unavailable;
        };
        OwnerOutcome::from_form_preview_response(scope, schema_id, intent, response)
            .unwrap_or(OwnerOutcome::Unavailable)
    }
}

/// Continuation verdict returned after access and outcome verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinuationStatus {
    /// No pending unfinished attempt; draft can continue normally.
    Clean,
    /// Owner confirmed the pending attempt was NOT applied; retry with the same key is safe.
    ReadyToRetry {
        /// Idempotency key to reuse.
        attempt_key: PrefixedUlid,
    },
    /// Owner confirmed the pending attempt was applied exactly once.
    ReconciledApplied {
        /// Authoritative working revision/sequence after reconciliation.
        applied_revision: u32,
    },
    /// Owner reported a concurrent conflict; automatic advancement is halted.
    ConflictRequiresReview {
        /// Remote working revision.
        remote_revision: u32,
        /// Human-readable conflict summary.
        remote_summary: String,
    },
    /// Outcome could not be determined; subsequent edits remain blocked.
    BlockedUnknownOutcome,
}

impl ContinuationStatus {
    /// Fail closed unless the draft is clean, reconciled, or confirmed safe to retry.
    pub fn ensure_can_continue(&self) -> Result<(), ProblemDetails> {
        match self {
            Self::Clean | Self::ReadyToRetry { .. } | Self::ReconciledApplied { .. } => Ok(()),
            Self::ConflictRequiresReview { .. } => Err(ProblemDetails::from_code(
                "aifina.studio.edit_conflict",
                "concurrent owner change detected; review before continuing",
            )
            .with_status(409)),
            Self::BlockedUnknownOutcome => Err(ProblemDetails::from_code(
                "aifina.studio.unknown_outcome_pending",
                "reconcile pending attempt outcome before sending another edit",
            )
            .with_status(409)),
        }
    }
}

/// Verified recovery snapshot opened by [`super::store::FileRecoveryStore::open_and_verify`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenedRecovery {
    /// Current v2 envelope verified for caller scope, epochs, permission, integrity, and outcome.
    V2 {
        /// Verified durable envelope (re-sealed with updated revision/value if confirmed).
        envelope: Box<RecoveryEnvelope>,
        /// Verified continuation verdict.
        continuation: ContinuationStatus,
    },
    /// Legacy v1 `form_checkpoint` (`StateToken`) read in read-only compatibility mode.
    LegacyV1 {
        /// BLAKE3 hex digest of the uncompressed v1 snapshot.
        digest_hex: String,
        /// Snapshot sequence number.
        sequence: u32,
        /// Snapshot cascade generation.
        cascade_gen: u32,
        /// Snapshot currency code.
        currency: String,
        /// Row keys present in the legacy snapshot.
        row_keys: Vec<String>,
        /// Verified canonical JCS bytes of the v1 snapshot.
        raw_jcs_bytes: Vec<u8>,
    },
}

pub(crate) fn caller_authorized(
    verifier: &dyn RecoveryAccessVerifier,
    ctx: &TenantCtx,
    env: &RecoveryEnvelope,
) -> bool {
    verifier.live_policy_epoch(ctx) == env.payload.policy_epoch
        && verifier.live_staff_epoch(ctx) == env.payload.staff_epoch
        && verifier.can_read_document(
            ctx,
            &env.payload.schema_id,
            &env.payload.owner_scope.document_id,
        )
}

pub(crate) fn reconcile_envelope(
    mut env: RecoveryEnvelope,
    ctx: &TenantCtx,
    scope: &RecoveryOwnerScope,
    reconciler: &dyn OutcomeReconciler,
) -> Result<(RecoveryEnvelope, ContinuationStatus), ProblemDetails> {
    use super::model::AttemptOutcome;
    let status = match env.payload.pending_intent.clone() {
        None => ContinuationStatus::Clean,
        Some(intent) => match intent.outcome {
            AttemptOutcome::Unsent => ContinuationStatus::ReadyToRetry {
                attempt_key: intent.attempt_key,
            },
            AttemptOutcome::Confirmed { applied_revision } => {
                ContinuationStatus::ReconciledApplied { applied_revision }
            }
            AttemptOutcome::Rejected { .. } => ContinuationStatus::Clean,
            AttemptOutcome::InFlight | AttemptOutcome::UnknownOutcome => {
                match reconciler.query_outcome(ctx, scope, &intent) {
                    OwnerOutcome::NotApplied => ContinuationStatus::ReadyToRetry {
                        attempt_key: intent.attempt_key,
                    },
                    OwnerOutcome::Applied {
                        attempt_key,
                        row_id,
                        field,
                        applied_revision,
                        recalc_gen,
                        change,
                    } => {
                        let expected_rev = intent
                            .expected_revision
                            .checked_add(1)
                            .ok_or_else(|| reconciliation_mismatch("revision overflow"))?;
                        if attempt_key != intent.attempt_key
                            || row_id != intent.row_id
                            || field != intent.field
                            || applied_revision != expected_rev
                            || recalc_gen != intent.recalc_gen
                            || change != intent.change
                        {
                            return Err(reconciliation_mismatch(
                                "owner confirmation does not match pending intent",
                            ));
                        }
                        env = env.apply_confirmed_outcome(
                            applied_revision,
                            recalc_gen,
                            &row_id,
                            &change,
                        )?;
                        ContinuationStatus::ReconciledApplied { applied_revision }
                    }
                    OwnerOutcome::Conflict {
                        remote_revision,
                        remote_summary,
                    } => ContinuationStatus::ConflictRequiresReview {
                        remote_revision,
                        remote_summary,
                    },
                    OwnerOutcome::Unavailable => ContinuationStatus::BlockedUnknownOutcome,
                }
            }
        },
    };
    Ok((env, status))
}

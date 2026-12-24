//! Scoped durable recovery for pending form drafts and unfinished edit attempts.
//!
//! Guarantees:
//! - Preserves format version, owner scope keys, per-row draft state, raw input, and pending intent.
//! - Isolates records strictly by `(tenant_id, org_id, actor_id, database_id, document_id, instance_id)`.
//! - Verifies caller scope and live authorization epochs (`policy_epoch`, `staff_epoch`, read perm)
//!   before disclosing any draft values, notifications, or intent details.
//! - Refuses access with a safe opaque `decision_ref` (zero data or identifier leakage).
//! - Leaves incompatible/future format bytes untouched and closes writes for that slot.
//! - Reads legacy v1 `form_checkpoint` (`StateToken`) snapshots in read-only compatibility mode.
//! - Persists via two-phase staging + atomic rename + append-only commit journal (never deletes history).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_core::{
    ActorId, CurrencyCode, DecisionRefId, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    TenantId, canonicalize_jcs_bytes,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::form_session::StateToken;

/// Current durable recovery envelope format version.
pub const RECOVERY_FORMAT_V2: &str = "aifina.form_recovery/v2";

/// Upper bound when decompressing legacy v1 zstd checkpoints (protects against zip bombs).
const MAX_LEGACY_CHECKPOINT_BYTES: usize = 4 * 1024 * 1024;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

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

    fn matches_caller(&self, ctx: &TenantCtx, database_id: &str) -> bool {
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
        /// Authoritative working revision after application.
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
    /// Expected working revision before applying this attempt.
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
    /// Working draft revision.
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

/// Serializable form of [`StateToken`] produced by [`super::form_checkpoint`].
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
    /// Working draft revision at snapshot time.
    pub base_working_revision: u32,
    /// Per-row draft state keyed by stable row ID string.
    pub rows: BTreeMap<String, RecoveredRowDraft>,
    /// Pending unfinished attempt, if any.
    pub pending_intent: Option<PendingAttemptIntent>,
    /// Scoped draft notifications (never visible to other companies or actors).
    pub notifications: Vec<String>,
    /// Optional content-addressed checkpoint from [`super::form_checkpoint`].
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

/// Live authorization verifier checked before disclosing or continuing any recovered draft.
pub trait RecoveryAccessVerifier {
    /// Current RBAC/ABAC policy epoch for the caller.
    fn live_policy_epoch(&self, ctx: &TenantCtx) -> u64;
    /// Current partner/staff revocation epoch for the caller.
    fn live_staff_epoch(&self, ctx: &TenantCtx) -> u64;
    /// Whether the caller currently holds read access to `schema_id` / `document_id`.
    fn can_read_document(&self, ctx: &TenantCtx, schema_id: &str, document_id: &str) -> bool;
}

/// Authoritative owner outcome returned during recovery reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerOutcome {
    /// Owner has no committed effect for `attempt_key`.
    NotApplied,
    /// Owner confirms the exact operation was committed at `applied_revision`.
    Applied {
        /// Originating idempotency key echoed by the owner.
        attempt_key: PrefixedUlid,
        /// Target row ID echoed by the owner.
        row_id: PrefixedUlid,
        /// Target field echoed by the owner.
        field: String,
        /// Working revision published by the owner.
        applied_revision: u32,
        /// Recalculation generation echoed by the owner.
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
    /// Owner could not be reached (e.g. offline / 503); caller must keep writes blocked.
    Unavailable,
}

impl OwnerOutcome {
    /// Parse a real `POST /api/v1/ui/form-preview` HTTP response (`aifina-api/src/routes/analytics.rs`).
    pub fn from_form_preview_response(
        scope: &RecoveryOwnerScope,
        schema_id: &str,
        intent: &PendingAttemptIntent,
        response: &Value,
    ) -> Result<Self, ProblemDetails> {
        let ack_op = response["ackClientOpId"]
            .as_str()
            .ok_or_else(|| reconciliation_mismatch("missing ackClientOpId"))?;
        let attempt_key =
            PrefixedUlid::parse(ack_op).map_err(|e| reconciliation_mismatch(&e.to_string()))?;
        if response["documentId"].as_str() != Some(scope.document_id.as_str()) {
            return Err(reconciliation_mismatch("response documentId mismatch"));
        }
        if response["instanceId"].as_str() != Some(scope.instance_id.as_str()) {
            return Err(reconciliation_mismatch("response instanceId mismatch"));
        }
        if response["schemaId"].as_str() != Some(schema_id) {
            return Err(reconciliation_mismatch("response schemaId mismatch"));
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
        /// Authoritative working revision after reconciliation.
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

/// Verified recovery snapshot opened by [`FileRecoveryStore::open_and_verify`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenedRecovery {
    /// Current v2 envelope verified for caller scope, epochs, permission, integrity, and outcome.
    V2 {
        /// Verified durable envelope (intent updated if owner confirmed application).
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

/// Handle returned by [`FileRecoveryStore::begin_write`] before durable commit.
#[derive(Debug)]
pub struct StagedRecoveryWrite {
    slot_key: String,
    staging_path: PathBuf,
    final_path: PathBuf,
    attempt_key: Option<PrefixedUlid>,
    digest_blake3: String,
    format_version: String,
    schema_id: String,
    working_revision: u32,
    committed: bool,
}

impl Drop for StagedRecoveryWrite {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.staging_path);
        }
    }
}

/// Outcome of committing a staged write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// Newly committed and appended to the journal.
    Committed {
        /// Monotonic per-slot journal sequence number.
        journal_seq: u64,
    },
    /// Idempotent replay of an already-committed `(attempt_key, digest_blake3)`.
    AlreadyCommitted {
        /// Original journal sequence number.
        journal_seq: u64,
    },
}

/// Append-only journal record preserved for crash reconciliation and rollback verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryJournalEntry {
    /// Monotonic 1-based sequence number inside this slot's journal.
    pub journal_seq: u64,
    /// Envelope format version.
    pub format_version: String,
    /// Schema key.
    pub schema_id: String,
    /// Working revision written.
    pub working_revision: u32,
    /// Optional attempt idempotency key.
    pub attempt_key: Option<PrefixedUlid>,
    /// BLAKE3 digest of the committed envelope bytes.
    pub digest_blake3: String,
}

/// Filesystem-backed two-phase recovery store with append-only journal and write fences.
pub struct FileRecoveryStore {
    root: PathBuf,
    writes_halted: bool,
    fenced_slots: BTreeSet<String>,
}

impl FileRecoveryStore {
    /// Open (creating if absent) a recovery directory.
    pub fn open_dir(root: impl Into<PathBuf>) -> Result<Self, ProblemDetails> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| internal_error(e.to_string()))?;
        Ok(Self {
            root,
            writes_halted: false,
            fenced_slots: BTreeSet::new(),
        })
    }

    /// Stop all new writes across the store (rollback reconciliation barrier).
    pub fn halt_writes(&mut self) {
        self.writes_halted = true;
    }

    /// Resume writes after reconciliation completes (slots fenced for incompatible formats stay closed).
    pub fn resume_writes(&mut self) {
        self.writes_halted = false;
    }

    /// True if the slot was fenced because an incompatible or legacy format was observed.
    #[must_use]
    pub fn is_slot_write_closed(&self, scope: &RecoveryOwnerScope) -> bool {
        scope
            .slot_key()
            .is_ok_and(|k| self.fenced_slots.contains(&k))
    }

    /// Raw persisted bytes for `scope`, proving incompatible or legacy files stay untouched.
    pub fn raw_bytes(&self, scope: &RecoveryOwnerScope) -> Result<Option<Vec<u8>>, ProblemDetails> {
        let path = self.record_path(&scope.slot_key()?);
        if !path.exists() {
            return Ok(None);
        }
        fs::read(path)
            .map(Some)
            .map_err(|e| internal_error(e.to_string()))
    }

    /// Read append-only commit history for `scope` (never truncated or deleted).
    pub fn journal_entries(
        &self,
        scope: &RecoveryOwnerScope,
    ) -> Result<Vec<RecoveryJournalEntry>, ProblemDetails> {
        let path = self.journal_path(&scope.slot_key()?);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let file = File::open(path).map_err(|e| internal_error(e.to_string()))?;
        let mut out = Vec::new();
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|e| internal_error(e.to_string()))?;
            if line.trim().is_empty() {
                continue;
            }
            let entry: RecoveryJournalEntry =
                serde_json::from_str(&line).map_err(|e| internal_error(e.to_string()))?;
            out.push(entry);
        }
        Ok(out)
    }

    /// List document/instance slots belonging strictly to `(ctx.tenant_id, ctx.org_id, ctx.actor_id, database_id)`.
    ///
    /// Never returns values, identifiers, or notifications owned by another company, tenant, actor, or DB.
    pub fn list_scopes_for_caller(
        &self,
        ctx: &TenantCtx,
        database_id: &str,
    ) -> Result<Vec<RecoveryOwnerScope>, ProblemDetails> {
        let mut scopes = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| internal_error(e.to_string()))? {
            let entry = entry.map_err(|e| internal_error(e.to_string()))?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".rec.json") {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if val["formatVersion"].as_str() != Some(RECOVERY_FORMAT_V2) {
                continue;
            }
            let Ok(scope) = serde_json::from_value::<RecoveryOwnerScope>(val["ownerScope"].clone())
            else {
                continue;
            };
            if scope.matches_caller(ctx, database_id) {
                scopes.push(scope);
            }
        }
        scopes.sort();
        Ok(scopes)
    }

    /// Store raw pre-existing bytes verbatim (used to seed legacy v1 or future-version fixtures).
    pub fn seed_raw_record(
        &self,
        scope: &RecoveryOwnerScope,
        bytes: &[u8],
    ) -> Result<(), ProblemDetails> {
        let path = self.record_path(&scope.slot_key()?);
        let mut f = File::create(path).map_err(|e| internal_error(e.to_string()))?;
        f.write_all(bytes)
            .map_err(|e| internal_error(e.to_string()))?;
        f.sync_all().map_err(|e| internal_error(e.to_string()))
    }

    /// Phase 1: validate fences and envelope, then write to a synced temporary staging file.
    pub fn begin_write(
        &mut self,
        scope: &RecoveryOwnerScope,
        envelope: &RecoveryEnvelope,
    ) -> Result<StagedRecoveryWrite, ProblemDetails> {
        if self.writes_halted {
            return Err(ProblemDetails::from_code(
                "aifina.studio.recovery_writes_halted",
                "recovery writes are halted for reconciliation or rollback",
            )
            .with_status(503));
        }
        let slot_key = scope.slot_key()?;
        if envelope.payload.owner_scope != *scope {
            return Err(invalid_payload("envelope ownerScope does not match slot"));
        }
        envelope.verify()?;
        self.check_existing_format_writable(&slot_key)?;

        let bytes = envelope.to_jcs_bytes()?;
        let digest_blake3 = blake3::hash(&bytes).to_hex().to_string();
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging_path = self.root.join(format!("{slot_key}.staging.{seq}.tmp"));
        let final_path = self.record_path(&slot_key);
        let mut file = File::create(&staging_path).map_err(|e| internal_error(e.to_string()))?;
        file.write_all(&bytes)
            .map_err(|e| internal_error(e.to_string()))?;
        file.sync_all().map_err(|e| internal_error(e.to_string()))?;

        Ok(StagedRecoveryWrite {
            slot_key,
            staging_path,
            final_path,
            attempt_key: envelope
                .payload
                .pending_intent
                .as_ref()
                .map(|i| i.attempt_key.clone()),
            digest_blake3,
            format_version: envelope.payload.format_version.clone(),
            schema_id: envelope.payload.schema_id.clone(),
            working_revision: envelope.payload.base_working_revision,
            committed: false,
        })
    }

    /// Abort an uncommitted staged write without touching the existing record or journal.
    pub fn abort(&self, mut staged: StagedRecoveryWrite) -> Result<(), ProblemDetails> {
        staged.committed = true;
        if staged.staging_path.exists() {
            fs::remove_file(&staged.staging_path).map_err(|e| internal_error(e.to_string()))?;
        }
        Ok(())
    }

    /// Phase 2: atomically publish the staged file and append a journal entry (idempotent by key+digest).
    pub fn commit(
        &mut self,
        mut staged: StagedRecoveryWrite,
    ) -> Result<CommitOutcome, ProblemDetails> {
        if self.writes_halted {
            return Err(ProblemDetails::from_code(
                "aifina.studio.recovery_writes_halted",
                "recovery writes are halted for reconciliation or rollback",
            )
            .with_status(503));
        }
        self.check_existing_format_writable(&staged.slot_key)?;
        let journal = self.journal_entries_by_key(&staged.slot_key)?;
        if let Some(existing) = journal.iter().find(|e| {
            e.digest_blake3 == staged.digest_blake3 && e.attempt_key == staged.attempt_key
        }) {
            staged.committed = true;
            let _ = fs::remove_file(&staged.staging_path);
            return Ok(CommitOutcome::AlreadyCommitted {
                journal_seq: existing.journal_seq,
            });
        }
        fs::rename(&staged.staging_path, &staged.final_path)
            .map_err(|e| internal_error(e.to_string()))?;
        staged.committed = true;
        let next_seq = journal.last().map_or(1, |e| e.journal_seq + 1);
        let entry = RecoveryJournalEntry {
            journal_seq: next_seq,
            format_version: staged.format_version.clone(),
            schema_id: staged.schema_id.clone(),
            working_revision: staged.working_revision,
            attempt_key: staged.attempt_key.clone(),
            digest_blake3: staged.digest_blake3.clone(),
        };
        let line = canonicalize_jcs_bytes(&entry).map_err(|e| internal_error(e.to_string()))?;
        let mut jf = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.journal_path(&staged.slot_key))
            .map_err(|e| internal_error(e.to_string()))?;
        jf.write_all(&line)
            .and_then(|()| jf.write_all(b"\n"))
            .and_then(|()| jf.sync_all())
            .map_err(|e| internal_error(e.to_string()))?;
        Ok(CommitOutcome::Committed {
            journal_seq: next_seq,
        })
    }

    /// Open a saved draft, enforce scope & live access FIRST, verify format, and reconcile pending intent.
    pub fn open_and_verify(
        &mut self,
        ctx: &TenantCtx,
        caller_database_id: &str,
        scope: &RecoveryOwnerScope,
        verifier: &dyn RecoveryAccessVerifier,
        reconciler: &dyn OutcomeReconciler,
    ) -> Result<Option<OpenedRecovery>, ProblemDetails> {
        let slot_key = scope.slot_key()?;
        // 1. Check caller scope isolation BEFORE reading or disclosing anything.
        if !scope.matches_caller(ctx, caller_database_id) {
            return Err(safe_access_denied());
        }
        let path = self.record_path(&slot_key);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|e| internal_error(e.to_string()))?;
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                // Before surfacing a format problem, verify the caller still has document read access.
                if !verifier.can_read_document(ctx, "", &scope.document_id) {
                    return Err(safe_access_denied());
                }
                self.fenced_slots.insert(slot_key);
                return Err(incompatible_format("unreadable recovery record preserved"));
            }
        };

        // 2. Check legacy v1 StateToken snapshot (`form_checkpoint`) read-only compatibility.
        if value.get("formatVersion").is_none()
            && value.get("digest").is_some()
            && value.get("compressedB64").is_some()
        {
            if !verifier.can_read_document(ctx, "", &scope.document_id) {
                return Err(safe_access_denied());
            }
            let cp: EmbeddedStateToken = serde_json::from_value(value)
                .map_err(|e| incompatible_format(&format!("invalid legacy checkpoint: {e}")))?;
            let raw_jcs_bytes = cp.verify_decompress().inspect_err(|_| {
                self.fenced_slots.insert(slot_key.clone());
            })?;
            let parsed: Value = serde_json::from_slice(&raw_jcs_bytes)
                .map_err(|e| incompatible_format(&format!("invalid v1 snapshot json: {e}")))?;
            let row_keys = parsed["rows"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            // Keep legacy v1 bytes read-only until explicitly migrated.
            self.fenced_slots.insert(slot_key);
            return Ok(Some(OpenedRecovery::LegacyV1 {
                digest_hex: cp.digest,
                sequence: u32::try_from(parsed["sequence"].as_u64().unwrap_or(0)).unwrap_or(0),
                cascade_gen: u32::try_from(parsed["cascadeGen"].as_u64().unwrap_or(0)).unwrap_or(0),
                currency: parsed["currency"].as_str().unwrap_or_default().to_owned(),
                row_keys,
                raw_jcs_bytes,
            }));
        }

        // 3. Incompatible / future format: verify read access first, fence writes, leave bytes untouched.
        if value["formatVersion"].as_str() != Some(RECOVERY_FORMAT_V2) {
            if !verifier.can_read_document(ctx, "", &scope.document_id) {
                return Err(safe_access_denied());
            }
            self.fenced_slots.insert(slot_key);
            return Err(incompatible_format(
                "incompatible recovery format; original record preserved for compatible reader",
            ));
        }

        let mut envelope: RecoveryEnvelope = serde_json::from_value(value).map_err(|_| {
            self.fenced_slots.insert(slot_key.clone());
            incompatible_format("malformed v2 recovery envelope; original record preserved")
        })?;
        // 4. Verify scope equality, live epochs, and read permission BEFORE disclosing payload.
        if envelope.payload.owner_scope != *scope
            || !envelope
                .payload
                .owner_scope
                .matches_caller(ctx, caller_database_id)
            || verifier.live_policy_epoch(ctx) != envelope.payload.policy_epoch
            || verifier.live_staff_epoch(ctx) != envelope.payload.staff_epoch
            || !verifier.can_read_document(
                ctx,
                &envelope.payload.schema_id,
                &envelope.payload.owner_scope.document_id,
            )
        {
            return Err(safe_access_denied());
        }
        // 5. Verify integrity after access succeeds.
        if let Err(err) = envelope.verify() {
            self.fenced_slots.insert(slot_key);
            return Err(err);
        }

        // 6. Reconcile unfinished attempt outcome with authoritative owner before continuation.
        let continuation = match envelope.payload.pending_intent.clone() {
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
                            if let Some(slot_intent) = envelope.payload.pending_intent.as_mut() {
                                slot_intent.outcome =
                                    AttemptOutcome::Confirmed { applied_revision };
                            }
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

        Ok(Some(OpenedRecovery::V2 {
            envelope: Box::new(envelope),
            continuation,
        }))
    }

    fn check_existing_format_writable(&mut self, slot_key: &str) -> Result<(), ProblemDetails> {
        if self.fenced_slots.contains(slot_key) {
            return Err(write_closed());
        }
        let path = self.record_path(slot_key);
        if !path.exists() {
            return Ok(());
        }
        let bytes = fs::read(&path).map_err(|e| internal_error(e.to_string()))?;
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            self.fenced_slots.insert(slot_key.to_owned());
            return Err(write_closed());
        };
        if value["formatVersion"].as_str() != Some(RECOVERY_FORMAT_V2) {
            self.fenced_slots.insert(slot_key.to_owned());
            return Err(write_closed());
        }
        Ok(())
    }

    fn journal_entries_by_key(
        &self,
        slot_key: &str,
    ) -> Result<Vec<RecoveryJournalEntry>, ProblemDetails> {
        let path = self.journal_path(slot_key);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let file = File::open(path).map_err(|e| internal_error(e.to_string()))?;
        let mut out = Vec::new();
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|e| internal_error(e.to_string()))?;
            if line.trim().is_empty() {
                continue;
            }
            out.push(serde_json::from_str(&line).map_err(|e| internal_error(e.to_string()))?);
        }
        Ok(out)
    }

    fn record_path(&self, slot_key: &str) -> PathBuf {
        self.root.join(format!("{slot_key}.rec.json"))
    }

    fn journal_path(&self, slot_key: &str) -> PathBuf {
        self.root.join(format!("{slot_key}.journal.jsonl"))
    }
}

fn payload_digest_hex(payload: &RecoveryPayload) -> Result<String, ProblemDetails> {
    let bytes = canonicalize_jcs_bytes(payload).map_err(|e| internal_error(e.to_string()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn safe_access_denied() -> ProblemDetails {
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

fn incompatible_format(detail: &str) -> ProblemDetails {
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

fn write_closed() -> ProblemDetails {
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

fn reconciliation_mismatch(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.reconciliation_mismatch", detail)
        .with_status(409)
        .with_hint("Do not send a second edit; verify the authoritative document revision.")
}

fn invalid_payload(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail).with_status(422)
}

fn internal_error(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.invalid_session", detail).with_status(500)
}

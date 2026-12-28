//! Atomic recovery bundle format and hash-chained history verification.

use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use serde::{Deserialize, Serialize};

use super::model::{
    AttemptOutcome, RECOVERY_BUNDLE_FORMAT_V2, RECOVERY_FORMAT_V2, RecoveryEnvelope,
    incompatible_format, internal_error,
};

/// Full append-only history entry retained inside [`RecoveryBundle`] for rollback transfer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryHistoryEntry {
    /// Monotonic 1-based sequence number.
    pub journal_seq: u64,
    /// Hash link to the previous entry (`None` for entry 1).
    pub prev_digest: Option<String>,
    /// Optional attempt idempotency key.
    pub attempt_key: Option<PrefixedUlid>,
    /// Envelope BLAKE3 digest.
    pub envelope_digest: String,
    /// Complete verified snapshot enabling rollback transfer without data loss.
    pub snapshot: RecoveryEnvelope,
    /// Hash covering `(journal_seq, prev_digest, attempt_key, envelope_digest)`.
    pub entry_digest: String,
}

/// Alias kept for existing journal consumers.
pub type RecoveryJournalEntry = RecoveryHistoryEntry;

/// Atomic single-file bundle uniting the current snapshot and its hash-chained journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryBundle {
    /// Always [`RECOVERY_BUNDLE_FORMAT_V2`].
    pub format_version: String,
    /// Current verified snapshot (equals `history.last().snapshot`).
    pub current: RecoveryEnvelope,
    /// Non-empty append-only history chain.
    pub history: Vec<RecoveryHistoryEntry>,
}

pub(crate) fn compute_entry_digest(
    journal_seq: u64,
    prev_digest: Option<&str>,
    attempt_key: Option<&PrefixedUlid>,
    envelope_digest: &str,
) -> Result<String, ProblemDetails> {
    let bytes = canonicalize_jcs_bytes(&serde_json::json!({
        "journalSeq": journal_seq,
        "prevDigest": prev_digest,
        "attemptKey": attempt_key,
        "envelopeDigest": envelope_digest,
    }))
    .map_err(|e| internal_error(e.to_string()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

pub(crate) fn is_valid_outcome_transition(
    prev: &RecoveryEnvelope,
    next: &RecoveryEnvelope,
) -> bool {
    let (Some(pi), Some(ni)) = (&prev.payload.pending_intent, &next.payload.pending_intent) else {
        return false;
    };
    let same_identity = pi.attempt_key == ni.attempt_key
        && pi.row_id == ni.row_id
        && pi.field == ni.field
        && pi.expected_revision == ni.expected_revision
        && pi.change == ni.change
        && prev.payload.owner_scope == next.payload.owner_scope
        && prev.payload.schema_id == next.payload.schema_id;
    let allowed_transition = matches!(
        (&pi.outcome, &ni.outcome),
        (
            AttemptOutcome::Unsent | AttemptOutcome::InFlight | AttemptOutcome::UnknownOutcome,
            AttemptOutcome::Confirmed { .. } | AttemptOutcome::Rejected { .. }
        )
    );
    same_identity && allowed_transition
}

pub(crate) fn parse_and_verify_bundle(bytes: &[u8]) -> Result<RecoveryBundle, ProblemDetails> {
    let val: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| incompatible_format("malformed recovery json preserved"))?;
    match val["formatVersion"].as_str() {
        Some(RECOVERY_FORMAT_V2) => {
            let env: RecoveryEnvelope = serde_json::from_value(val)
                .map_err(|_| incompatible_format("malformed v2 envelope preserved"))?;
            env.verify()?;
            let env_digest = blake3::hash(&env.to_jcs_bytes()?).to_hex().to_string();
            let attempt_key = env
                .payload
                .pending_intent
                .as_ref()
                .map(|i| i.attempt_key.clone());
            let entry_digest = compute_entry_digest(1, None, attempt_key.as_ref(), &env_digest)?;
            Ok(RecoveryBundle {
                format_version: RECOVERY_BUNDLE_FORMAT_V2.to_owned(),
                current: env.clone(),
                history: vec![RecoveryHistoryEntry {
                    journal_seq: 1,
                    prev_digest: None,
                    attempt_key,
                    envelope_digest: env_digest,
                    snapshot: env,
                    entry_digest,
                }],
            })
        }
        Some(RECOVERY_BUNDLE_FORMAT_V2) => {
            let bundle: RecoveryBundle = serde_json::from_value(val)
                .map_err(|_| incompatible_format("malformed v2 bundle preserved"))?;
            bundle.current.verify()?;
            if bundle.history.is_empty() {
                return Err(incompatible_format(
                    "empty recovery bundle history preserved",
                ));
            }
            let mut prev: Option<&str> = None;
            for (idx, e) in bundle.history.iter().enumerate() {
                e.snapshot.verify()?;
                if e.snapshot.payload.owner_scope != bundle.current.payload.owner_scope {
                    return Err(incompatible_format(
                        "recovery history owner scope mismatch preserved",
                    ));
                }
                let env_digest = blake3::hash(&e.snapshot.to_jcs_bytes()?)
                    .to_hex()
                    .to_string();
                let want_seq = idx as u64 + 1;
                let want_digest =
                    compute_entry_digest(want_seq, prev, e.attempt_key.as_ref(), &env_digest)?;
                if e.journal_seq != want_seq
                    || e.prev_digest.as_deref() != prev
                    || e.envelope_digest != env_digest
                    || e.entry_digest != want_digest
                {
                    return Err(incompatible_format(
                        "recovery history hash chain mismatch preserved",
                    ));
                }
                prev = Some(&e.entry_digest);
            }
            if bundle
                .history
                .last()
                .is_none_or(|last| last.snapshot != bundle.current)
            {
                return Err(incompatible_format(
                    "bundle current snapshot diverges from history",
                ));
            }
            Ok(bundle)
        }
        _ => Err(incompatible_format(
            "incompatible recovery format preserved",
        )),
    }
}

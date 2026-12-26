//! Immutable receipt for late-document posting executed by explicit `D1` decision reference.
use super::{
    late_date_decision::{LATE_DATE_DECISION_SCHEMA_V2, LateDateResolution},
    late_document_router::CorrectionOrigin,
};
use crate::domain::{coa::BookScope, journal::ReconBridgeCode};
use aifina_core::{
    ActorKind, BusinessDate, DocumentId, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx,
    WireMoney, canonicalize_jcs_string,
};
use serde::{Deserialize, Serialize};

/// Persisted receipt linking a sealed posting group to its `D1` decision and `external_part_key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateDocumentPostingByDecisionReceipt {
    /// Contract schema version (`"2"`).
    pub schema_version: String,
    /// Distinct idempotency key used for posting (never equal to `D1` `intent_key`).
    pub posting_intent_key: String,
    /// Organization identifier (`org_...`).
    pub org_id: String,
    /// Authenticated human actor who executed the posting.
    pub actor_id: String,
    /// Target accounting book (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key (e.g. shift / subledger document part).
    pub external_part_key: String,
    /// Referenced `D1` date-decision identifier (`drf_...`).
    pub decision_id: PrefixedUlid,
    /// Digest of the referenced `D1` receipt verified under lock.
    pub decision_digest: String,
    /// Authorized routing resolution applied.
    pub resolution: LateDateResolution,
    /// Effective statutory posting date applied to the journal.
    pub occurred_on: BusinessDate,
    /// Effective target period (`YYYY-MM`) of `occurred_on`.
    pub target_period: String,
    /// Sealed statutory journal entry identifier.
    pub entry_id: JournalEntryId,
    /// Sealed posting group identifier.
    pub posting_group_id: JournalEntryId,
    /// Persisted amendment delta identifier when Art. 54 bars current deduction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amended_delta_id: Option<PrefixedUlid>,
    /// Persisted VAT register entry identifier when VAT is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_registration_id: Option<PrefixedUlid>,
    /// Resolved PBU 22 account origin.
    pub origin: CorrectionOrigin,
    /// Reconciliation bridge code persisted on the group.
    pub recon_bridge_code: ReconBridgeCode,
    /// Exact signed net amount (`positive = expense`, `negative = revenue`).
    pub net_amount: WireMoney,
    /// Current-year tax-deductible NU amount posted on the statutory line.
    pub nu_amount: WireMoney,
    /// Comparative BFO restatement year when routed through equity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retro_bfo_restatement_year: Option<i16>,
    /// Verified package digest provenance.
    pub pack_sha256: String,
    /// Verified rule snapshot digest provenance.
    pub rule_snapshot_hash: String,
    /// Canonical SHA-256 of the posting payload excluding `posting_intent_key`.
    pub body_digest: String,
    /// True when returned via `posting_intent_key` replay without creating a second posting group.
    pub replayed_without_new_posting: bool,
    /// Posting timestamp (UTC epoch ms).
    pub posted_at_ms: i64,
}

impl LateDocumentPostingByDecisionReceipt {
    /// Serializes this receipt as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.late_posting_serialize_failed", e.to_string())
                .with_status(500)
        })
    }

    /// Returns true if this receipt conforms to schema version `"2"`.
    #[must_use]
    pub fn is_v2(&self) -> bool {
        self.schema_version == LATE_DATE_DECISION_SCHEMA_V2
    }
}

/// Admit privileged human personas to post a late document by explicit `D1` decision reference.
///
/// Separate from date-decision authority so posting requires human identity, an authorized
/// accounting role, and the explicit `ledger.entry.post` ability.
pub fn authorize_late_posting(
    ctx: &TenantCtx,
    has_post_ability: bool,
) -> Result<(), ProblemDetails> {
    if ctx.actor_kind == ActorKind::Human
        && has_post_ability
        && ctx.visible_direction_ids == "*"
        && matches!(
            ctx.active_role_id
                .strip_prefix("builtin.")
                .unwrap_or(&ctx.active_role_id),
            "chief_accountant" | "cfo" | "owner" | "standalone_owner"
        )
    {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "authorized human with full direction scope and ledger.entry.post ability required for decision-bound posting",
        )
        .with_status(403))
    }
}

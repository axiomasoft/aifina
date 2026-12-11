//! Immutable posting and its database identities.
use super::{PostingGroup, storno::Reversal};
use aifina_core::{JournalEntryId, PrefixedUlid};
use serde::{Deserialize, Serialize};

/// Persisted journal entry classification (`fin_journal_entry.entry_kind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalEntryKind {
    /// Standard posting entry.
    Regular,
    /// Full or partial reversal entry.
    Storno,
    /// Advance-to-obligation clearing entry (`clearing_entry` / closed-period reclass).
    SettlementClearing,
    /// Four-leg open-period payment reclassification (`retro_reclass`, mixed red/positive lines).
    SettlementReclass,
    /// Late cost allocation over stock lot lineage (`cost_adjustment`).
    CostAdjustment,
    /// Multi-mode foreign-exchange revaluation (`fx_revaluation`).
    FxRevaluation,
    /// Month-close DAG posting (`month_close`).
    MonthClose,
    /// Year-end balance reformation (`year_reformation`).
    YearReformation,
}

impl JournalEntryKind {
    /// Canonical database string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Storno => "storno",
            Self::SettlementClearing => "settlement_clearing",
            Self::SettlementReclass => "settlement_reclass",
            Self::CostAdjustment => "cost_adjustment",
            Self::FxRevaluation => "fx_revaluation",
            Self::MonthClose => "month_close",
            Self::YearReformation => "year_reformation",
        }
    }
}

/// Per-line reversal link for mixed reclassification entries (`settlement_reclass`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineReversalRef {
    /// Original sealed `fin_journal_line.id` reversed by this red line.
    pub original_line_id: PrefixedUlid,
}

/// Assigned identities retained in the receipt transaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryIdentity {
    /// Header and seal have the same ID.
    pub id: JournalEntryId,
    /// Stable primary key per line.
    pub line_ids: Vec<PrefixedUlid>,
    /// Physical correspondence pair identities in emission order.
    pub pair_ids: Vec<PrefixedUlid>,
    /// Digest for the monthly analytic projection of each line.
    pub analytic_slices: Vec<String>,
    /// Maps reversal lines to original lines.
    pub reversal: Option<Reversal>,
    /// Explicit entry classification when other than regular/storno.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_kind: Option<JournalEntryKind>,
    /// Per-line reversal links for `settlement_reclass` (empty for regular/storno entries).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_reversals: Vec<Option<LineReversalRef>>,
    /// Month-close run identity when emitted or reversed by `MonthCloseDAG`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_run_id: Option<PrefixedUlid>,
}
/// Tenant-owned immutable group with all identities needed for replay and reversal.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedGroup {
    /// Group identity.
    pub id: JournalEntryId,
    /// Audit explanation for a reversal.
    pub reason: Option<String>,
    /// Validated emissions.
    pub posting: PostingGroup,
    /// Header and line identities in emission order.
    pub identities: Vec<EntryIdentity>,
    /// Forces dual-leg `is_sensitive_entry = true` for payroll postings regardless of article slot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_sensitive: bool,
}

//! Data types for snapshot-pinned multi-currency consolidation reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, DateRange, Money, OrgId, PrefixedUlid, TaxId,
};
use aifina_ledger::domain::coa::BookScope;
use serde::{Deserialize, Serialize};

use crate::{consolidation::PerimeterMember, reports::ReportLine};

/// Row grain used to prevent double-counting pre-aggregated subtotals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailLevel {
    /// Leaf journal line eligible for aggregation.
    Detail,
    /// Pre-aggregated subtotal line; excluded from sums.
    Subtotal,
}

/// Lifecycle state of an intercompany elimination pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EliminationPairStatus {
    /// Mutually confirmed; counted once per currency.
    Confirmed,
    /// Pair missing a counterparty or referencing an out-of-perimeter member.
    Broken,
    /// Counterparties disagree on amount or terms.
    Disputed,
    /// Awaiting confirmation.
    Unconfirmed,
}

/// Reference linking an `MGMT_ELIM` line to its intercompany pair and source details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EliminationPairRef {
    /// Stable pair identifier (prefixed ULID).
    pub pair_id: PrefixedUlid,
    /// First member organization.
    pub member_a: OrgId,
    /// Second member organization.
    pub member_b: OrgId,
    /// Current pair confirmation state.
    pub status: EliminationPairStatus,
    /// Detail line IDs contributing to this pair (for drilldown and return navigation).
    pub source_line_ids: Vec<PrefixedUlid>,
}

/// Reason an entity is explicitly excluded from consolidation perimeter (non-secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// Entity is outside the group consolidation perimeter.
    OutsideConsolidationPerimeter,
    /// Entity is below materiality threshold.
    Immaterial,
    /// Entity is classified as held for sale.
    HeldForSale,
}

/// Documented, authorized exclusion from consolidation perimeter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedEntity {
    /// Excluded organization ID (visible only to authorized callers).
    pub org_id: OrgId,
    /// Machine-readable exclusion reason.
    pub reason: ExclusionReason,
    /// Reference to policy/decision explaining the exclusion.
    pub basis: String,
}

/// Single input row evaluated inside a pinned consolidation snapshot.
#[derive(Debug, Clone)]
pub struct ConsolidationEntry {
    /// Filing unit attached to this line.
    pub filing_unit_id: TaxId,
    /// Business direction/segment code governing row visibility.
    pub direction_id: String,
    /// Underlying journal line.
    pub line: ReportLine,
    /// Explicit currency; `None` models missing/unknown currency (never defaulted to `RUB`).
    pub currency: Option<CurrencyCode>,
    /// Leaf detail vs pre-aggregated subtotal.
    pub level: DetailLevel,
    /// Intercompany pair metadata (required for `BookScope::MgmtElim` lines).
    pub elimination_pair: Option<EliminationPairRef>,
    /// Whether the current caller is authorized to inspect this line.
    pub authorized: bool,
}

/// Pinned authorization and scope metadata for one consolidation read attempt.
#[derive(Debug, Clone)]
pub struct SnapshotContext {
    /// Reporting/parent organization.
    pub org_id: OrgId,
    /// Single reporting book (normally `BookScope::Mgmt`).
    pub book: BookScope,
    /// Authorized directions requested by the caller (`"*"` for all directions).
    pub direction_ids: BTreeSet<String>,
    /// Active consolidation perimeter members (order-independent).
    pub perimeter: Vec<PerimeterMember>,
    /// Explicitly excluded entities whose omission is documented.
    pub excluded_entities: Vec<ExcludedEntity>,
    /// Authorization policy version (`policy_epoch`).
    pub policy_epoch: u64,
    /// Immutable snapshot identifier.
    pub snapshot_id: String,
    /// Unique identifier of this read/reconciliation attempt.
    pub attempt_key: String,
    /// Latest previously confirmed version identifier for comparison on failure.
    pub last_confirmed_version: Option<String>,
    /// Authenticated caller actor ID.
    pub actor: ActorId,
    /// Journal watermark pinned by the snapshot.
    pub watermark: u64,
    /// Secret key authenticating continuation cursors and drill-down tokens.
    pub hmac_key: [u8; 32],
    /// Whether the underlying storage read finished completely without truncation.
    pub read_complete: bool,
}

/// Classification of empty vs restricted states (never conflated).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmptyKind {
    /// At least one authorized row is present.
    NotEmpty,
    /// Authorized read completed with zero matching rows.
    ConfirmedEmpty,
    /// Access revoked or denied; no detail may be shown.
    Forbidden,
}

/// Reason a full consolidated total is withheld (`complete == false`, `total == None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteReason {
    /// One or more rows lack a verified currency code.
    UnknownCurrency,
    /// Elimination pair references a missing/out-of-perimeter member.
    EliminationBroken,
    /// Elimination pair has conflicting amounts, currencies, or endpoints.
    EliminationDisputed,
    /// Elimination pair is not yet confirmed.
    EliminationUnconfirmed,
    /// Source read was truncated or interrupted.
    IncompleteRead,
    /// Caller lacks full perimeter/direction access; composition is explicitly restricted.
    PermissionRevoked,
    /// Snapshot scope or authorization epoch changed between pages.
    ScopeChanged,
    /// Line outside active perimeter and without documented exclusion.
    OutOfPerimeter,
    /// Full total explicitly closed during safe fallback/rollback.
    GrandTotalClosed,
}

/// Grouped `ROLLUP`/`CUBE` bucket for a single currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyGroupRow {
    /// `GROUPING(filing_unit, org, account)` mask (`0,1,3,7` for `ROLLUP`, `0..=7` for `CUBE`).
    pub grp_mask: u8,
    /// Grouping filing unit (`None` when rolled up).
    pub filing_unit_id: Option<TaxId>,
    /// Grouping organization (`None` when rolled up).
    pub org_id: Option<OrgId>,
    /// Grouping account (`None` when rolled up).
    pub account: Option<AccountId>,
    /// Sum of authorized `MGMT` detail lines in this bucket.
    pub mgmt_total: Money,
    /// Sum of unique confirmed `MGMT_ELIM` pair adjustments in this bucket.
    pub elim_total: Money,
    /// Consolidated bucket total (`None` when grand total is withheld).
    pub consolidated_total: Option<Money>,
}

/// Bookmark enabling navigation from an elimination pair back to a specific detail line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineBookmark {
    /// Target journal line identifier.
    pub line_id: PrefixedUlid,
    /// Snapshot identifier the bookmark belongs to.
    pub snapshot_id: String,
    /// Policy epoch at issue time.
    pub policy_epoch: u64,
    /// 1-based position in the canonical ordered detail stream.
    pub position: usize,
    /// 1-based page number for the active `page_size`.
    pub page_number: usize,
}

/// Public detail view of a confirmed elimination pair (zero hidden counterparty data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairSummary {
    /// Pair identifier.
    pub pair_id: PrefixedUlid,
    /// First member org.
    pub member_a: OrgId,
    /// Second member org.
    pub member_b: OrgId,
    /// Currency of the adjustment.
    pub currency: CurrencyCode,
    /// Signed elimination adjustment counted once.
    pub adjustment: Money,
    /// Current pair status.
    pub status: EliminationPairStatus,
    /// Source detail line IDs linking back to the detail list.
    pub source_line_ids: Vec<PrefixedUlid>,
    /// Bookmarks pointing to each authorized source line inside the current snapshot.
    pub source_bookmarks: Vec<LineBookmark>,
}

/// Per-currency reconciliation outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyReconciliation {
    /// Currency partition key.
    pub currency: CurrencyCode,
    /// Sum of authorized `MGMT` leaf detail lines before elimination (`None` if scope incomplete).
    pub pre_elim_total: Option<Money>,
    /// Sum of deduplicated confirmed `MGMT_ELIM` adjustments (`None` if scope incomplete).
    pub elim_total: Option<Money>,
    /// Consolidated total `pre_elim_total + elim_total` (`None` whenever incomplete/restricted).
    pub consolidated_total: Option<Money>,
    /// Whether this currency partition is complete and reconciled.
    pub complete: bool,
    /// Reason if incomplete.
    pub incomplete_reason: Option<IncompleteReason>,
    /// `ROLLUP` grouped rows (`grp_mask` in `{0,1,3,7}`).
    pub rollup_rows: Vec<CurrencyGroupRow>,
    /// `CUBE` grouped rows (`grp_mask` in `0..=7`).
    pub cube_rows: Vec<CurrencyGroupRow>,
    /// Verified equality between `ROLLUP` and `CUBE` grand totals (`grp_mask == 7`).
    pub rollup_cube_matched: bool,
}

/// Authorized detail row emitted inside a paginated snapshot slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailRowView {
    /// Canonical line identifier.
    pub line_id: PrefixedUlid,
    /// Owning member organization.
    pub org_id: OrgId,
    /// Filing unit.
    pub filing_unit_id: TaxId,
    /// Account.
    pub account: AccountId,
    /// Posting date.
    pub occurred_on: BusinessDate,
    /// Row book (`Mgmt` or `MgmtElim`).
    pub book: BookScope,
    /// Direction code.
    pub direction_id: String,
    /// Verified row amount in row currency.
    pub amount: Money,
    /// 1-based canonical position across the snapshot.
    pub position: usize,
    /// Linked confirmed elimination pair IDs (empty if not part of a pair).
    pub linked_pair_ids: Vec<PrefixedUlid>,
    /// HMAC-authenticated direct drill-down URI bound to this row's scope.
    pub drilldown_token: String,
}

/// Complete reconciliation result for one snapshot read attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotReconciliation {
    /// Pinned snapshot ID.
    pub snapshot_id: String,
    /// Attempt key submitted by caller.
    pub attempt_key: String,
    /// Last confirmed version identifier supplied for mismatch comparison.
    pub last_confirmed_version: Option<String>,
    /// Policy epoch under which this read was evaluated.
    pub policy_epoch: u64,
    /// Period from compiled `SemanticQueryPlan`.
    pub period: DateRange,
    /// Reporting book.
    pub book: BookScope,
    /// Active direction filter.
    pub direction_ids: BTreeSet<String>,
    /// Whether the entire requested perimeter is complete and reconciled.
    pub complete: bool,
    /// True when the result was narrowed due to revoked/restricted access.
    pub restricted_scope: bool,
    /// Empty-vs-forbidden discriminator.
    pub empty_kind: EmptyKind,
    /// Primary reason if `complete == false`.
    pub incomplete_reason: Option<IncompleteReason>,
    /// Whether the supplied continuation cursor was valid for this snapshot/epoch.
    pub cursor_valid: bool,
    /// Number of `DetailLevel::Subtotal` rows intentionally ignored.
    pub ignored_subtotal_count: usize,
    /// Count of duplicate occurrences of confirmed elimination pairs deduplicated.
    pub deduplicated_pair_count: usize,
    /// Documented, authorized entity exclusions (e.g. company C).
    pub explained_exclusions: Vec<ExcludedEntity>,
    /// Per-currency reconciled results (empty when there are no authorized rows — no `RUB` fallback).
    pub currencies: BTreeMap<CurrencyCode, CurrencyReconciliation>,
    /// Confirmed elimination pairs indexed by `pair_id`.
    pub pairs: BTreeMap<PrefixedUlid, PairSummary>,
    /// Authorized detail rows for the requested page.
    pub page_rows: Vec<DetailRowView>,
    /// HMAC-authenticated cursor for the next page, if more authorized rows exist.
    pub next_cursor: Option<String>,
    /// Deterministic RFC 8785 JCS SHA-256 digest of complete reconciliation totals.
    pub reconciliation_digest: Option<String>,
}

//! Typed period commands and transaction-bound pinned policy / routing repository ports.
use crate::domain::{
    coa::{AccountVersion, BookScope},
    journal::PostingGroup,
    periods::late_date_decision::LateDocumentDateDecisionReceipt,
    periods::late_posting_receipt::LateDocumentPostingByDecisionReceipt,
    periods::statutory_policy::{
        AmendedTaxDeltaRecord, FiscalYearTaxState, PinnedStatutoryPolicy, PinnedTaxRate,
        TaxPeriodLockSnapshot, require_sha256_hex,
    },
    periods::vat_lineage_types::{
        BuyerConsentRecord, LotLineageGraph, LotLineageRecord, VatRegisterRecord,
    },
    settlement::PeriodLockState,
};
use crate::ports::journal::JournalRepository;
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx,
};

/// Explicit request sent through the ordinary journal command bus.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SoftPost {
    /// Complete balanced set of book emissions.
    pub posting: PostingGroup,
    /// Explanation stored with the posting and entry-specific permission.
    pub reason: String,
}

/// Fields supplied by a caller requesting a book period transition at a specific epoch.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockCommand {
    /// Target book.
    pub book_code: BookScope,
    /// Any date within the month addressed.
    pub period_date: BusinessDate,
    /// Optimistic concurrency version.
    pub expected_epoch: i64,
    /// Basis for the audit record (or owners' resolution reference for BFO seal).
    pub reason: String,
    /// Second actor authorizes this requester.
    pub requester_id: Option<aifina_core::ActorId>,
    /// Approval consumed at the bound epoch.
    pub approval_id: Option<PrefixedUlid>,
}

impl LockCommand {
    /// Validate allowed combinations against the verified caller.
    pub fn validate(&self, key: &str, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        let role = ctx
            .active_role_id
            .strip_prefix("builtin.")
            .unwrap_or(&ctx.active_role_id);
        let allowed = match key {
            "ledger.period.soft_close" => {
                matches!(role, "owner" | "standalone_owner" | "cfo")
                    && self.requester_id.is_none()
                    && self.approval_id.is_none()
            }
            "ledger.period.hard_close" | "ledger.period.seal_bfo" => {
                matches!(
                    role,
                    "owner" | "standalone_owner" | "chief_accountant" | "cfo"
                ) && self.requester_id.is_none()
                    && self.approval_id.is_none()
            }
            "ledger.period.approve_reopen" => {
                matches!(role, "owner" | "chief_accountant")
                    && self
                        .requester_id
                        .as_ref()
                        .is_some_and(|id| id != &ctx.actor_id)
                    && self.approval_id.is_none()
            }
            "ledger.period.reopen" => {
                matches!(role, "owner" | "chief_accountant")
                    && self.requester_id.is_none()
                    && self.approval_id.is_some()
            }
            _ => false,
        };
        if !allowed
            || ctx.actor_kind != ActorKind::Human
            || self.reason.trim().is_empty()
            || self.expected_epoch < 1
            || self.book_code == BookScope::Shared
            || ctx.visible_direction_ids != "*"
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_period_transition",
                "full book authority, period epoch and reason required",
            )
            .with_status(403));
        }
        Ok(())
    }
}

/// Target state for a tax period lock transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxLockTargetStatus {
    /// Initial filing seal (`OPEN -> DECLARATION_FILED`).
    DeclarationFiled,
    /// Cameral inspection final seal (`DECLARATION_FILED -> CAMERAL_CLOSED_SEALED`).
    CameralClosedSealed,
}

impl TaxLockTargetStatus {
    /// Canonical SQL/wire status string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeclarationFiled => "DECLARATION_FILED",
            Self::CameralClosedSealed => "CAMERAL_CLOSED_SEALED",
        }
    }
}

/// Transition a tax period lock (`OPEN -> DECLARATION_FILED -> CAMERAL_CLOSED_SEALED`).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaxPeriodLockCommand {
    /// Tax regime (`VAT` or `PROFIT_TAX`).
    pub tax_regime: String,
    /// Period key (`YYYY-Q1..Q4` or `YYYY-Y`).
    pub period_id: String,
    /// Target status (`DECLARATION_FILED` or `CAMERAL_CLOSED_SEALED`).
    pub next_status: TaxLockTargetStatus,
    /// Optimistic lock epoch.
    pub expected_epoch: i64,
    /// Immutable filing unit identifier.
    pub filing_unit_id: PrefixedUlid,
    /// Verified package SHA-256 hex digest.
    pub pack_sha256: String,
    /// Verified rule snapshot SHA-256 hex digest.
    pub rule_snapshot_hash: String,
}

impl TaxPeriodLockCommand {
    /// Validate caller authority, regime, target status, and 64-hex evidence digests.
    pub fn validate(&self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        let role = ctx
            .active_role_id
            .strip_prefix("builtin.")
            .unwrap_or(&ctx.active_role_id);
        let allowed = matches!(
            role,
            "owner" | "standalone_owner" | "chief_accountant" | "cfo"
        );
        if !allowed
            || ctx.actor_kind != ActorKind::Human
            || ctx.visible_direction_ids != "*"
            || self.expected_epoch < 1
            || !matches!(self.tax_regime.as_str(), "VAT" | "PROFIT_TAX")
            || self.period_id.trim().is_empty()
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_period_transition",
                "full authority, valid tax regime, epoch and filing status required",
            )
            .with_status(403));
        }
        require_sha256_hex("packSha256", &self.pack_sha256)?;
        require_sha256_hex("ruleSnapshotHash", &self.rule_snapshot_hash)?;
        Ok(())
    }
}

/// Pure read port for pinned organization policy, historical tax-pack rates, and lock states.
#[expect(async_fn_in_trait, reason = "internal hexagonal repository port")]
pub trait PinnedPolicyRepository {
    /// Load the tenant's pinned statutory policy (fail closed if absent or malformed).
    async fn load_statutory_policy(
        &mut self,
        valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails>;
    /// Resolve the historical tax rate and explicit rounding mode from the persisted pack.
    async fn resolve_tax_rate(
        &mut self,
        tax_code: &str,
        tax_point_date: BusinessDate,
    ) -> Result<PinnedTaxRate, ProblemDetails>;
    /// Load persisted taxable profit base and payment date for a fiscal year.
    async fn load_fiscal_year_tax_state(
        &mut self,
        fiscal_year: i16,
        currency: CurrencyCode,
    ) -> Result<FiscalYearTaxState, ProblemDetails>;
    /// Read current financial book lock status and epoch (materializing OPEN=1 if absent).
    async fn read_book_period_state(
        &mut self,
        book: BookScope,
        month: &str,
    ) -> Result<(PeriodLockState, i64), ProblemDetails>;
    /// Read current tax period lock snapshot (materializing OPEN=1 if absent).
    async fn read_tax_period_state(
        &mut self,
        tax_regime: &str,
        period: &str,
    ) -> Result<TaxPeriodLockSnapshot, ProblemDetails>;
    /// Resolve an active chart-of-accounts version by code on the target date.
    async fn resolve_account_version(
        &mut self,
        book: BookScope,
        code: &str,
        valid_on: BusinessDate,
        known_at_ms: i64,
    ) -> Result<AccountVersion, ProblemDetails>;
}

/// Transaction-bound repository for statutory posting, VAT adjustments, and lot cost allocation.
#[expect(async_fn_in_trait, reason = "internal hexagonal repository port")]
pub trait PeriodRoutingRepository: PinnedPolicyRepository + JournalRepository {
    /// Append a version of the tenant policy effective from the given business date.
    async fn save_statutory_policy(
        &mut self,
        policy: &PinnedStatutoryPolicy,
        valid_from: BusinessDate,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Persist taxable profit base and payment date in `tax_payer_state`.
    async fn save_fiscal_year_tax_state(
        &mut self,
        state: &FiscalYearTaxState,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Append an immutable prior-year tax delta to `fin_tax_amended_delta`.
    async fn record_tax_amended_delta(
        &mut self,
        delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails>;
    /// Append a WORM snapshot linkage to `fin_tax_amended_snapshot_link`.
    async fn link_amended_delta_snapshot(
        &mut self,
        link_id: &PrefixedUlid,
        amended_delta_id: &PrefixedUlid,
        filing_unit_id: &PrefixedUlid,
        pack_sha256: &str,
        rule_snapshot_hash: &str,
        linked_at_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Persist verified buyer consent for an agreed change (`fin_vat_buyer_consent`).
    async fn record_buyer_consent(
        &mut self,
        consent: &BuyerConsentRecord,
    ) -> Result<(), ProblemDetails>;
    /// Load persisted buyer consent (`id`, `consent_date`) for `(original_doc, adjustment_doc)`.
    async fn load_buyer_consent(
        &mut self,
        original_doc_id: &DocumentId,
        adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails>;
    /// Append one VAT register row (`fin_vat_register_entry`) inside the active TX.
    async fn record_vat_registration(
        &mut self,
        record: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails>;
    /// Persist one immutable lot lineage row (`fin_lot_lineage_edge`).
    async fn record_lot_lineage_edge(
        &mut self,
        edge: &LotLineageRecord,
    ) -> Result<(), ProblemDetails>;
    /// Read the complete persisted lineage DAG for one lot.
    async fn read_lot_lineage(
        &mut self,
        lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails>;
}

/// Transaction-bound repository for `D1` late-document decisions and idempotent posting receipts.
///
/// Kept as a dedicated sub-trait of [`PeriodRoutingRepository`] so existing storage adapters
/// remain source-compatible until their persistence migrations land.
#[expect(async_fn_in_trait, reason = "internal hexagonal repository port")]
pub trait LateDocumentDecisionRepository: PeriodRoutingRepository {
    /// Load a stored `D1` date decision by its `decision_id`.
    async fn load_date_decision(
        &mut self,
        decision_id: &PrefixedUlid,
    ) -> Result<Option<LateDocumentDateDecisionReceipt>, ProblemDetails>;

    /// Load a stored late-document posting receipt by `(org_id, posting_intent_key)`.
    async fn find_late_posting_by_intent_key(
        &mut self,
        org_id: &str,
        posting_intent_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails>;

    /// Read an already-posted late-document group by `(org_id, book_code, external_part_key)`.
    async fn find_late_posting_by_external_part(
        &mut self,
        org_id: &str,
        book_code: BookScope,
        external_part_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails>;

    /// Persist a newly sealed late-document posting receipt atomically with the posting group.
    async fn record_late_posting_receipt(
        &mut self,
        receipt: &LateDocumentPostingByDecisionReceipt,
    ) -> Result<(), ProblemDetails>;
}

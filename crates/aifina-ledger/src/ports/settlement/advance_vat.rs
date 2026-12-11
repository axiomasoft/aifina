//! Advance VAT coordination for a settlement and its default pinned-basis implementation.

use aifina_core::{BusinessDate, Money, ProblemDetails, RoundingMode};

use crate::domain::settlement::{
    AdvanceVatBasis, AdvanceVatPostingPlan, BatchVatClearingRecipient, OpenItem,
    PinnedAdvanceVatCoordinator, SettlementAccountMap, SettlementSide, VatSheetKind,
};

/// Computes the VAT posting plan for settlement operations.
/// The default coordinator uses the basis pinned at opening. Tax packs may supply their own coordinator.
pub trait AdvanceVatCoordinatorPort {
    /// Computes opening advance VAT and GL delta plan when an economic advance is created.
    fn on_advance_opened(
        &self,
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;

    /// Computes telescopic VAT deduction (AR) or restoration (AP) when an advance is cleared.
    #[expect(
        clippy::too_many_arguments,
        reason = "The port exposes each existing VAT posting input to the coordinator."
    )]
    fn on_advance_cleared(
        &self,
        advance: &OpenItem,
        settle_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;

    /// Computes multi-recipient VAT deductions/restorations from a single advance using keyed
    /// Hamilton largest-remainder allocation `(remainder DESC, weight DESC, recipient_id ASC)`.
    fn on_advance_cleared_batch(
        &self,
        advance: &OpenItem,
        recipients: &[BatchVatClearingRecipient<'_>],
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<Vec<AdvanceVatPostingPlan>, ProblemDetails>;

    /// Computes red storno of an earlier advance VAT posting during open-period `retro_reclass`.
    #[expect(
        clippy::too_many_arguments,
        reason = "The port exposes each existing VAT posting input to the coordinator."
    )]
    fn on_advance_reclassified_storno(
        &self,
        advance: &OpenItem,
        reclass_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;
}

impl AdvanceVatCoordinatorPort for PinnedAdvanceVatCoordinator {
    fn on_advance_opened(
        &self,
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        Self::opening_plan(side, advance_amount, occurred_on, basis, accounts)
    }

    fn on_advance_cleared(
        &self,
        advance: &OpenItem,
        settle_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        Self::clearing_plan(
            advance,
            settle_amount,
            occurred_on,
            vat_period,
            vat_sheet_kind,
            rounding,
            accounts,
        )
    }

    fn on_advance_cleared_batch(
        &self,
        advance: &OpenItem,
        recipients: &[BatchVatClearingRecipient<'_>],
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<Vec<AdvanceVatPostingPlan>, ProblemDetails> {
        Self::batch_clearing_plans(advance, recipients, rounding, accounts)
    }

    fn on_advance_reclassified_storno(
        &self,
        advance: &OpenItem,
        reclass_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        Self::reclassification_storno_plan(
            advance,
            reclass_amount,
            occurred_on,
            vat_period,
            vat_sheet_kind,
            rounding,
            accounts,
        )
    }
}

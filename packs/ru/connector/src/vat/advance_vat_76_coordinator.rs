//! RU `AdvanceVatCoordinatorPort` implementation and PP No. 26 line `5b` / col `11a` / col `7a` builders.
//!
//! Strictly delegates telescopic & Hamilton math to `PinnedAdvanceVatCoordinator` while enforcing
//! signed `.atcp` CoA profile codes and canonical RFC 8785 JCS advance invoice links.

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, Money, ProblemDetails, RoundingMode, canonicalize_jcs_string};
use aifina_ledger::domain::settlement::{
    AdvanceVatBasis, AdvanceVatPostingPlan, OpenItem, PinnedAdvanceVatCoordinator,
    SettlementAccountMap, SettlementSide, VatSheetKind,
};
use aifina_ledger::ports::settlement::{AdvanceVatCoordinatorPort, BatchVatClearingRecipient};

use crate::ports::{AdvanceSfLink, RuVatPackConfig};

pub use super::advance_book_planner::{
    AdvanceClearBookInput, AdvanceClearBookPlan, AdvanceOpenBookInput, AdvanceOpenBookPlan,
    plan_advance_clear_books, plan_advance_open_books,
};

/// RU country coordinator implementing [`AdvanceVatCoordinatorPort`] strictly from signed `.atcp` CoA roles.
#[derive(Debug, Clone)]
pub struct RuAdvanceVat76Coordinator {
    vat_payable_code: String,
    ar_advance_vat_code: String,
    ap_advance_vat_code: String,
}

impl RuAdvanceVat76Coordinator {
    /// Builds the coordinator strictly from the signed `.atcp` pack configuration (zero hardcoded CoA codes).
    pub fn from_pack(pack: &RuVatPackConfig) -> Result<Self, ProblemDetails> {
        Ok(Self {
            vat_payable_code: pack.coa_code("vat_payable")?.to_owned(),
            ar_advance_vat_code: pack.coa_code("vat_advance_received")?.to_owned(),
            ap_advance_vat_code: pack.coa_code("vat_advance_issued")?.to_owned(),
        })
    }

    fn verify_accounts(&self, accounts: &SettlementAccountMap) -> Result<(), ProblemDetails> {
        if accounts.statutory_vat_payable_code != self.vat_payable_code
            || accounts.statutory_ar_advance_vat_code != self.ar_advance_vat_code
            || accounts.statutory_ap_advance_vat_code != self.ap_advance_vat_code
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.account_role_mismatch",
                "settlement VAT accounts do not match signed RU .atcp coa_profile",
            )
            .with_status(422));
        }
        Ok(())
    }
}

impl AdvanceVatCoordinatorPort for RuAdvanceVat76Coordinator {
    fn on_advance_opened(
        &self,
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        self.verify_accounts(accounts)?;
        PinnedAdvanceVatCoordinator.on_advance_opened(
            side,
            advance_amount,
            occurred_on,
            basis,
            accounts,
        )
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
        self.verify_accounts(accounts)?;
        PinnedAdvanceVatCoordinator.on_advance_cleared(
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
        self.verify_accounts(accounts)?;
        PinnedAdvanceVatCoordinator
            .on_advance_cleared_batch(advance, recipients, rounding, accounts)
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
        self.verify_accounts(accounts)?;
        PinnedAdvanceVatCoordinator.on_advance_reclassified_storno(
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

/// Builds canonical RFC 8785 JCS `line_5b_advance_sf_jcs` and formatted `col_11a_advance_sf_line5b`.
pub fn build_line_5b_and_col_11a(
    refs: &[AdvanceSfLink],
) -> Result<(String, Option<String>), ProblemDetails> {
    if refs.is_empty() {
        return Ok(("[]".to_owned(), None));
    }
    let mut sorted: Vec<AdvanceSfLink> = refs.to_vec();
    for r in &sorted {
        if r.advance_sf_no.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.tax.invalid_advance_sf_ref",
                "advance SF number in line 5b must not be empty",
            )
            .with_status(422));
        }
    }
    sorted.sort();
    sorted.dedup();
    let jcs = canonicalize_jcs_string(&sorted).map_err(|e| {
        ProblemDetails::from_code("aifina.tax.jcs_error", e.to_string()).with_status(422)
    })?;
    let col_11a = sorted
        .iter()
        .map(|r| format!("{} от {}", r.advance_sf_no, r.advance_sf_date))
        .collect::<Vec<_>>()
        .join("; ");
    Ok((jcs, Some(col_11a)))
}

/// Builds column `7а` shipment SF reference for seller advance deduction (`KVO 22`).
#[must_use]
pub fn build_col_7a_shipment_ref(shipment_sf_no: &str, shipment_sf_date: BusinessDate) -> String {
    format!("{shipment_sf_no} от {shipment_sf_date}")
}

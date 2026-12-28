//! Strongly typed settlement domain records (0 country tokens, 0 untyped JSON).

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RationalRate, RoundingMode,
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::BookScope;

pub use super::enums::{
    AllocationMode, FxSettlementMode, OpenItemKind, OpenItemStatus, PeriodLockState, ReclassPolicy,
    SettlementBatchKind, SettlementLegRole, SettlementSide, TaxPeriodLockState, VatSheetKind,
};
use super::invalid_settlement;

/// Pinned tax basis stored with an advance open item (zero hardcoded rates in core SDK).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvanceVatBasis {
    /// Rational tax rate applied when the advance was opened (0/1 when `tax_exempt == true`).
    pub rate: RationalRate,
    /// Explicit rounding mode required by L02 (no hidden defaults).
    pub rounding: RoundingMode,
    /// Optional profile-supplied tax rate code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_code: Option<String>,
    /// Advance tax invoice document identifier (populated when issued/received).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_vat_invoice_id: Option<PrefixedUlid>,
    /// Optional account code for the advance VAT subaccount (must match org profile role if supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_subaccount_code: Option<String>,
    /// Explicit zero-VAT exemption marker (zero VAT without explicit exemption is rejected).
    #[serde(default)]
    pub tax_exempt: bool,
}

/// Role-based CoA account code mapping supplied by the caller/host from the loaded CoA profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAccountMap {
    /// Statutory book bank/cash account code.
    pub statutory_cash_code: String,
    /// Statutory book customer receivable account code.
    pub statutory_ar_code: String,
    /// Statutory book customer advance received account code.
    pub statutory_ar_advance_code: String,
    /// Statutory book supplier payable account code.
    pub statutory_ap_code: String,
    /// Statutory book supplier advance issued account code.
    pub statutory_ap_advance_code: String,
    /// Statutory book VAT settlement account code.
    pub statutory_vat_payable_code: String,
    /// Statutory book customer advance VAT contra account code.
    pub statutory_ar_advance_vat_code: String,
    /// Statutory book supplier advance VAT contra account code.
    pub statutory_ap_advance_vat_code: String,
    /// Statutory book revenue/counterpart account code for invoices.
    pub statutory_revenue_code: String,
    /// Statutory book expense/counterpart account code for supplier bills and write-offs.
    pub statutory_expense_code: String,
    /// Management book cash account code.
    pub mgmt_cash_code: String,
    /// Management book customer receivable account code.
    pub mgmt_ar_code: String,
    /// Management book customer advance account code.
    pub mgmt_adv_in_code: String,
    /// Management book supplier payable account code.
    pub mgmt_ap_code: String,
    /// Management book supplier advance account code.
    pub mgmt_adv_out_code: String,
    /// Management book VAT payable account code.
    pub mgmt_vat_pay_code: String,
    /// Management book VAT receivable account code.
    pub mgmt_vat_rec_code: String,
    /// Management book revenue counterpart account code.
    pub mgmt_revenue_code: String,
    /// Management book expense counterpart account code.
    pub mgmt_expense_code: String,
}

impl SettlementAccountMap {
    /// Returns all 19 canonical `(role_code, book_scope, account_code)` bindings in stable order.
    #[must_use]
    pub fn as_role_bindings(&self) -> [(&'static str, BookScope, &str); 19] {
        [
            ("STATUTORY_CASH", BookScope::Rsbu, &self.statutory_cash_code),
            ("STATUTORY_AR", BookScope::Rsbu, &self.statutory_ar_code),
            (
                "STATUTORY_AR_ADVANCE",
                BookScope::Rsbu,
                &self.statutory_ar_advance_code,
            ),
            ("STATUTORY_AP", BookScope::Rsbu, &self.statutory_ap_code),
            (
                "STATUTORY_AP_ADVANCE",
                BookScope::Rsbu,
                &self.statutory_ap_advance_code,
            ),
            (
                "STATUTORY_VAT_PAYABLE",
                BookScope::Rsbu,
                &self.statutory_vat_payable_code,
            ),
            (
                "STATUTORY_AR_ADVANCE_VAT",
                BookScope::Rsbu,
                &self.statutory_ar_advance_vat_code,
            ),
            (
                "STATUTORY_AP_ADVANCE_VAT",
                BookScope::Rsbu,
                &self.statutory_ap_advance_vat_code,
            ),
            (
                "STATUTORY_REVENUE",
                BookScope::Rsbu,
                &self.statutory_revenue_code,
            ),
            (
                "STATUTORY_EXPENSE",
                BookScope::Rsbu,
                &self.statutory_expense_code,
            ),
            ("MGMT_CASH", BookScope::Mgmt, &self.mgmt_cash_code),
            ("MGMT_AR", BookScope::Mgmt, &self.mgmt_ar_code),
            ("MGMT_ADV_IN", BookScope::Mgmt, &self.mgmt_adv_in_code),
            ("MGMT_AP", BookScope::Mgmt, &self.mgmt_ap_code),
            ("MGMT_ADV_OUT", BookScope::Mgmt, &self.mgmt_adv_out_code),
            ("MGMT_VAT_PAY", BookScope::Mgmt, &self.mgmt_vat_pay_code),
            ("MGMT_VAT_REC", BookScope::Mgmt, &self.mgmt_vat_rec_code),
            ("MGMT_REVENUE", BookScope::Mgmt, &self.mgmt_revenue_code),
            ("MGMT_EXPENSE", BookScope::Mgmt, &self.mgmt_expense_code),
        ]
    }

    /// Reconstructs a complete [`SettlementAccountMap`] from persisted role rows (`None` if empty).
    pub fn from_role_bindings(
        rows: &[(String, BookScope, String)],
    ) -> Result<Option<Self>, ProblemDetails> {
        if rows.is_empty() {
            return Ok(None);
        }
        let get = |role: &str, expected_book: BookScope| -> Result<String, ProblemDetails> {
            let found = rows.iter().find(|(r, _, _)| r == role).ok_or_else(|| {
                invalid_settlement(
                    "aifina.ledger.settlement_accounts_incomplete",
                    format!("missing configured settlement account role `{role}`"),
                )
            })?;
            if found.1 != expected_book {
                return Err(invalid_settlement(
                    "aifina.ledger.account_role_mismatch",
                    format!(
                        "settlement role `{role}` bound to book `{}`, expected `{expected_book}`",
                        found.1
                    ),
                ));
            }
            Ok(found.2.clone())
        };
        Ok(Some(Self {
            statutory_cash_code: get("STATUTORY_CASH", BookScope::Rsbu)?,
            statutory_ar_code: get("STATUTORY_AR", BookScope::Rsbu)?,
            statutory_ar_advance_code: get("STATUTORY_AR_ADVANCE", BookScope::Rsbu)?,
            statutory_ap_code: get("STATUTORY_AP", BookScope::Rsbu)?,
            statutory_ap_advance_code: get("STATUTORY_AP_ADVANCE", BookScope::Rsbu)?,
            statutory_vat_payable_code: get("STATUTORY_VAT_PAYABLE", BookScope::Rsbu)?,
            statutory_ar_advance_vat_code: get("STATUTORY_AR_ADVANCE_VAT", BookScope::Rsbu)?,
            statutory_ap_advance_vat_code: get("STATUTORY_AP_ADVANCE_VAT", BookScope::Rsbu)?,
            statutory_revenue_code: get("STATUTORY_REVENUE", BookScope::Rsbu)?,
            statutory_expense_code: get("STATUTORY_EXPENSE", BookScope::Rsbu)?,
            mgmt_cash_code: get("MGMT_CASH", BookScope::Mgmt)?,
            mgmt_ar_code: get("MGMT_AR", BookScope::Mgmt)?,
            mgmt_adv_in_code: get("MGMT_ADV_IN", BookScope::Mgmt)?,
            mgmt_ap_code: get("MGMT_AP", BookScope::Mgmt)?,
            mgmt_adv_out_code: get("MGMT_ADV_OUT", BookScope::Mgmt)?,
            mgmt_vat_pay_code: get("MGMT_VAT_PAY", BookScope::Mgmt)?,
            mgmt_vat_rec_code: get("MGMT_VAT_REC", BookScope::Mgmt)?,
            mgmt_revenue_code: get("MGMT_REVENUE", BookScope::Mgmt)?,
            mgmt_expense_code: get("MGMT_EXPENSE", BookScope::Mgmt)?,
        }))
    }
}

/// Persisted open-item record (`fin_open_item`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenItem {
    /// Open item ULID (`oit_01J...`).
    pub id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Book scope (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Item classification.
    pub item_kind: OpenItemKind,
    /// Counterparty identifier.
    pub party_id: PartyId,
    /// Contract identifier.
    pub contract_id: PrefixedUlid,
    /// Optional agency principal isolating agent items from own obligations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agency_principal_party_id: Option<PartyId>,
    /// Source business document identifier.
    pub source_document_id: DocumentId,
    /// Source sealed journal entry identifier.
    pub source_entry_id: JournalEntryId,
    /// Optional advance VAT journal entry identifier (for `retro_reclass` storno).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_entry_id: Option<JournalEntryId>,
    /// Economic date governing FIFO and mode selection.
    pub economic_date: BusinessDate,
    /// Settlement currency.
    pub currency: CurrencyCode,
    /// FX valuation mode.
    pub fx_settlement_mode: FxSettlementMode,
    /// Original transaction amount (`> 0`).
    pub orig_amount: Money,
    /// Remaining open transaction amount (`0..=orig`).
    pub open_amount: Money,
    /// Original statutory/accounting base amount.
    pub orig_bu_base: Money,
    /// Remaining open statutory/accounting base amount.
    pub open_bu_base: Money,
    /// Original tax accounting base amount.
    pub orig_nu_base: Money,
    /// Remaining open tax accounting base amount.
    pub open_nu_base: Money,
    /// Optional profile-supplied tax rate code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_code: Option<String>,
    /// Optional rational rate numerator pinned at opening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_num: Option<i64>,
    /// Optional rational rate denominator pinned at opening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_den: Option<i64>,
    /// Optional explicit rounding mode pinned at opening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rounding_mode: Option<RoundingMode>,
    /// Optional advance VAT subaccount code from pinned CoA profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_subaccount_code: Option<String>,
    /// Original advance VAT amount.
    pub orig_vat: Money,
    /// Remaining open advance VAT amount.
    pub open_vat: Money,
    /// Optional advance VAT invoice identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_vat_invoice_id: Option<PrefixedUlid>,
    /// Current lifecycle status.
    pub status: OpenItemStatus,
    /// Creation timestamp in Unix ms.
    pub created_at_ms: i64,
    /// Last update timestamp in Unix ms.
    pub updated_at_ms: i64,
}

impl OpenItem {
    /// Verifies the 4-component zero-kopeck drift invariant and currency consistency.
    pub fn validate_invariants(&self) -> Result<(), ProblemDetails> {
        if !matches!(self.book_code, BookScope::Rsbu | BookScope::Mgmt) {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_book_scope",
                "open item book_code must be RSBU or MGMT",
            ));
        }
        if self.orig_amount.currency != self.currency || self.open_amount.currency != self.currency
        {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                "open item amount currency mismatch",
            ));
        }
        if self.orig_bu_base.currency != self.open_bu_base.currency
            || self.orig_nu_base.currency != self.open_nu_base.currency
            || self.orig_bu_base.currency != self.orig_nu_base.currency
        {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                "open item base currency mismatch",
            ));
        }
        let allow_reval_growth =
            self.fx_settlement_mode != FxSettlementMode::None && !self.item_kind.is_advance();
        let max_bu = if allow_reval_growth {
            aifina_core::MAX_GL_MINOR
        } else {
            self.orig_bu_base.minor
        };
        let max_nu = if allow_reval_growth {
            aifina_core::MAX_GL_MINOR
        } else {
            self.orig_nu_base.minor
        };
        if self.orig_amount.minor <= 0
            || self.open_amount.minor < 0
            || self.open_amount.minor > self.orig_amount.minor
            || self.open_bu_base.minor < 0
            || self.open_bu_base.minor > max_bu
            || self.open_nu_base.minor < 0
            || self.open_nu_base.minor > max_nu
            || self.open_vat.minor < 0
            || self.open_vat.minor > self.orig_vat.minor
        {
            return Err(invalid_settlement(
                "aifina.ledger.open_item_bounds",
                "open item measure out of 0..=orig bounds",
            ));
        }
        let closed_ok = self.open_amount.minor == 0
            && self.open_vat.minor == 0
            && self.open_bu_base.minor == 0
            && self.open_nu_base.minor == 0
            && self.status != OpenItemStatus::Open;
        let open_ok = self.open_amount.minor > 0 && self.status == OpenItemStatus::Open;
        if !(closed_ok || open_ok) {
            return Err(invalid_settlement(
                "aifina.ledger.open_item_zero_drift",
                "4-component zero-drift invariant violated",
            ));
        }
        Ok(())
    }
}

/// Persisted N-ary settlement batch header (`fin_settlement_batch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementBatch {
    /// Batch ULID (`sbt_01J...`).
    pub id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Book scope (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Batch kind.
    pub batch_kind: SettlementBatchKind,
    /// Clearing mode.
    pub allocation_mode: AllocationMode,
    /// Exact expected leg count (1..=1000).
    pub expected_legs: u16,
    /// Reversed batch ID when `batch_kind == Unallocation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal_of_batch_id: Option<PrefixedUlid>,
    /// Clearing or reclassification journal entry ID.
    pub clearing_entry_id: JournalEntryId,
    /// Optional VAT deduction/restoration/storno journal entry ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_deduction_entry_id: Option<JournalEntryId>,
    /// Optional realized FX journal entry ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_realized_entry_id: Option<JournalEntryId>,
    /// Mandatory reason for `WRITE_OFF` batches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_off_reason: Option<String>,
    /// Creation timestamp in Unix ms.
    pub created_at_ms: i64,
}

/// Persisted N-ary settlement batch leg (`fin_settlement_leg`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementLeg {
    /// Leg ULID (`slg_01J...`).
    pub id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Owning batch ID.
    pub batch_id: PrefixedUlid,
    /// One-based leg sequence number (`1..=expected_legs`).
    pub leg_no: u16,
    /// Target open item ID.
    pub open_item_id: PrefixedUlid,
    /// Leg role within the batch.
    pub leg_role: SettlementLegRole,
    /// Signed relative transaction amount delta (`< 0` clears, `> 0` unallocates).
    pub delta_amount: Money,
    /// Signed relative BU base delta.
    pub delta_bu_base: Money,
    /// Signed relative NU base delta.
    pub delta_nu_base: Money,
    /// Signed relative advance VAT delta.
    pub delta_vat: Money,
    /// Creation timestamp in Unix ms.
    pub created_at_ms: i64,
}

/// Batch header bundled with all its ordered legs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementBatchWithLegs {
    /// Batch header.
    pub batch: SettlementBatch,
    /// Ordered legs (`1..=expected_legs`).
    pub legs: Vec<SettlementLeg>,
    /// Whether this batch has already been reversed by an `UNALLOCATION` batch.
    pub is_unallocated: bool,
}

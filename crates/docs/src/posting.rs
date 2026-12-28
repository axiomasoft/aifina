//! Receipt recognition and VAT routing before a posting is persisted.
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, QtyScaled11};
use aifina_ledger::domain::{
    balance::{Movement, ScopeKind},
    periods::vat_registration::{VatRegistration, VatRouting},
    posting::{DocumentPostingContributor, PostingLine, RegisterMovementContributor},
    settlement::TaxPeriodLockState,
};
use serde::{Deserialize, Serialize};

use crate::{invalid, model::PrimaryDocument, scaled_qty_price::validate_document};

/// Deductibility resolved by the effective tax rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CreditMode {
    /// Accepted VAT is eligible for the purchase register.
    FullCredit,
    /// Accepted VAT is capitalized with the goods.
    NoCredit,
}

/// Verified receipt and period facts for this posting.
pub struct ReceiptPolicy {
    /// Date on which the recorder runs in the accounting calendar.
    pub registration: BusinessDate,
    /// Original quarter lock obtained in the posting transaction.
    pub original_state: TaxPeriodLockState,
    /// Final day in the following month for carry-back of an invoice.
    pub receipt_cutoff_day: i8,
    /// Configured number of calendar years to claim the deduction.
    pub deduction_years: i16,
    /// Deductibility of the received goods.
    pub credit: CreditMode,
}

/// Where the accepted input VAT is recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReceiptVat {
    /// Input VAT and its resolved quarter.
    Deductible(VatRegistration),
    /// Non-deductible input VAT included in inventory cost.
    IncludedInCost(Money),
}

/// Quantities and costs to post for a single accepted source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptLine {
    /// Source line whose stock dimensions the storage adapter resolves.
    pub line_id: PrefixedUlid,
    /// Quantity actually received.
    pub quantity: QtyScaled11,
    /// Cost of this quantity, including non-recoverable input tax.
    pub cost: Money,
}

/// Valuation of the actual receipt in the header currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptPosting {
    /// Receipt cost including any non-deductible tax.
    pub cost: Money,
    /// Nonzero accepted quantities in source order.
    pub lines: Vec<ReceiptLine>,
    /// Disposition of the accepted VAT.
    pub vat: ReceiptVat,
}

/// Pure posting rules applied inside the repository's posting transaction.
pub struct PrimaryDocRecorder {
    /// Locked cumulative cash paid under the agreement in the document currency.
    pub prior_cash: Money,
}

impl PrimaryDocRecorder {
    /// INV-DOC-02. Credit follows actual acceptance and evidence of receipt.
    /// The ledger resolves a late receipt against the original quarter's lock and cutoff.
    pub fn receipt(
        doc: &PrimaryDocument,
        policy: &ReceiptPolicy,
    ) -> Result<ReceiptPosting, ProblemDetails> {
        validate_document(doc)?;
        let header = &doc.header;
        let accepted = header
            .accepted_on
            .ok_or_else(|| invalid("missing acceptance date"))?;
        if header.buyer_accept_code.is_none()
            || policy.registration < accepted
            || policy.registration < header.doc_signed_on
            || header
                .edo_received_on
                .is_some_and(|date| date > policy.registration)
        {
            return Err(invalid("INV-DOC-02: inconsistent receipt evidence"));
        }

        let currency = header.totals.net.currency;
        let mut net = 0_i128;
        let mut vat = 0_i128;
        let mut lines = Vec::new();
        for line in &doc.lines {
            let qty = line
                .accepted_qty_scaled_11
                .ok_or_else(|| invalid("missing accepted quantity"))?;
            let amounts = line
                .amounts_for(qty, currency, header.minor_exponent)
                .map_err(invalid)?;
            if qty.raw() != 0 {
                lines.push(ReceiptLine {
                    line_id: line.id.clone(),
                    quantity: qty,
                    cost: match policy.credit {
                        CreditMode::FullCredit => amounts.net,
                        CreditMode::NoCredit => amounts.gross,
                    },
                });
            }
            net = net
                .checked_add(i128::from(amounts.net.minor))
                .ok_or_else(|| invalid("receipt net overflow"))?;
            vat = vat
                .checked_add(i128::from(amounts.vat.minor))
                .ok_or_else(|| invalid("receipt VAT overflow"))?;
        }
        let money = |v| Money::new(i64::try_from(v).map_err(invalid)?, currency).map_err(invalid);
        let (net, vat) = (money(net)?, money(vat)?);
        match policy.credit {
            CreditMode::NoCredit => Ok(ReceiptPosting {
                cost: net.checked_add(vat).map_err(invalid)?,
                lines,
                vat: ReceiptVat::IncludedInCost(vat),
            }),
            CreditMode::FullCredit => {
                let route = VatRouting {
                    shipment: header.economic_date,
                    accepted,
                    received: header.edo_received_on,
                    registration: policy.registration,
                    original_state: policy.original_state,
                    receipt_cutoff_day: policy.receipt_cutoff_day,
                    deduction_years: policy.deduction_years,
                };
                Ok(ReceiptPosting {
                    cost: net,
                    lines,
                    vat: ReceiptVat::Deductible(route.primary(vat, true)?),
                })
            }
        }
    }

    /// Check cumulative cash under one agreement using its already locked paid amount.
    pub fn check_cash_limit(prior: Money, payment: Money) -> Result<(), ProblemDetails> {
        let total = prior.checked_add(payment).map_err(invalid)?;
        if prior.minor < 0 || payment.minor < 0 || total.minor > 10_000_000 {
            return Err(invalid("cash payment exceeds the agreement limit").with_status(422));
        }
        Ok(())
    }
}

impl DocumentPostingContributor for PrimaryDocRecorder {
    fn document_type(&self) -> &'static str {
        "PRIMARY_DOCUMENT"
    }

    fn prepare(&self, lines: Vec<PostingLine>) -> Result<Vec<Movement>, ProblemDetails> {
        // Count magnitudes so splitting a payment or offsetting with a return cannot bypass the ceiling.
        let cash = cash_magnitude(
            lines
                .iter()
                .filter(|l| l.resource.scope_kind == ScopeKind::CashDesk50)
                .map(|l| l.amount),
        )?;
        if cash != 0 {
            let payment = Money::new(cash, self.prior_cash.currency).map_err(invalid)?;
            Self::check_cash_limit(self.prior_cash, payment)?;
        }
        RegisterMovementContributor.prepare(lines)
    }
}

pub(crate) fn cash_magnitude(
    mut amounts: impl Iterator<Item = i64>,
) -> Result<i64, ProblemDetails> {
    amounts
        .try_fold(0_i64, |sum, n| sum.checked_add(n.checked_abs()?))
        .ok_or_else(|| invalid("cash amount overflow"))
}

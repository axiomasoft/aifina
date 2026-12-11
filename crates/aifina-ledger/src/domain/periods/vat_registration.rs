//! Append-only registrations for primary invoices, agreed changes and corrections.
use super::{
    five_date_vector::{anniversary, quarter},
    invalid,
};
use crate::domain::settlement::{TaxPeriodLockState, VatSheetKind};
use aifina_core::{BusinessDate, Money, ProblemDetails};

/// An independent row appended to a VAT register.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VatRegistration {
    /// Tax quarter, independent of the financial book.
    pub period: String,
    /// Main register or supplementary register of a filed declaration.
    pub sheet: VatSheetKind,
    /// Signed tax amount in invoice currency.
    pub amount: Money,
    /// Original shipment date for historical rate selection.
    pub tax_point_date_override: Option<BusinessDate>,
}
/// VAT entitlement and timing facts loaded for this invoice.
pub struct VatRouting {
    /// Date of the original supply.
    pub shipment: BusinessDate,
    /// Date goods or services were accepted for accounting.
    pub accepted: BusinessDate,
    /// Actual receipt of the invoice.
    pub received: Option<BusinessDate>,
    /// Intended registration date.
    pub registration: BusinessDate,
    /// Status of the original tax quarter.
    pub original_state: TaxPeriodLockState,
    /// Cutoff day in the month following the original quarter.
    pub receipt_cutoff_day: i8,
    /// Calendar years allowed for deduction.
    pub deduction_years: i16,
}
impl VatRouting {
    fn original(&self, amount: Money) -> VatRegistration {
        VatRegistration {
            period: quarter(self.shipment),
            sheet: if self.original_state == TaxPeriodLockState::Open {
                VatSheetKind::Main
            } else {
                VatSheetKind::AdditionalSheet
            },
            amount,
            tax_point_date_override: None,
        }
    }
    fn check_deduction(&self) -> Result<BusinessDate, ProblemDetails> {
        let received = self
            .received
            .ok_or_else(|| invalid("missing invoice receipt"))?;
        if self.registration < received || self.registration < self.accepted {
            return Err(invalid("deduction predates receipt or acceptance"));
        }
        if self.registration > anniversary(self.accepted, self.deduction_years)? {
            return Err(invalid("ERR_VAT_3Y_WINDOW_EXPIRED"));
        }
        Ok(received)
    }
    /// Resolve a primary invoice independently of the month-close state.
    pub fn primary(&self, amount: Money, buyer: bool) -> Result<VatRegistration, ProblemDetails> {
        let mut row = self.original(amount);
        if buyer {
            let received = self.check_deduction()?;
            let date = self.shipment.inner();
            let next_month = (date.month() - 1) / 3 * 3 + 4;
            let year = date
                .year()
                .checked_add(i16::from(next_month > 12))
                .ok_or_else(|| invalid("invalid quarter"))?;
            let cutoff =
                BusinessDate::new(year, (next_month - 1) % 12 + 1, self.receipt_cutoff_day)
                    .map_err(invalid)?;
            if self.original_state != TaxPeriodLockState::Open
                || received > cutoff
                || quarter(self.accepted) != row.period
            {
                row.period = quarter(self.registration);
            }
            row.sheet = VatSheetKind::Main;
        }
        Ok(row)
    }
    /// Agreed changes always enter the main sheet at signing with a historical rate.
    pub fn agreed_change(
        &self,
        amount: Money,
        signed: BusinessDate,
        consent: Option<BusinessDate>,
    ) -> Result<VatRegistration, ProblemDetails> {
        if consent.is_none_or(|d| d > signed) || signed < self.shipment {
            return Err(invalid(
                "agreed change requires prior shipment and buyer agreement",
            ));
        }
        Ok(VatRegistration {
            period: quarter(signed),
            sheet: VatSheetKind::Main,
            amount,
            tax_point_date_override: Some(self.shipment),
        })
    }
    /// Cancel the original and register its replacement as one unit.
    pub fn correct(
        &self,
        old: Money,
        new: Money,
        buyer: bool,
    ) -> Result<[VatRegistration; 2], ProblemDetails> {
        if old.currency != new.currency || old.minor < 0 || new.minor < 0 {
            return Err(invalid("inconsistent invoice amounts"));
        }
        let cancelled = Money::zero(old.currency)
            .checked_sub(old)
            .map_err(invalid)?;
        let mut replacement = self.original(new);
        if buyer {
            let received = self.check_deduction()?;
            if self.original_state != TaxPeriodLockState::Open {
                replacement.period = quarter(received);
                if replacement.period == quarter(self.shipment) {
                    replacement.period = quarter(self.registration);
                }
                replacement.sheet = VatSheetKind::Main;
            }
        }
        Ok([self.original(cancelled), replacement])
    }
}

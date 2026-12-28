//! Jurisdiction-neutral procurement coordinates, security roles, and dated advance rate helpers.

use aifina_core::{
    BusinessDate, DocumentId, PartyId, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
    TaxId,
};
use serde::Deserialize;

/// Security instrument classification for procurement milestones.
#[derive(Clone, Copy, Deserialize)]
pub enum Security {
    /// Cash collateral deposit.
    Cash,
    /// Issued bank guarantee / surety.
    Issued,
    /// Received bank guarantee / surety.
    Received,
}

/// Accounting purpose for a procurement security posting.
#[derive(Clone, Copy)]
pub enum Purpose {
    /// Bid or performance security posting.
    Security(Security),
    /// Advance receipt posting.
    Advance,
}

impl Purpose {
    /// Returns the `[debit_role, credit_role]` tuple for this posting purpose.
    #[must_use]
    pub fn roles(&self) -> [&'static str; 2] {
        match self {
            Self::Security(Security::Cash) => ["cash_security", "cash"],
            Self::Security(Security::Issued) => ["issued_security", "bridge"],
            Self::Security(Security::Received) => ["received_security", "bridge"],
            Self::Advance => ["cash", "advance"],
        }
    }

    /// Returns `true` when the posting is off-balance-sheet (bridge account).
    #[must_use]
    pub fn is_off_balance(&self) -> bool {
        matches!(self, Self::Security(Security::Issued | Security::Received))
    }
}

/// Identity and server-resolved accounting dimensions of a normalized procurement milestone.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coordinates {
    /// External idempotency UUID.
    pub external_uuid: String,
    /// Internal procurement contract identity.
    pub identity: PrefixedUlid,
    /// Local accounting contract ID.
    pub contract: PrefixedUlid,
    /// Counterparty ID.
    pub party: PartyId,
    /// Effective business date.
    pub date: BusinessDate,
    /// Budget / cost article ID.
    pub article: PrefixedUlid,
    /// Business direction ID.
    pub direction: PrefixedUlid,
    /// Filing unit ID.
    pub filing_unit: TaxId,
}

/// Identifies the recorded settlement and the issued advance invoice.
#[derive(Deserialize)]
pub struct Receipt {
    /// Settlement statement ID.
    pub statement: PrefixedUlid,
    /// Advance invoice document ID.
    pub document: DocumentId,
    /// Advance invoice number.
    pub invoice_number: String,
}

/// Pure dated tax-rate rule projection decoupled from `aifina-tax` internals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatedTaxRateRule {
    /// Stable rule code (e.g. `"vat.advance.standard"`).
    pub rule_code: String,
    /// Inclusive start date.
    pub valid_from: BusinessDate,
    /// Exclusive end date (`None` means open-ended).
    pub valid_to: Option<BusinessDate>,
    /// Rounding policy bound to the rule.
    pub rounding_mode: RoundingMode,
    /// Rational numerator.
    pub rate_num: i64,
    /// Rational denominator.
    pub rate_den: i64,
}

/// Returns `409 Conflict` for conflicting procurement milestone state.
#[must_use]
pub fn milestone_conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.procurement.milestone_conflict",
        "Conflicting milestone",
    )
    .with_status(409)
}

/// Resolves the unique dated `HalfUp` advance tax rate from `rules`.
pub fn advance_rate(
    rules: &[DatedTaxRateRule],
    day: BusinessDate,
    code: &str,
) -> Result<RationalRate, ProblemDetails> {
    let invalid = |d: &str| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", d).with_status(422)
    };
    let mut matched = rules.iter().filter(|r| {
        r.rule_code == code
            && r.valid_from <= day
            && r.valid_to.is_none_or(|end| day < end)
            && r.rounding_mode == RoundingMode::HalfUp
    });
    let (Some(r), None) = (matched.next(), matched.next()) else {
        return Err(invalid("expected one dated VAT rule"));
    };
    RationalRate::new(r.rate_num, r.rate_den).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })
}

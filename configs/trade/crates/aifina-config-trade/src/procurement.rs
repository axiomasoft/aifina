//! Jurisdiction-neutral procurement coordinates, security roles, and dated advance rate helpers.

use aifina_core::{
    BusinessDate, DocumentId, OrgId, PartyId, PrefixedUlid, ProblemDetails, RationalRate,
    RoundingMode, TaxId,
};
use aifina_ledger::domain::settlement::ContractLockKey;
use aifina_ledger::ports::settlement::SettlementRepository;
use aifina_tax::domain::pack::PackData;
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
    /// Returns the `[debit_role, credit_role, is_off_balance]` tuple for this posting purpose.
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

impl Coordinates {
    /// Verifies scope ownership and acquires the canonical contract lock on `tx`.
    pub async fn lock_contract(
        &self,
        tx: &mut impl SettlementRepository,
        org_id: OrgId,
    ) -> Result<(), ProblemDetails> {
        tx.verify_scope_ownership(&self.party, &self.contract, None)
            .await?;
        let key = ContractLockKey {
            org_id,
            party_id: self.party.clone(),
            contract_id: self.contract.clone(),
        };
        tx.lock_contracts(&[key.canonical_string()]).await
    }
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

/// Returns `409 Conflict` for conflicting procurement milestone state.
#[must_use]
pub fn milestone_conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.procurement.milestone_conflict",
        "Conflicting milestone",
    )
    .with_status(409)
}

/// Resolves the unique dated `HalfUp` advance tax rate from `PackData`.
pub fn advance_rate(
    pack: &PackData,
    day: BusinessDate,
    code: &str,
) -> Result<RationalRate, ProblemDetails> {
    let invalid = |d: &str| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", d).with_status(422)
    };
    let rules = pack.rules.iter().filter(|r| {
        r.rule_code == code && r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)
    });
    let mut rules = rules.filter(|r| r.rounding_mode == RoundingMode::HalfUp);
    let (Some(r), None) = (rules.next(), rules.next()) else {
        return Err(invalid("expected one dated VAT rule"));
    };
    RationalRate::new(r.rate_num, r.rate_den).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })
}

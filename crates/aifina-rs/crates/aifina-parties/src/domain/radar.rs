//! Counterparty evidence and the deterministic posting decision.
use aifina_core::{BusinessDate, Money, OrgId, PartyId, WireMoney, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// Source artifact and its inclusive evidence freshness window.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryExtract {
    /// Immutable artifact locator.
    pub source_ref: String,
    /// Digest of the original extract bytes.
    pub sha256: [u8; 32],
    /// First date on which the observation is usable.
    pub observed_on: BusinessDate,
    /// Last date allowed by the pack freshness policy.
    pub fresh_through: BusinessDate,
}

/// Availability and provenance of a mandatory feature.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Evidence<T> {
    /// The registry supplied no usable observation.
    Unavailable,
    /// Feature accompanied by a dated extract.
    Observed {
        /// Neutral feature reported by the registry.
        value: T,
        /// Source and freshness bound for this feature.
        extract: RegistryExtract,
    },
}

impl<T> Evidence<T> {
    fn current(&self, as_of: BusinessDate) -> Option<&T> {
        match self {
            Self::Observed { value, extract }
                if !extract.source_ref.trim().is_empty()
                    && extract.observed_on <= as_of
                    && as_of <= extract.fresh_through =>
            {
                Some(value)
            }
            _ => None,
        }
    }
}

/// Registration facts used by the unconditional veto rules.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct RegistryStatus {
    /// Registration has ended.
    pub terminated: bool,
    /// Liquidation proceedings are active.
    pub in_liquidation: bool,
    /// Formal insolvency observation is active.
    pub under_observation: bool,
    /// Bankruptcy has been declared.
    pub bankrupt: bool,
    /// A representative is disqualified.
    pub disqualified: bool,
    /// An identity document is invalid.
    pub invalid_id: bool,
    /// Days the registry has flagged the particulars as unreliable.
    pub unreliable_particulars_days: u32,
}

/// Pack-normalized compliance classification.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum ComplianceRisk {
    /// No compliance penalty.
    Low,
    /// Triggers the shared risk or partial-block penalty.
    Medium,
    /// Vetoes automatic posting.
    High,
}

/// Pack-normalized restriction on the counterparty account.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum AccountBlock {
    /// The registry confirmed no restriction.
    None,
    /// Partial restriction contributing to the risk penalty.
    Partial,
    /// Active tax restriction, a veto on prepayments.
    ActiveTax,
}

/// None means the source positively confirmed there was no change.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct RecentChanges {
    /// Elapsed days since the most recent director change.
    pub days_since_director_change: Option<u32>,
    /// Elapsed days since the most recent region change.
    pub days_since_region_change: Option<u32>,
}

/// Mandatory evidence for a single scoped counterparty check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryManifest {
    /// Owning organization.
    pub org: OrgId,
    /// Counterparty checked.
    pub party: PartyId,
    /// Registration and identity facts.
    pub status: Evidence<RegistryStatus>,
    /// Completed months since registration.
    pub age_months: Evidence<u32>,
    /// Reported employee count.
    pub staff: Evidence<u32>,
    /// Elapsed time since changes in management or region.
    pub changes: Evidence<RecentChanges>,
    /// Compliance classification.
    pub risk: Evidence<ComplianceRisk>,
    /// Account restrictions.
    pub block: Evidence<AccountBlock>,
    /// Outstanding debt with decimal-string minor units on the wire.
    pub debt: Evidence<WireMoney>,
    /// Presence in the pack's adverse supplier registry.
    pub bad_supplier: Evidence<bool>,
}

/// Transaction against which the registry evidence is assessed.
#[derive(Debug)]
pub struct DealContext {
    /// Organization proposing the transaction.
    pub org: OrgId,
    /// Intended counterparty.
    pub party: PartyId,
    /// Date for evaluating freshness.
    pub as_of: BusinessDate,
    /// Deal value in minor units.
    pub amount: Money,
    /// Inclusive threshold supplied by the active pack in deal currency.
    pub large_deal_threshold: Money,
    /// Whether payment precedes delivery.
    pub prepayment: bool,
}

/// Triggered deductions followed by overriding vetoes in stable rule order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RadarReason {
    /// Registered for fewer than six months.
    YoungParty,
    /// At most one employee on a pack-defined large deal.
    SmallStaffLargeDeal,
    /// Director or region changed within ninety days.
    RecentChange,
    /// Medium compliance risk or partial account block.
    ElevatedRiskOrPartialBlock,
    /// Debt exceeds one quarter of the deal.
    HighDebt,
    /// Adverse supplier listing.
    BadSupplier,
    /// Registration ended or liquidation is underway.
    TerminationOrLiquidation,
    /// Active observation or bankruptcy proceedings.
    ObservationOrBankruptcy,
    /// High compliance classification.
    HighComplianceRisk,
    /// Disqualified representative or invalid identity.
    DisqualificationOrInvalidId,
    /// Unreliable particulars for more than 180 days.
    UnreliableParticulars,
    /// Active tax block on a proposed prepayment.
    ActiveTaxBlockWithPrepayment,
}

/// Posting outcome after freshness, scope and veto checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RadarDisposition {
    /// Completed positive check.
    Green,
    /// Tier two review with documented business purpose required.
    Yellow,
    /// Block automatic posting and warn treasury and control 026.
    Red,
    /// Mandatory evidence is missing, stale or unusable.
    Incomplete,
}

impl RadarDisposition {
    fn classify(score: u8, veto: bool, complete: bool) -> Self {
        match (veto, complete, score) {
            (true, _, _) | (_, true, 0..40) => Self::Red,
            (_, false, _) => Self::Incomplete,
            (_, true, 40..75) => Self::Yellow,
            _ => Self::Green,
        }
    }

    /// Positive counterparty input to the nine-gate evaluator.
    pub const fn opens_gate_eight(self) -> bool {
        matches!(self, Self::Green)
    }
    /// Whether the reviewer must establish business purpose.
    pub const fn requires_tier_two_and_business_purpose(self) -> bool {
        matches!(self, Self::Yellow)
    }
    /// Whether downstream controls should raise a red warning.
    pub const fn warn_treasury_and_control_026(self) -> bool {
        matches!(self, Self::Red)
    }
}

/// Explainable assessment for the supplied deal.
#[derive(Debug)]
pub struct RadarDecision {
    /// Arithmetic score from available evidence. Only the disposition governs posting.
    pub score: u8,
    /// Action determined by evidence completeness, vetoes and score.
    pub disposition: RadarDisposition,
    /// Triggered rules in evaluation order.
    pub reasons: Vec<RadarReason>,
}

impl RegistryManifest {
    /// SHA-256 of the RFC 8785 canonical evidence manifest.
    pub fn digest(&self) -> Result<String, aifina_core::JcsError> {
        jcs_sha256_hex(self)
    }

    /// Evaluate all deductions and vetoes for this transaction.
    pub fn assess(&self, deal: &DealContext) -> RadarDecision {
        use RadarReason::*;
        if self.org != deal.org || self.party != deal.party {
            return RadarDecision {
                score: 100,
                disposition: RadarDisposition::Incomplete,
                reasons: Vec::new(),
            };
        }
        let date = deal.as_of;
        let status = self.status.current(date);
        let age = self.age_months.current(date);
        let staff = self.staff.current(date);
        let changes = self.changes.current(date);
        let risk = self.risk.current(date);
        let block = self.block.current(date);
        let bad_supplier = self.bad_supplier.current(date);
        let debt = self
            .debt
            .current(date)
            .and_then(|debt| debt.minor_in(deal.amount.currency).ok())
            .filter(|&minor| minor >= 0);
        let valid_amounts = deal.amount.minor > 0
            && deal.large_deal_threshold.minor > 0
            && deal.amount.currency == deal.large_deal_threshold.currency;
        let complete = valid_amounts
            && status.is_some()
            && age.is_some()
            && staff.is_some()
            && changes.is_some()
            && risk.is_some()
            && block.is_some()
            && debt.is_some()
            && bad_supplier.is_some();
        let large_deal = valid_amounts && deal.amount.minor >= deal.large_deal_threshold.minor;
        let recent_change = changes.is_some_and(|c| {
            [c.days_since_director_change, c.days_since_region_change]
                .into_iter()
                .flatten()
                .any(|days| days < 90)
        });
        // Compare exact minor-unit ratios. No fractional amount is rounded.
        let high_debt = valid_amounts
            && debt.is_some_and(|d| 4 * i128::from(d) > i128::from(deal.amount.minor));
        let penalties = [
            (age.is_some_and(|&a| a < 6), 20, YoungParty),
            (
                large_deal && staff.is_some_and(|&s| s <= 1),
                20,
                SmallStaffLargeDeal,
            ),
            (recent_change, 15, RecentChange),
            (
                matches!(risk, Some(ComplianceRisk::Medium))
                    || matches!(block, Some(AccountBlock::Partial)),
                30,
                ElevatedRiskOrPartialBlock,
            ),
            (high_debt, 20, HighDebt),
            (bad_supplier == Some(&true), 25, BadSupplier),
        ];
        let mut reasons = Vec::new();
        let mut score = 100u8;
        for (applies, points, reason) in penalties {
            if applies {
                score = score.saturating_sub(points);
                reasons.push(reason);
            }
        }
        let penalties_count = reasons.len();
        for (applies, reason) in [
            (
                status.is_some_and(|s| s.terminated || s.in_liquidation),
                TerminationOrLiquidation,
            ),
            (
                status.is_some_and(|s| s.under_observation || s.bankrupt),
                ObservationOrBankruptcy,
            ),
            (
                matches!(risk, Some(ComplianceRisk::High)),
                HighComplianceRisk,
            ),
            (
                status.is_some_and(|s| s.disqualified || s.invalid_id),
                DisqualificationOrInvalidId,
            ),
            (
                status.is_some_and(|s| s.unreliable_particulars_days > 180),
                UnreliableParticulars,
            ),
            (
                deal.prepayment && matches!(block, Some(AccountBlock::ActiveTax)),
                ActiveTaxBlockWithPrepayment,
            ),
        ] {
            if applies {
                reasons.push(reason);
            }
        }
        RadarDecision {
            score,
            disposition: RadarDisposition::classify(
                score,
                reasons.len() > penalties_count,
                complete,
            ),
            reasons,
        }
    }
}

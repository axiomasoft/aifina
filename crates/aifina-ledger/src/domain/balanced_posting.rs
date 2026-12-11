//! Balanced declarative posting verification and immutable pack audit stamping.
//!
//! Enforces `sum(debit) == sum(credit)` per currency in checked `i128` minor units
//! before declarative postings emitted by Layer-1 engines can be committed to the ledger,
//! and attaches immutable `(pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)` stamps.

use std::collections::BTreeMap;
use std::fmt;

use aifina_core::{CurrencyCode, MAX_SAFE_MONEY_MINOR, Money, ProblemDetails};
use serde::{Deserialize, Serialize};

use super::account_determination::{AccountDeterminationMatrix, AccountDeterminationQuery};

/// Side of a declarative ledger leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PostingSide {
    /// Debit side.
    Debit,
    /// Credit side.
    Credit,
}

/// Immutable regulatory pack provenance stamped onto posted ledger batches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackAuditStamp {
    /// Lowercase 64-hex SHA-256 of the pinned `.atcp` manifest.
    pub pinned_pack_sha256: String,
    /// Optional lowercase 64-hex SHA-256 of the pinned `calc.wasm` component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calc_wasm_sha256: Option<String>,
    /// Lowercase 64-hex RFC 8785 JCS SHA-256 of the rule evaluation trace.
    pub rule_trace_sha256: String,
}

impl PackAuditStamp {
    /// Validates that all present SHA-256 digests are canonical 64-character lowercase hex.
    pub fn validate(&self) -> Result<(), BalancedPostingError> {
        validate_sha256_hex("pinned_pack_sha256", &self.pinned_pack_sha256)?;
        if let Some(wasm) = &self.calc_wasm_sha256 {
            validate_sha256_hex("calc_wasm_sha256", wasm)?;
        }
        validate_sha256_hex("rule_trace_sha256", &self.rule_trace_sha256)?;
        Ok(())
    }
}

/// Single resolved ledger leg emitted from declarative rules or compute packs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclarativePostingLeg {
    /// Resolved Chart of Accounts code.
    pub account_code: String,
    /// Original semantic role before account determination.
    pub account_role: String,
    /// Debit or credit side.
    pub side: PostingSide,
    /// Exact monetary amount in ISO 4217 minor units.
    pub amount: Money,
    /// Signed tax-grid tags attached to this leg.
    #[serde(default)]
    pub tax_grid_tags: Vec<String>,
    /// Rule identifier that emitted this leg.
    pub rule_id: String,
}

/// Paired semantic debit/credit emission prior to 5-axis account determination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticPostingPair {
    /// Semantic debit account role.
    pub debit_role: String,
    /// Semantic credit account role.
    pub credit_role: String,
    /// Exact positive monetary amount.
    pub amount: Money,
    /// Signed tax-grid tags carried forward onto ledger postings.
    #[serde(default)]
    pub tax_grid_tags: Vec<String>,
    /// Emitting rule identifier.
    pub rule_id: String,
}

/// Failure when validating or stamping declarative posting legs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BalancedPostingError {
    /// Posting batch has no legs.
    EmptyBatch,
    /// Leg has an invalid account code, role, or rule identifier.
    InvalidLeg(String),
    /// Monetary amount is zero, negative, or exceeds `MAX_SAFE_MONEY_MINOR`.
    InvalidAmount(i64),
    /// Per-currency double-entry invariant violated (`sum(debit) != sum(credit)`).
    UnbalancedCurrency {
        /// Currency whose debits and credits diverge.
        currency: CurrencyCode,
        /// Exact debit total in minor units.
        debit_minor: i128,
        /// Exact credit total in minor units.
        credit_minor: i128,
    },
    /// Checked arithmetic overflow while summing legs.
    Overflow,
    /// Digest format violation in [`PackAuditStamp`].
    InvalidDigest {
        /// Field name containing the malformed digest.
        field: &'static str,
    },
    /// Account determination failed while resolving semantic roles.
    AccountDetermination(super::account_determination::AccountDeterminationError),
}

impl From<super::account_determination::AccountDeterminationError> for BalancedPostingError {
    fn from(err: super::account_determination::AccountDeterminationError) -> Self {
        Self::AccountDetermination(err)
    }
}

impl fmt::Display for BalancedPostingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyBatch => {
                f.write_str("declarative posting batch must contain at least one leg")
            }
            Self::InvalidLeg(msg) => write!(f, "invalid declarative posting leg: {msg}"),
            Self::InvalidAmount(v) => write!(
                f,
                "invalid posting amount {v} (must be in 1..={MAX_SAFE_MONEY_MINOR})"
            ),
            Self::UnbalancedCurrency {
                currency,
                debit_minor,
                credit_minor,
            } => write!(
                f,
                "unbalanced posting in {currency}: debit={debit_minor}, credit={credit_minor}"
            ),
            Self::Overflow => f.write_str("integer overflow while verifying posting balance"),
            Self::InvalidDigest { field } => {
                write!(f, "invalid SHA-256 hex digest in `{field}`")
            }
            Self::AccountDetermination(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BalancedPostingError {}

impl BalancedPostingError {
    /// Maps this error into an RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn problem(self) -> ProblemDetails {
        let code = match &self {
            Self::UnbalancedCurrency { .. } => "aifina.ledger.unbalanced_declarative_posting",
            Self::AccountDetermination(err) => return err.clone().problem(),
            Self::EmptyBatch
            | Self::InvalidLeg(_)
            | Self::InvalidAmount(_)
            | Self::Overflow
            | Self::InvalidDigest { .. } => "aifina.ledger.invalid_declarative_posting",
        };
        ProblemDetails::from_code(code, self.to_string()).with_status(422)
    }
}

/// Verified, immutable, double-entry-balanced batch ready for ledger persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalancedPostingBatch {
    legs: Vec<DeclarativePostingLeg>,
    totals_by_currency: BTreeMap<CurrencyCode, i64>,
    audit_stamp: PackAuditStamp,
}

impl BalancedPostingBatch {
    /// Verifies `sum(debit) == sum(credit)` per currency and validates the immutable audit stamp.
    pub fn verify_and_stamp(
        legs: Vec<DeclarativePostingLeg>,
        audit_stamp: PackAuditStamp,
    ) -> Result<Self, BalancedPostingError> {
        audit_stamp.validate()?;
        if legs.is_empty() {
            return Err(BalancedPostingError::EmptyBatch);
        }

        let mut sums: BTreeMap<CurrencyCode, (i128, i128)> = BTreeMap::new();
        for leg in &legs {
            if leg.account_code.trim().is_empty()
                || leg.account_role.trim().is_empty()
                || leg.rule_id.trim().is_empty()
            {
                return Err(BalancedPostingError::InvalidLeg(
                    "account_code, account_role, and rule_id must be non-empty".to_owned(),
                ));
            }
            if leg.amount.minor <= 0 || leg.amount.minor > MAX_SAFE_MONEY_MINOR {
                return Err(BalancedPostingError::InvalidAmount(leg.amount.minor));
            }
            let entry = sums.entry(leg.amount.currency).or_insert((0, 0));
            let delta = i128::from(leg.amount.minor);
            match leg.side {
                PostingSide::Debit => {
                    entry.0 = entry
                        .0
                        .checked_add(delta)
                        .ok_or(BalancedPostingError::Overflow)?;
                }
                PostingSide::Credit => {
                    entry.1 = entry
                        .1
                        .checked_add(delta)
                        .ok_or(BalancedPostingError::Overflow)?;
                }
            }
        }

        let mut totals_by_currency = BTreeMap::new();
        for (currency, (debit_minor, credit_minor)) in sums {
            if debit_minor != credit_minor {
                return Err(BalancedPostingError::UnbalancedCurrency {
                    currency,
                    debit_minor,
                    credit_minor,
                });
            }
            let total = i64::try_from(debit_minor).map_err(|_| BalancedPostingError::Overflow)?;
            if total > MAX_SAFE_MONEY_MINOR {
                return Err(BalancedPostingError::Overflow);
            }
            totals_by_currency.insert(currency, total);
        }

        Ok(Self {
            legs,
            totals_by_currency,
            audit_stamp,
        })
    }

    /// Resolves paired semantic emissions through [`AccountDeterminationMatrix`], verifies
    /// `sum(debit) == sum(credit)`, and attaches the immutable [`PackAuditStamp`].
    pub fn from_semantic_pairs(
        matrix: &AccountDeterminationMatrix,
        event: &str,
        valuation_class: &str,
        tax_regime: &str,
        counterparty_class: &str,
        pairs: &[SemanticPostingPair],
        audit_stamp: PackAuditStamp,
    ) -> Result<Self, BalancedPostingError> {
        let mut legs = Vec::with_capacity(pairs.len().saturating_mul(2));
        for pair in pairs {
            let debit_match = matrix.resolve(&AccountDeterminationQuery {
                event: event.to_owned(),
                account_role: pair.debit_role.clone(),
                valuation_class: valuation_class.to_owned(),
                tax_regime: tax_regime.to_owned(),
                counterparty_class: counterparty_class.to_owned(),
            })?;
            let credit_match = matrix.resolve(&AccountDeterminationQuery {
                event: event.to_owned(),
                account_role: pair.credit_role.clone(),
                valuation_class: valuation_class.to_owned(),
                tax_regime: tax_regime.to_owned(),
                counterparty_class: counterparty_class.to_owned(),
            })?;
            legs.push(DeclarativePostingLeg {
                account_code: debit_match.account_code,
                account_role: pair.debit_role.clone(),
                side: PostingSide::Debit,
                amount: pair.amount,
                tax_grid_tags: pair.tax_grid_tags.clone(),
                rule_id: pair.rule_id.clone(),
            });
            legs.push(DeclarativePostingLeg {
                account_code: credit_match.account_code,
                account_role: pair.credit_role.clone(),
                side: PostingSide::Credit,
                amount: pair.amount,
                tax_grid_tags: pair.tax_grid_tags.clone(),
                rule_id: pair.rule_id.clone(),
            });
        }
        Self::verify_and_stamp(legs, audit_stamp)
    }

    /// Verified ledger legs.
    #[must_use]
    pub fn legs(&self) -> &[DeclarativePostingLeg] {
        &self.legs
    }

    /// Balanced debit (== credit) totals per currency in minor units.
    #[must_use]
    pub fn totals_by_currency(&self) -> &BTreeMap<CurrencyCode, i64> {
        &self.totals_by_currency
    }

    /// Immutable regulatory pack provenance stamp.
    #[must_use]
    pub fn audit_stamp(&self) -> &PackAuditStamp {
        &self.audit_stamp
    }
}

fn validate_sha256_hex(field: &'static str, value: &str) -> Result<(), BalancedPostingError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(BalancedPostingError::InvalidDigest { field });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_determination::AccountDeterminationRule;

    fn stamp() -> PackAuditStamp {
        PackAuditStamp {
            pinned_pack_sha256: "a".repeat(64),
            calc_wasm_sha256: Some("b".repeat(64)),
            rule_trace_sha256: "c".repeat(64),
        }
    }

    #[test]
    fn enforces_debit_equals_credit_per_currency_and_stamps_pack()
    -> Result<(), BalancedPostingError> {
        let usd = CurrencyCode::USD;
        let eur = CurrencyCode::EUR;
        let balanced = BalancedPostingBatch::verify_and_stamp(
            vec![
                DeclarativePostingLeg {
                    account_code: "1200".to_owned(),
                    account_role: "AR".to_owned(),
                    side: PostingSide::Debit,
                    amount: Money::new(11_500, usd).map_err(|_| BalancedPostingError::Overflow)?,
                    tax_grid_tags: vec!["+SALES_GROSS".to_owned()],
                    rule_id: "sales.std".to_owned(),
                },
                DeclarativePostingLeg {
                    account_code: "4000".to_owned(),
                    account_role: "REVENUE".to_owned(),
                    side: PostingSide::Credit,
                    amount: Money::new(10_000, usd).map_err(|_| BalancedPostingError::Overflow)?,
                    tax_grid_tags: vec!["+SALES_NET".to_owned()],
                    rule_id: "sales.std".to_owned(),
                },
                DeclarativePostingLeg {
                    account_code: "2200".to_owned(),
                    account_role: "OUTPUT_TAX".to_owned(),
                    side: PostingSide::Credit,
                    amount: Money::new(1_500, usd).map_err(|_| BalancedPostingError::Overflow)?,
                    tax_grid_tags: vec!["+TAX_OUT".to_owned()],
                    rule_id: "sales.std".to_owned(),
                },
            ],
            stamp(),
        )?;
        assert_eq!(balanced.totals_by_currency().get(&usd), Some(&11_500));
        assert_eq!(balanced.audit_stamp().pinned_pack_sha256.len(), 64);

        let unbalanced = BalancedPostingBatch::verify_and_stamp(
            vec![
                DeclarativePostingLeg {
                    account_code: "1200".to_owned(),
                    account_role: "AR".to_owned(),
                    side: PostingSide::Debit,
                    amount: Money::new(10_000, usd).map_err(|_| BalancedPostingError::Overflow)?,
                    tax_grid_tags: vec![],
                    rule_id: "sales.bad".to_owned(),
                },
                DeclarativePostingLeg {
                    account_code: "4000".to_owned(),
                    account_role: "REVENUE".to_owned(),
                    side: PostingSide::Credit,
                    amount: Money::new(10_000, eur).map_err(|_| BalancedPostingError::Overflow)?,
                    tax_grid_tags: vec![],
                    rule_id: "sales.bad".to_owned(),
                },
            ],
            stamp(),
        );
        assert!(matches!(
            unbalanced,
            Err(BalancedPostingError::UnbalancedCurrency { .. })
        ));
        Ok(())
    }

    #[test]
    fn resolves_semantic_pairs_through_account_determination() -> Result<(), BalancedPostingError> {
        let matrix = AccountDeterminationMatrix::compile(vec![
            AccountDeterminationRule {
                rule_id: "ar.default".to_owned(),
                priority: 10,
                overrides: None,
                event: "SALES_INVOICE".to_owned(),
                account_role: "AR_CUSTOMER".to_owned(),
                valuation_class: "*".to_owned(),
                tax_regime: "*".to_owned(),
                counterparty_class: "*".to_owned(),
                account_code: "1200".to_owned(),
                legal_ref: None,
            },
            AccountDeterminationRule {
                rule_id: "rev.default".to_owned(),
                priority: 10,
                overrides: None,
                event: "SALES_INVOICE".to_owned(),
                account_role: "REVENUE_MERCHANDISE".to_owned(),
                valuation_class: "MERCHANDISE".to_owned(),
                tax_regime: "STANDARD".to_owned(),
                counterparty_class: "DOMESTIC".to_owned(),
                account_code: "4010".to_owned(),
                legal_ref: None,
            },
        ])?;

        let batch = BalancedPostingBatch::from_semantic_pairs(
            &matrix,
            "SALES_INVOICE",
            "MERCHANDISE",
            "STANDARD",
            "DOMESTIC",
            &[SemanticPostingPair {
                debit_role: "AR_CUSTOMER".to_owned(),
                credit_role: "REVENUE_MERCHANDISE".to_owned(),
                amount: Money::new(50_000, CurrencyCode::USD)
                    .map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec!["+SALES_GROSS".to_owned()],
                rule_id: "sales.goods".to_owned(),
            }],
            stamp(),
        )?;
        assert_eq!(batch.legs().len(), 2);
        assert_eq!(batch.legs()[0].account_code, "1200");
        assert_eq!(batch.legs()[1].account_code, "4010");
        Ok(())
    }
}

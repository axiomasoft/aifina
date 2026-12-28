//! Partitioned balance validator (`I1a + I1b`), synthetic posting guard, and correspondence checks
//! (`#![forbid(unsafe_code)]`, checked `i128`).

use std::collections::BTreeMap;

use aifina_core::{Money, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode};
use serde::{Deserialize, Serialize};

use super::settlement_balance::{
    ContractAccountBalance, ExpandedSettlementReport, allocate_monetary_share, checked_add_i128,
    checked_gl_i64, compute_expanded_settlement_balances, validate_normal_side_balance,
};
use super::types::{AccountClass, AccountKind, AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::DimensionRegistry;

/// Explicit Debit <-> Credit correspondence pair referencing leg indices within one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CorrespondencePair {
    /// Zero-based index of the debit leg.
    pub debit_leg_index: usize,
    /// Zero-based index of the credit leg.
    pub credit_leg_index: usize,
}

/// Summary of validated partitioned totals in the entry's functional currency (`Money` wire format).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidatedEntrySummary {
    /// Total debit (= credit) balance-sheet turnover (`I1a`).
    pub balance_turnover: Money,
    /// Total debit (= credit) off-balance turnover (`I1b`).
    pub off_balance_turnover: Money,
    /// Validated number of journal legs.
    pub leg_count: usize,
}

/// Pure domain validator enforcing `I1a + I1b`, synthetic account bans, subkonto requirements,
/// normal-side balance signs, and expanded contract settlement calculations.
pub struct AccountPolicyValidator;

impl AccountPolicyValidator {
    /// Validates journal legs against resolved `AccountVersion` slices in checked `i128`:
    /// - `legs.len() >= 2` (`ERR_SINGLE_LEG_FORBIDDEN`)
    /// - book scope compatibility (`ERR_BOOK_SCOPE_MISMATCH`)
    /// - postable leaf enforcement (`SYNTHETIC_ACCOUNT_POSTING`)
    /// - required subkonto presence (`ERR_MISSING_REQUIRED_SUBKONTO`)
    /// - correspondence pairs stay within one book and one `AccountClass`
    /// - independent `I1a` (balance) and `I1b` (off-balance) zero-sum checks
    pub fn validate_entry_legs(
        entry_book: BookScope,
        legs: &[LegInput],
        accounts: &BTreeMap<PrefixedUlid, AccountVersion>,
        corr_pairs: &[CorrespondencePair],
    ) -> Result<ValidatedEntrySummary, ProblemDetails> {
        Self::validate_projected(entry_book, legs, accounts, corr_pairs, |leg| leg)
            .map(|(summary, _)| summary)
    }

    /// Keep resolved versions in line order so posting can use the same validated references.
    pub(crate) fn validate_projected<'a, T>(
        entry_book: BookScope,
        legs: &[T],
        accounts: &'a BTreeMap<PrefixedUlid, AccountVersion>,
        corr_pairs: &[CorrespondencePair],
        project: impl Fn(&T) -> &LegInput,
    ) -> Result<(ValidatedEntrySummary, Vec<&'a AccountVersion>), ProblemDetails> {
        if legs.len() < 2 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.single_leg_forbidden",
                "ERR_SINGLE_LEG_FORBIDDEN: journal entry requires at least 2 legs",
            )
            .with_status(422));
        }

        let base_currency = project(&legs[0]).base_amount.currency;
        let mut resolved: Vec<&AccountVersion> = Vec::with_capacity(legs.len());
        let mut bal_dr: i128 = 0;
        let mut bal_cr: i128 = 0;
        let mut ob_dr: i128 = 0;
        let mut ob_cr: i128 = 0;

        for leg in legs.iter().map(&project) {
            if leg.base_amount.currency != base_currency {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.base_currency_mismatch",
                    format!(
                        "ERR_BASE_CURRENCY_MISMATCH: leg base currency `{}` does not match entry base currency `{base_currency}`",
                        leg.base_amount.currency
                    ),
                )
                .with_status(422));
            }
            let av = accounts.get(&leg.account_version_id).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.account_version_missing",
                    format!(
                        "ERR_ACCOUNT_VERSION_MISSING: unknown account_version_id `{}`",
                        leg.account_version_id
                    ),
                )
                .with_status(422)
            })?;
            if !av.book_scope.compatible_with_entry_book(entry_book) {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.book_scope_mismatch",
                    format!(
                        "ERR_BOOK_SCOPE_MISMATCH: account `{}` belongs to book `{}` but entry is `{}`",
                        av.code, av.book_scope, entry_book
                    ),
                )
                .with_status(422));
            }
            if !av.is_postable {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.synthetic_account_posting",
                    format!(
                        "SYNTHETIC_ACCOUNT_POSTING: direct posting to synthetic group `{}` is forbidden",
                        av.code
                    ),
                )
                .with_status(422));
            }
            DimensionRegistry::validate_leg_dimensions(
                &av.code,
                &av.subkonto_schema,
                &leg.hot_slots,
                &leg.extra_dims,
            )?;

            let minor = i128::from(leg.base_amount.minor);
            match (av.account_class, leg.side) {
                (AccountClass::Balance, LegSide::Debit) => {
                    bal_dr = checked_add_i128(bal_dr, minor)?;
                }
                (AccountClass::Balance, LegSide::Credit) => {
                    bal_cr = checked_add_i128(bal_cr, minor)?;
                }
                (AccountClass::OffBalance, LegSide::Debit) => {
                    ob_dr = checked_add_i128(ob_dr, minor)?;
                }
                (AccountClass::OffBalance, LegSide::Credit) => {
                    ob_cr = checked_add_i128(ob_cr, minor)?;
                }
            }
            resolved.push(av);
        }

        for pair in corr_pairs {
            let dr_leg = legs.get(pair.debit_leg_index).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.invalid_correspondence_pair",
                    "correspondence debit_leg_index out of range",
                )
                .with_status(422)
            })?;
            let cr_leg = legs.get(pair.credit_leg_index).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.invalid_correspondence_pair",
                    "correspondence credit_leg_index out of range",
                )
                .with_status(422)
            })?;
            if project(dr_leg).side != LegSide::Debit || project(cr_leg).side != LegSide::Credit {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_correspondence_pair",
                    "correspondence pair must link a debit leg to a credit leg",
                )
                .with_status(422));
            }
            let dr_av = resolved[pair.debit_leg_index];
            let cr_av = resolved[pair.credit_leg_index];
            if dr_av.account_class != cr_av.account_class {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.cross_class_correspondence",
                    format!(
                        "ERR_CROSS_CLASS_CORRESPONDENCE: cannot pair `{}` ({}) with `{}` ({})",
                        dr_av.code,
                        dr_av.account_class.as_str(),
                        cr_av.code,
                        cr_av.account_class.as_str()
                    ),
                )
                .with_status(422));
            }
            if !dr_av.book_scope.compatible_with_entry_book(entry_book)
                || !cr_av.book_scope.compatible_with_entry_book(entry_book)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.book_scope_mismatch",
                    "correspondence pair crosses book boundaries",
                )
                .with_status(422));
            }
        }

        if bal_dr != bal_cr {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.i1a_balance_mismatch",
                format!("I1a_BALANCE_MISMATCH: balance debit ({bal_dr}) != credit ({bal_cr})"),
            )
            .with_status(422));
        }
        if ob_dr != ob_cr {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.i1b_offbalance_mismatch",
                format!("I1b_OFFBALANCE_MISMATCH: off-balance debit ({ob_dr}) != credit ({ob_cr})"),
            )
            .with_status(422));
        }

        let balance_turnover = Money::new(checked_gl_i64(bal_dr)?, base_currency).map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.amount_overflow", e.to_string())
                .with_status(422)
        })?;
        let off_balance_turnover =
            Money::new(checked_gl_i64(ob_dr)?, base_currency).map_err(|e| {
                ProblemDetails::from_code("aifina.ledger.amount_overflow", e.to_string())
                    .with_status(422)
            })?;

        Ok((
            ValidatedEntrySummary {
                balance_turnover,
                off_balance_turnover,
                leg_count: legs.len(),
            },
            resolved,
        ))
    }

    /// Validates normal-side balance non-negativity for settlement leaves.
    pub fn validate_normal_side_balance(
        account_code: &str,
        account_kind: AccountKind,
        disallow_negative_balance: bool,
        debit_minor: i128,
        credit_minor: i128,
    ) -> Result<i128, ProblemDetails> {
        validate_normal_side_balance(
            account_code,
            account_kind,
            disallow_negative_balance,
            debit_minor,
            credit_minor,
        )
    }

    /// Computes expanded settlement balances per `(party_id, contract_id, currency)`.
    pub fn compute_expanded_settlement_balances(
        rows: &[ContractAccountBalance],
    ) -> Result<ExpandedSettlementReport, ProblemDetails> {
        compute_expanded_settlement_balances(rows)
    }

    /// Applies monetary division / rational share with explicit `RoundingMode`.
    pub fn allocate_monetary_share(
        amount: Money,
        rate: RationalRate,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        allocate_monetary_share(amount, rate, rounding)
    }
}

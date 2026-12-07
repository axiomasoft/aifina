//! Pure constructors, classification invariants, and trial-balance visibility filter for the
//! technical off-balance bridge `000.OB` (`ADR-019`).

use std::collections::BTreeMap;

use aifina_core::{Money, PrefixedUlid, ProblemDetails};

use super::types::{AccountClass, AccountKind, AccountVersion, LegInput, LegSide};
use crate::domain::dimensions::HotDimensionSlots;

/// Canonical code of the sole technical off-balance bridge account.
pub const BRIDGE_ACCOUNT_CODE: &str = "000.OB";

/// Pure constructors and visibility filters for the `000.OB` off-balance bridge.
pub struct OffBalanceBridge;

impl OffBalanceBridge {
    /// Enforces DB-level bridge exclusivity invariant in the domain layer:
    /// `000.OB` <=> `(OffBalanceBridge, OffBalance, is_postable == true)`, and every
    /// `OffBalance` kind must have `AccountClass::OffBalance`.
    pub fn validate_account_classification(
        code: &str,
        account_class: AccountClass,
        account_kind: AccountKind,
        is_postable: bool,
    ) -> Result<(), ProblemDetails> {
        let is_bridge_code = code == BRIDGE_ACCOUNT_CODE;
        let is_bridge_kind = account_kind == AccountKind::OffBalanceBridge;
        if is_bridge_code || is_bridge_kind {
            if !(is_bridge_code
                && is_bridge_kind
                && account_class == AccountClass::OffBalance
                && is_postable)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_off_balance_bridge",
                    format!(
                        "ERR_INVALID_OFF_BALANCE_BRIDGE: only postable off_balance `{BRIDGE_ACCOUNT_CODE}` may use account_kind `off_balance_bridge` (got code `{code}`)"
                    ),
                )
                .with_status(422));
            }
            return Ok(());
        }
        match (account_class, account_kind) {
            (AccountClass::OffBalance, AccountKind::OffBalance) => Ok(()),
            (
                AccountClass::Balance,
                AccountKind::Active
                | AccountKind::Passive
                | AccountKind::ActivePassive
                | AccountKind::Suspense,
            ) => Ok(()),
            _ => Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_account_classification",
                format!(
                    "account `{code}` has incompatible class `{}` and kind `{}`",
                    account_class.as_str(),
                    account_kind.as_str()
                ),
            )
            .with_status(422)),
        }
    }

    /// Builds a balanced two-leg off-balance entry paired against technical bridge `000.OB`.
    ///
    /// - Receipt (`LegSide::Debit`, `+S`): `Dr target (+S) / Cr 000.OB (+S)`
    /// - Disposal (`LegSide::Credit`, `+S`): `Dr 000.OB (+S) / Cr target (+S)`
    pub fn build_single_off_balance_legs(
        account_version_id: PrefixedUlid,
        bridge_000ob_version_id: PrefixedUlid,
        side: LegSide,
        amount: Money,
    ) -> Result<[LegInput; 2], ProblemDetails> {
        if account_version_id == bridge_000ob_version_id {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_off_balance_bridge",
                "target off-balance account cannot equal bridge account",
            )
            .with_status(422));
        }
        if amount.minor == 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.zero_leg_amount",
                "off-balance leg amount must be non-zero",
            )
            .with_status(422));
        }
        let target_leg = LegInput {
            account_version_id,
            side,
            amount,
            base_amount: amount,
            hot_slots: HotDimensionSlots::default(),
            extra_dims: BTreeMap::new(),
        };
        let bridge_side = match side {
            LegSide::Debit => LegSide::Credit,
            LegSide::Credit => LegSide::Debit,
        };
        let bridge_leg = LegInput {
            account_version_id: bridge_000ob_version_id,
            side: bridge_side,
            amount,
            base_amount: amount,
            hot_slots: HotDimensionSlots::default(),
            extra_dims: BTreeMap::new(),
        };
        Ok(match side {
            LegSide::Debit => [target_leg, bridge_leg],
            LegSide::Credit => [bridge_leg, target_leg],
        })
    }

    /// Builds a direct internal transfer between two off-balance accounts without involving `000.OB`.
    pub fn build_internal_off_balance_transfer_legs(
        debit_account_version_id: PrefixedUlid,
        credit_account_version_id: PrefixedUlid,
        amount: Money,
    ) -> Result<[LegInput; 2], ProblemDetails> {
        if debit_account_version_id == credit_account_version_id {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_off_balance_transfer",
                "internal off-balance transfer requires two distinct accounts",
            )
            .with_status(422));
        }
        if amount.minor == 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.zero_leg_amount",
                "off-balance transfer amount must be non-zero",
            )
            .with_status(422));
        }
        Ok([
            LegInput {
                account_version_id: debit_account_version_id,
                side: LegSide::Debit,
                amount,
                base_amount: amount,
                hot_slots: HotDimensionSlots::default(),
                extra_dims: BTreeMap::new(),
            },
            LegInput {
                account_version_id: credit_account_version_id,
                side: LegSide::Credit,
                amount,
                base_amount: amount,
                hot_slots: HotDimensionSlots::default(),
                extra_dims: BTreeMap::new(),
            },
        ])
    }

    /// Filters trial balance and financial statement projections so technical bridge `000.OB`
    /// is hidden from reports while still participating in `I1b` balance checks.
    #[must_use]
    pub const fn is_visible_in_statutory_trial_balance(v: &AccountVersion) -> bool {
        !matches!(v.account_kind, AccountKind::OffBalanceBridge)
    }
}

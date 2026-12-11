//! Capital investments on 08 and independent book and tax recognition on commissioning.
use crate::{
    commands::{JournalEffect, post},
    depreciation_engine::share,
    model::{AssetClass, AssetError, AssetKey},
};
use aifina_core::{CurrencyCode, Money, PrefixedUlid};

/// Capitalized expenditure attributed to one asset under construction.
#[derive(Clone, Debug)]
pub struct CipCostItem {
    /// Source cost row, consumed in full.
    pub id: PrefixedUlid,
    /// Intended asset in its owning organization.
    pub key: AssetKey,
    /// Eligible net expenditure after recoverable taxes.
    pub cost: Money,
}

/// Source of a directly attributable capital cost.
#[derive(Clone, Copy, Debug)]
pub enum CapitalCostSource {
    /// Invoiced acquisition or contractor cost.
    Supplier,
    /// Materials consumed in construction.
    Materials,
    /// Direct construction payroll.
    Payroll,
}

impl AssetClass {
    fn cip_account(self) -> &'static str {
        match self {
            Self::Fixed | Self::LeasePpa01_03 => "08.04",
            Self::Intangible => "08.05",
        }
    }
}

impl CipCostItem {
    /// Accrue the eligible expenditure on the same 08 subaccount used at commissioning.
    pub fn capitalize(
        &self,
        class: AssetClass,
        source: CapitalCostSource,
    ) -> Result<JournalEffect, AssetError> {
        if self.cost.minor <= 0 {
            return Err(AssetError::Invalid("capital cost must be positive"));
        }
        Ok(JournalEffect {
            debit: class.cip_account(),
            credit: match source {
                CapitalCostSource::Supplier => "60",
                CapitalCostSource::Materials => "10",
                CapitalCostSource::Payroll => "70",
            },
            amount: Money::new(self.cost.minor, self.cost.currency)?,
        })
    }
}

/// Accounting policy elections at the commissioning date.
#[derive(Clone, Copy, Debug)]
pub struct CommissionPolicy {
    /// Items below this BU materiality limit are expensed and tracked off balance.
    pub low_value_limit: Money,
    /// Elected tax bonus (0, 1000 or 3000 basis points).
    pub nu_amort_bonus_bps: u16,
}

/// Effects and opening bases for a whole commissioned object.
#[derive(Clone, Debug)]
pub struct CommissionedAsset {
    /// On-balance book amount after low-value policy.
    pub book_basis: Money,
    /// Tax basis available for amortization after bonus.
    pub nu_basis: Money,
    /// Immediate tax expense for below-threshold assets or elected bonus.
    pub nu_expense: Money,
    /// All selected cost rows are consumed in full.
    pub no_partial_split: bool,
    /// Book transfer and off-balance tracking entries.
    pub effects: Vec<JournalEffect>,
}

/// Commission a complete object from eligible, uniquely identified 08 cost rows.
pub fn commission_asset(
    key: &AssetKey,
    class: AssetClass,
    costs: &[CipCostItem],
    policy: CommissionPolicy,
) -> Result<CommissionedAsset, AssetError> {
    let limit = policy.low_value_limit;
    if costs.is_empty()
        || limit.currency != CurrencyCode::RUB
        || limit.minor < 0
        || !matches!(policy.nu_amort_bonus_bps, 0 | 1000 | 3000)
    {
        return Err(AssetError::Invalid(
            "invalid commissioning policy or empty cost ledger",
        ));
    }
    let zero = Money::zero(limit.currency);
    let mut total = zero;
    let mut seen = std::collections::BTreeSet::new();
    for row in costs {
        if row.key != *key || row.cost.minor <= 0 || !seen.insert(&row.id) {
            return Err(AssetError::Invalid(
                "invalid, duplicate or unowned cost item",
            ));
        }
        total = total.checked_add(row.cost)?;
    }
    let mut effects = Vec::new();
    let cip = class.cip_account();
    let low_value = total.minor < limit.minor;
    post(
        &mut effects,
        if low_value { "26" } else { class.account() },
        cip,
        total,
    );
    if low_value {
        post(&mut effects, "012", "000.OB", total);
    }
    let nu_expense = if total.minor <= 10_000_000 {
        total
    } else {
        share(total, i128::from(policy.nu_amort_bonus_bps), 10_000)?
    };
    Ok(CommissionedAsset {
        book_basis: if low_value { zero } else { total },
        nu_basis: total.checked_sub(nu_expense)?,
        nu_expense,
        no_partial_split: true,
        effects,
    })
}

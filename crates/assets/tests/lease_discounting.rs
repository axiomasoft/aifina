//! Net-of-tax measurement and postings through the public lease aggregate.
#![forbid(unsafe_code)]

use aifina_assets::{
    commands::{EffectiveChange, JournalEffect},
    lease::{
        DiscountMethod::*,
        Installment, LeaseBalances, LeaseKey,
        LeaseMode::*,
        LeasePeriod, LeaseTerms,
        PaymentTiming::*,
        commands::{AccrueLease, ModifyLease, RecognizeLease},
        discounting_engine::measure,
        lifecycle_service::{Lease, recognize},
    },
    model::{AssetError, AssetKey},
};
use aifina_core::{
    AssetId, BusinessDate, CurrencyCode, Money, MoneyError, OrgId, PrefixedUlid, RationalRate,
    RoundingMode::{self, *},
    div_rounded,
};
use aifina_ledger::domain::month_close::inputs::{BalanceNature, Pbu18Origin};

#[path = "lease_discounting/revisions.rs"]
mod revisions;
#[path = "lease_discounting/valuation.rs"]
mod valuation;
#[path = "lease_discounting/vector.rs"]
mod vector;

type Result<T = ()> = std::result::Result<T, AssetError>;

fn cash(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}

fn balances(rou: i64, liability: i64) -> LeaseBalances {
    LeaseBalances {
        rou: cash(rou),
        liability: cash(liability),
    }
}

fn invoice(until: BusinessDate, net: i64, vat: i64) -> Installment {
    Installment {
        until,
        net: cash(net),
        vat: cash(vat),
    }
}

fn contract_key() -> Result<LeaseKey> {
    Ok(LeaseKey {
        asset: AssetKey {
            org_id: OrgId::from_parts(7, 0, 1),
            asset_id: AssetId::from_parts(7, 0, 2),
        },
        contract_id: PrefixedUlid::from_parts("lse", 7, 0, 3)
            .map_err(|_| AssetError::Invalid("contract id"))?,
    })
}

fn contract(terms: LeaseTerms) -> Result<RecognizeLease> {
    Ok(RecognizeLease {
        key: contract_key()?,
        terms,
        locked_through: None,
    })
}

fn accrue(until: BusinessDate) -> Result<AccrueLease> {
    Ok(AccrueLease {
        period_end: until.checked_add_days(-1)?,
        locked_through: None,
    })
}

fn entry(debit: &'static str, credit: &'static str, amount: i64) -> JournalEffect {
    JournalEffect {
        debit,
        credit,
        amount: cash(amount),
    }
}

fn check_pair(lease: &Lease, before: LeaseBalances, after: LeaseBalances) -> Result {
    let rate = RationalRate::new(1, 4)?;
    let prior = [before.rou.minor, -before.liability.minor];
    let pair = lease.deferred_tax_pair(rate, prior);
    let key = lease.key();
    for (i, (kind, nature, id, amount, signed)) in [
        (
            "LEASE_ROU",
            BalanceNature::Asset,
            key.asset.asset_id.as_prefixed(),
            after.rou,
            after.rou.minor,
        ),
        (
            "LEASE_LIABILITY",
            BalanceNature::Liability,
            &key.contract_id,
            after.liability,
            -after.liability.minor,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let leg = &pair[i];
        assert_eq!(leg.object_kind, kind);
        assert_eq!(&leg.object_ulid, id);
        assert_eq!(leg.balance_nature, nature);
        assert_eq!(leg.pbu18_category, "LEASE");
        assert_eq!(leg.pbu18_origin, Pbu18Origin::Pnl99);
        assert_eq!(leg.rate, rate);
        assert_eq!(leg.opening_td_minor, prior[i]);
        assert_eq!(
            (leg.carrying_bu_minor, leg.carrying_nu_minor),
            (amount.minor, 0)
        );
        assert_eq!(
            leg.balance_nature
                .signed_td(leg.carrying_bu_minor, leg.carrying_nu_minor),
            Some(signed)
        );
    }
    Ok(())
}

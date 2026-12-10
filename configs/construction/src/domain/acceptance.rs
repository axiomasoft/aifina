//! Stage acceptance acts, disputed remainder isolation, proportional tax WIP release,
//! VAT rate transition delta, and general-contractor fee netting guard.

use aifina_core::{
    CurrencyCode, Money, MoneyAllocation, ProblemDetails, RationalRate, RoundingMode,
    apply_rational_rate,
};

use super::{AcceptanceKind, bad, err, me, money, same_cur};

/// Canonical RFC 9457 error code when an act attempts to net a general-contractor fee.
pub const ERR_NETTING_GEN_FEE_PROHIBITED: &str = "aifina.construction.netting_gen_fee_prohibited";

/// Computes guarantee retainage from accepted gross works using an explicit rate and rounding mode.
pub fn compute_retainage(
    gross: Money,
    rate: RationalRate,
    rnd: RoundingMode,
) -> Result<Money, ProblemDetails> {
    if gross.minor < 0 || rate.num() < 0 || rate.num() > rate.den() {
        return Err(bad("invalid retainage"));
    }
    money(
        apply_rational_rate(gross.minor, rate, rnd).map_err(me)?,
        gross.currency,
    )
}

/// Prior unbilled revenue and deferred VAT carried into stage acceptance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriorUnbilled {
    /// Prior gross unbilled asset.
    pub asset: Money,
    /// Prior net unbilled revenue.
    pub net: Money,
    /// Prior deferred VAT.
    pub deferred_vat: Money,
}

impl PriorUnbilled {
    /// All-zero prior unbilled balances in `cur`.
    #[must_use]
    pub const fn zero(cur: CurrencyCode) -> Self {
        let z = Money::zero(cur);
        Self {
            asset: z,
            net: z,
            deferred_vat: z,
        }
    }
}

/// Inputs for planning stage act acceptance and closing prior unbilled balances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceInput {
    /// Legal signing mode.
    pub kind: AcceptanceKind,
    /// Claimed and accepted net work volumes `(claimed_net, accepted_net)`.
    pub claimed_and_accepted: (Money, Money),
    /// Output VAT rate and explicit rounding mode from statutory pack.
    pub vat: (RationalRate, RoundingMode),
    /// Withheld guarantee retainage and attempted netted gen-contractor fee (must be `0`).
    pub retainage_and_gen_fee: (Money, Money),
    /// Prior unbilled asset and deferred VAT balances.
    pub prior: PriorUnbilled,
    /// Tax-book WIP balance and remaining unaccepted contract net `(tax_wip, remaining_net)`.
    pub tax_wip: (Money, Money),
}

/// Verified accounting and tax consequences of a stage acceptance act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptancePlan {
    /// Accepted net volume (100% tax base for output VAT).
    pub works_net: Money,
    /// Disputed net remainder isolated off-balance with zero VAT.
    pub disputed_net: Money,
    /// Full output VAT on `100%` of `works_net`.
    pub vat_full: Money,
    /// Gross accepted amount (`works_net + vat_full`).
    pub works_gross: Money,
    /// Segregated guarantee retainage and payable remainder `(retainage, payable)`.
    pub retainage_and_payable: (Money, Money),
    /// Prior unbilled closed `(closed_gross, closed_net, released_deferred_vat)`.
    pub closed_unbilled: (Money, Money, Money),
    /// Output VAT on newly billed net and signed `VAT_RATE_TRANSITION` delta.
    pub newly_vat_and_transition: (Money, Money),
    /// Gross revenue delta above closed unbilled asset.
    pub revenue_gross_delta: Money,
    /// Proportional tax WIP split `(released_tax_wip, remaining_tax_wip)`.
    pub tax_wip_split: (Money, Money),
}

fn split(total: Money, a: i64, b: i64) -> Result<(Money, Money), ProblemDetails> {
    if total.minor == 0 || a == 0 {
        return Ok((Money::zero(total.currency), total));
    }
    if b == 0 {
        return Ok((total, Money::zero(total.currency)));
    }
    let m = MoneyAllocation::allocate_keyed(total, &[("a", i128::from(a)), ("b", i128::from(b))])
        .map_err(|e| bad(e.to_string()))?;
    Ok((m["a"], m["b"]))
}

/// Validates and computes stage acceptance amounts, VAT transition delta, and tax WIP release.
pub fn plan_acceptance(i: &AcceptanceInput) -> Result<AcceptancePlan, ProblemDetails> {
    let (claimed, accepted) = i.claimed_and_accepted;
    let (retainage, gen_fee) = i.retainage_and_gen_fee;
    let (wip, rem_net) = i.tax_wip;
    let (cur, p) = (claimed.currency, i.prior);
    let ms = [
        accepted,
        retainage,
        gen_fee,
        p.asset,
        p.net,
        p.deferred_vat,
        wip,
        rem_net,
    ];
    same_cur(cur, &ms)?;
    if gen_fee.minor != 0 {
        let hint = "Record 100% subcontract works, issue a counter-invoice with VAT, and offset.";
        return Err(err(
            ERR_NETTING_GEN_FEE_PROHIBITED,
            422,
            "gen-fee netting prohibited",
            Some(hint),
        ));
    }
    let invalid = claimed.minor <= 0
        || accepted.minor > claimed.minor
        || ms.iter().any(|m| m.minor < 0)
        || i.vat.0.num() < 0;
    if invalid {
        return Err(bad("invalid acceptance bounds"));
    }
    let disputed_net = claimed.checked_sub(accepted).map_err(me)?;
    let vf = apply_rational_rate(accepted.minor, i.vat.0, i.vat.1).map_err(me)?;
    let vat_full = money(vf, cur)?;
    let works_gross = accepted.checked_add(vat_full).map_err(me)?;
    if retainage.minor > works_gross.minor {
        return Err(bad("retainage > works_gross"));
    }
    let payable = works_gross.checked_sub(retainage).map_err(me)?;
    let c_net = p.net.minor.min(accepted.minor);
    let rel_vat = if p.net.minor == 0 {
        Money::zero(cur)
    } else {
        split(p.deferred_vat, c_net, p.net.minor - c_net)?.0
    };
    let c_gross = c_net
        .checked_add(rel_vat.minor)
        .ok_or_else(|| bad("overflow"))?
        .min(p.asset.minor);
    let new_vat = apply_rational_rate(accepted.minor - c_net, i.vat.0, i.vat.1).map_err(me)?;
    let tax_wip_split = if wip.minor == 0 || accepted.minor == 0 {
        (Money::zero(cur), wip)
    } else {
        let rem = rem_net.minor - accepted.minor;
        if rem < 0 {
            return Err(bad("remaining < accepted"));
        }
        split(wip, accepted.minor, rem)?
    };
    Ok(AcceptancePlan {
        works_net: accepted,
        disputed_net,
        vat_full,
        works_gross,
        retainage_and_payable: (retainage, payable),
        closed_unbilled: (money(c_gross, cur)?, money(c_net, cur)?, rel_vat),
        newly_vat_and_transition: (
            money(new_vat, cur)?,
            money(vf - rel_vat.minor - new_vat, cur)?,
        ),
        revenue_gross_delta: money(works_gross.minor - c_gross, cur)?,
        tax_wip_split,
    })
}

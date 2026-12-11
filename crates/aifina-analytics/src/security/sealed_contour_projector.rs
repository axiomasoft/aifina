//! Disclosure of a protected subtotal within one organization, group and currency.
use aifina_core::{CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails};
use std::collections::BTreeMap;

/// Handling of groups containing facts outside the visible detail scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartialPolicy {
    /// Refuse the entire group on partial visibility (`reject_on_partial`).
    RejectOnPartial,
    /// Pool concealed contributors under the disclosure threshold (`sealed_contour_partial`).
    SealedContourPartial,
}

/// A fact classified by the trusted visibility layer.
pub struct Contribution {
    /// Owning organization.
    pub org: OrgId,
    /// Distinct contributing entity, independent of the number of journal lines.
    pub contributor: PrefixedUlid,
    /// Value in the group currency.
    pub amount: Money,
    /// Whether this fact may appear as ordinary detail.
    pub visible: bool,
}

/// Only aggregate amounts leave the projector.
#[derive(Debug, Eq, PartialEq)]
pub enum Projection {
    /// Every fact is visible.
    Complete(Money),
    /// Visible amount and a protected subtotal, suppressed when the threshold fails.
    Partial {
        /// Sum of the visible facts.
        visible: Money,
        /// Disclosable pooled subtotal. No contributor count or identity is exposed.
        sealed: Option<Money>,
    },
}

fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.security.rls_violation",
        "Incomplete reporting scope",
    )
}

fn overflow() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.validation.money_scale_invalid",
        "Group total exceeds monetary bounds",
    )
}

/// Project one group. Test dominance on absolute net contributions per distinct entity.
/// Contributors with zero net weight cannot establish anonymity.
pub fn project(
    org: &OrgId,
    currency: CurrencyCode,
    policy: PartialPolicy,
    facts: &[Contribution],
) -> Result<Projection, ProblemDetails> {
    if facts
        .iter()
        .any(|f| f.org != *org || (!f.visible && policy == PartialPolicy::RejectOnPartial))
    {
        return Err(forbidden());
    }
    let money =
        |v| Money::new(i64::try_from(v).map_err(|_| overflow())?, currency).map_err(|_| overflow());
    let mut visible = 0_i128;
    let mut hidden = BTreeMap::new();
    for f in facts {
        if f.amount.currency != currency {
            return Err(ProblemDetails::from_code(
                "aifina.validation.money_scale_invalid",
                "Mixed group currencies",
            ));
        }
        let sum = if f.visible {
            &mut visible
        } else {
            hidden.entry(&f.contributor).or_insert(0_i128)
        };
        *sum = sum
            .checked_add(i128::from(f.amount.minor))
            .ok_or_else(overflow)?;
    }
    let visible = money(visible)?;
    if hidden.is_empty() {
        return Ok(Projection::Complete(visible));
    }
    let mut weights = 0_u128;
    let mut peak = 0;
    let mut net = 0_i128;
    let mut contributors = 0;
    for amount in hidden.into_values().filter(|v| *v != 0) {
        let weight = amount.unsigned_abs();
        weights = weights.checked_add(weight).ok_or_else(overflow)?;
        peak = peak.max(weight);
        net = net.checked_add(amount).ok_or_else(overflow)?;
        contributors += 1_usize;
    }
    let sealed = if contributors >= 3 && peak <= weights / 2 {
        Some(money(net)?)
    } else {
        None
    };
    Ok(Projection::Partial { visible, sealed })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn threshold_uses_distinct_contributors_and_includes_exactly_half()
    -> Result<(), Box<dyn std::error::Error>> {
        let org = OrgId::from_parts(0, 0, 1);
        let currency = CurrencyCode::EUR;
        let fact = |key, n| {
            Ok::<_, Box<dyn std::error::Error>>(Contribution {
                org: org.clone(),
                contributor: PrefixedUlid::from_parts("pty", 0, 0, key)?,
                amount: Money::new(n, currency)?,
                visible: false,
            })
        };
        let mut facts = vec![fact(1, 2)?, fact(2, 1)?, fact(2, 1)?];
        let partial = |facts: &[Contribution]| {
            project(&org, currency, PartialPolicy::SealedContourPartial, facts)
        };
        assert_eq!(
            project(&org, currency, PartialPolicy::RejectOnPartial, &facts)
                .err()
                .map(|p| p.status),
            Some(403)
        );
        let result = |sealed| Projection::Partial {
            visible: Money::zero(currency),
            sealed,
        };
        assert_eq!(partial(&facts).map_err(|p| p.detail)?, result(None));
        facts.push(fact(3, 4)?);
        assert_eq!(
            partial(&facts).map_err(|p| p.detail)?,
            result(Some(Money::new(8, currency)?))
        );
        facts.push(fact(3, 1)?);
        assert_eq!(partial(&facts).map_err(|p| p.detail)?, result(None));
        Ok(())
    }
}

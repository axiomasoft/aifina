//! RU holding VGO coordinator wiring `RuHoldingPolicy` into `aifina-config-holding`.

use crate::domain::{
    EliminationTarget, TaxCreditMode,
    elimination_engine::{EliminationItem, EliminationSnapshot, HoldingEliminationEngine},
    mirror_and_icmr::{IcmrMatchOutcome, IcmrPairInput, IcmrReconciliationMatcher},
    urp_shadow::ShadowLotState,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, RationalRate,
    apply_rational_rate,
};
use aifina_sdk::aifina_sdk_documents::model::Amounts;

use crate::policy::{RuHoldingPolicy, bad_pack};

/// Outcome of running an RU intercompany trade & URP consolidation step into `MGMT_ELIM`.
#[derive(Debug, Clone)]
pub struct RuHoldingEliminationResult {
    /// ICMR pair classification outcome.
    pub icmr: IcmrMatchOutcome,
    /// Remaining buyer inventory shadow state.
    pub remaining_shadow: ShadowLotState,
    /// Balanced `MGMT_ELIM` elimination snapshot.
    pub snapshot: EliminationSnapshot,
}

/// Pure RU coordinator assembling ICMR, shadow URP, and `MGMT_ELIM` snapshots from `.atcp` policy.
pub struct RuHoldingCoordinator<'a> {
    policy: &'a RuHoldingPolicy,
}

impl<'a> RuHoldingCoordinator<'a> {
    /// Creates a coordinator backed by a verified [`RuHoldingPolicy`].
    #[must_use]
    pub const fn new(policy: &'a RuHoldingPolicy) -> Self {
        Self { policy }
    }

    /// Computes OSNO output VAT using the pack's rational rate and explicit rounding mode.
    pub fn osno_output_vat(&self, net: Money) -> Result<Money, ProblemDetails> {
        let minor = apply_rational_rate(
            net.minor,
            self.policy.osno_vat_rate,
            self.policy.tax_rounding,
        )
        .map_err(bad_pack)?;
        Money::new(minor, net.currency).map_err(bad_pack)
    }

    /// Returns the buyer [`TaxCreditMode`] for art. 170 p. 4 proportional VAT deduction.
    #[must_use]
    pub const fn art170_partial_mode(&self, rate: Option<RationalRate>) -> TaxCreditMode {
        TaxCreditMode::PartialProportional(
            match rate {
                Some(r) => r,
                None => self.policy.art170_p4_default_deductible,
            },
            self.policy.tax_rounding,
        )
    }

    /// Executes ICMR matching and builds a balanced `MGMT_ELIM` snapshot for an RU / cross-border pair.
    #[expect(
        clippy::too_many_arguments,
        reason = "Pure RU holding elimination coordinator"
    )]
    pub fn eliminate_inventory_vgo(
        &self,
        target: &EliminationTarget,
        snapshot_id: PrefixedUlid,
        closing_date: BusinessDate,
        orgs: (OrgId, OrgId),
        seller: Amounts,
        buyer_vat: (Money, Money, TaxCreditMode),
        remaining_shadow: ShadowLotState,
        released_vat_cap_minor: i64,
        cta: Option<(i64, RationalRate, RationalRate)>,
    ) -> Result<RuHoldingEliminationResult, ProblemDetails> {
        let (cur, zero) = (seller.net.currency, Money::zero(seller.net.currency));
        let icmr = IcmrReconciliationMatcher::match_pair(&IcmrPairInput {
            seller_org_id: orgs.0,
            buyer_org_id: orgs.1,
            closing_date,
            seller,
            buyer: (seller.net, buyer_vat.0, buyer_vat.1),
            buyer_tax_mode: buyer_vat.2,
            transit: None,
            fx_cutoff_diff: None,
        })?;
        IcmrReconciliationMatcher::enforce_hard_close(std::slice::from_ref(&icmr))?;

        let m = |v| Money::new(v, cur).map_err(bad_pack);
        let mut items = vec![
            EliminationItem::Turnover(
                seller.net,
                zero,
                zero,
                m(remaining_shadow.vat_cap_rem_minor)?,
                m(released_vat_cap_minor)?,
                remaining_shadow.custody,
                None,
            ),
            EliminationItem::InventoryUrp(
                m(remaining_shadow.urp_rem_minor)?,
                remaining_shadow.custody,
                zero,
            ),
        ];
        if let Some((fx, hist, close)) = cta {
            items.push(EliminationItem::Translation(
                fx,
                hist,
                close,
                self.policy.ias21_cta_rounding,
            ));
        }
        let snapshot = HoldingEliminationEngine::build_snapshot(
            target,
            &self.policy.accounts,
            snapshot_id,
            None,
            closing_date,
            CurrencyCode::RUB,
            &items,
        )?;
        Ok(RuHoldingEliminationResult {
            icmr,
            remaining_shadow,
            snapshot,
        })
    }
}

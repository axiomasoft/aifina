//! Shadow FIFO lot group-cost (`I-GRP-SHADOW`), NRV (`I-GRP-CARRY`), and FA URP over `aifina-stock`/`aifina-assets`.

use aifina_core::{
    CurrencyCode, DocumentId, Money, MoneyAllocation, OrgId, ProblemDetails, QtyMicro,
    RoundingMode, StockId, canonicalize_jcs_string, div_rounded,
};
use aifina_sdk::aifina_sdk_accounting::assets::model::{AssetRevision, DepreciationMethod};
use aifina_stock::{Consumption, Custody, Lineage, Lot};
use serde::{Deserialize, Serialize};

use super::{TransferDirection, bad_input};

/// One hop inside the canonical RFC 8785 JCS provenance chain (`origin_ic_chain_jcs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IcChainHop {
    /// Selling entity.
    pub from_org_id: OrgId,
    /// Buying entity.
    pub to_org_id: OrgId,
    /// Intercompany primary document ID.
    pub doc_id: DocumentId,
    /// Downstream or upstream direction.
    pub direction: TransferDirection,
    /// Seller ownership in basis points (`0..=10000`).
    pub seller_ownership_bps: u16,
    /// Internal margin on this hop.
    pub internal_margin_minor: i64,
}

/// Shadow group-cost decomposition of one operational [`Lot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowLotState {
    /// Operational lot ID.
    pub lot_id: StockId,
    /// Physical custody (`Own` or `InTransitAgent`).
    pub custody: Custody,
    /// Lot currency.
    pub currency: CurrencyCode,
    /// Remaining quantity in micro units.
    pub remaining_qty: QtyMicro,
    /// Remaining local carrying cost.
    pub remaining_cost_minor: i64,
    /// Remaining external group historical cost.
    pub c_ext_rem_minor: i64,
    /// Remaining capitalized non-recoverable tax.
    pub vat_cap_rem_minor: i64,
    /// Remaining intercompany unrealized profit.
    pub urp_rem_minor: i64,
    /// Canonical RFC 8785 JCS provenance chain (`Vec<IcChainHop>`).
    pub origin_ic_chain_jcs: String,
}

impl ShadowLotState {
    /// Validates `I-GRP-SHADOW` (`c_ext + vat_cap + urp == remaining_cost`) and non-negativity.
    pub fn validate_invariant(&self) -> Result<(), ProblemDetails> {
        let sum = self
            .c_ext_rem_minor
            .checked_add(self.vat_cap_rem_minor)
            .and_then(|v| v.checked_add(self.urp_rem_minor))
            .ok_or_else(|| bad_input("overflow"))?;
        let neg = [
            self.remaining_qty.raw(),
            self.remaining_cost_minor,
            self.c_ext_rem_minor,
            self.vat_cap_rem_minor,
            self.urp_rem_minor,
        ]
        .iter()
        .any(|&v| v < 0);
        if neg || sum != self.remaining_cost_minor {
            return Err(bad_input("I-GRP-SHADOW violated"));
        }
        Ok(())
    }

    /// Initializes a shadow state from an external acquisition [`Lot`].
    pub fn from_external_lot(lot: &Lot) -> Result<Self, ProblemDetails> {
        let jcs = canonicalize_jcs_string(&Vec::<IcChainHop>::new())
            .map_err(|e| bad_input(e.to_string()))?;
        let s = Self {
            lot_id: lot.id.clone(),
            custody: lot.pool.position.custody,
            currency: lot.pool.currency,
            remaining_qty: lot.balance.qty,
            remaining_cost_minor: lot.balance.cost.minor,
            c_ext_rem_minor: lot.balance.cost.minor,
            vat_cap_rem_minor: 0,
            urp_rem_minor: 0,
            origin_ic_chain_jcs: jcs,
        };
        s.validate_invariant()?;
        Ok(s)
    }

    fn release_qty(&mut self, take: QtyMicro) -> Result<(i64, i64, i64), ProblemDetails> {
        if take.raw() <= 0 || take.raw() > self.remaining_qty.raw() {
            return Err(bad_input("release qty out of range"));
        }
        let (c_ext, vat_cap, urp) = if take.raw() == self.remaining_qty.raw() {
            (
                self.c_ext_rem_minor,
                self.vat_cap_rem_minor,
                self.urp_rem_minor,
            )
        } else {
            let (tw, kw) = (
                i128::from(take.raw()),
                i128::from(self.remaining_qty.raw() - take.raw()),
            );
            let split = |amt: i64| -> Result<i64, ProblemDetails> {
                if amt == 0 {
                    return Ok(0);
                }
                let m = Money::new(amt, self.currency).map_err(|e| bad_input(e.to_string()))?;
                let a = MoneyAllocation::allocate_keyed(m, &[("kept", kw), ("released", tw)])
                    .map_err(|e| bad_input(e.to_string()))?;
                Ok(a.get("released").map_or(0, |v| v.minor))
            };
            (
                split(self.c_ext_rem_minor)?,
                split(self.vat_cap_rem_minor)?,
                split(self.urp_rem_minor)?,
            )
        };
        self.remaining_qty = QtyMicro(self.remaining_qty.raw() - take.raw());
        self.c_ext_rem_minor -= c_ext;
        self.vat_cap_rem_minor -= vat_cap;
        self.urp_rem_minor -= urp;
        self.remaining_cost_minor -= c_ext + vat_cap + urp;
        self.validate_invariant()?;
        Ok((c_ext, vat_cap, urp))
    }

    /// Propagates shadow cost across an intercompany transfer or custody move via [`Lineage`].
    pub fn transfer_intercompany(
        &self,
        lineage: &Lineage,
        target: &Lot,
        hop: Option<IcChainHop>,
        added_urp: i64,
        added_vat: i64,
    ) -> Result<(Self, Self), ProblemDetails> {
        if lineage.parent.0 != self.lot_id
            || lineage.child.0 != target.id
            || lineage.qty != target.balance.qty
        {
            return Err(bad_input("lineage mismatch"));
        }
        let mut parent = self.clone();
        let (c_ext, vat_cap, urp) = parent.release_qty(lineage.qty)?;
        let mut chain: Vec<IcChainHop> = serde_json::from_str(&self.origin_ic_chain_jcs)
            .map_err(|e| bad_input(e.to_string()))?;
        if let Some(h) = hop {
            if h.seller_ownership_bps > 10_000 {
                return Err(bad_input("ownership_bps > 10000"));
            }
            chain.push(h);
        }
        let child = Self {
            lot_id: target.id.clone(),
            custody: target.pool.position.custody,
            currency: target.pool.currency,
            remaining_qty: target.balance.qty,
            remaining_cost_minor: target.balance.cost.minor,
            c_ext_rem_minor: c_ext,
            vat_cap_rem_minor: vat_cap + added_vat,
            urp_rem_minor: urp + added_urp,
            origin_ic_chain_jcs: canonicalize_jcs_string(&chain)
                .map_err(|e| bad_input(e.to_string()))?,
        };
        child.validate_invariant()?;
        Ok((parent, child))
    }

    /// Releases `(c_ext, vat_cap, urp)` on external sale [`Consumption`] with zero eternal kopecks.
    pub fn consume_external(&mut self, c: &Consumption) -> Result<(i64, i64, i64), ProblemDetails> {
        if c.lot != self.lot_id {
            return Err(bad_input("consumption lot mismatch"));
        }
        self.release_qty(c.released.qty)
    }

    /// Reconciles local impairment against external cost, returning `(excess_reversal, group_carrying)` (`I-GRP-CARRY`).
    pub fn reconcile_nrv(&self, nrv_rem_minor: i64) -> Result<(i64, i64), ProblemDetails> {
        if nrv_rem_minor < 0 {
            return Err(bad_input("nrv_rem_minor < 0"));
        }
        let local = (self.remaining_cost_minor - nrv_rem_minor).max(0);
        let group = (self.c_ext_rem_minor - nrv_rem_minor).max(0);
        Ok((local - group, self.c_ext_rem_minor - group))
    }
}

/// Intercompany fixed-asset URP schedule over [`AssetRevision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetIcTransfer {
    /// Buyer asset revision.
    pub buyer_revision: AssetRevision,
    /// Cumulative excess depreciation reversed.
    pub amortized_gain_minor: i64,
    /// Remaining unamortized internal gain.
    pub remaining_gain_minor: i64,
}

impl FixedAssetIcTransfer {
    /// Creates a validated intercompany fixed-asset URP tracker.
    pub fn new(
        seller: &OrgId,
        buyer_revision: AssetRevision,
        gain: i64,
    ) -> Result<Self, ProblemDetails> {
        if *seller == buyer_revision.key.org_id || gain < 0 || buyer_revision.estimate.months == 0 {
            return Err(bad_input("invalid FA intercompany transfer"));
        }
        Ok(Self {
            buyer_revision,
            amortized_gain_minor: 0,
            remaining_gain_minor: gain,
        })
    }

    /// Reverses one month of excess depreciation, clearing any remainder on the final month.
    pub fn post_monthly_excess_depreciation(
        &mut self,
        month: u32,
        rounding: RoundingMode,
    ) -> Result<i64, ProblemDetails> {
        if self.buyer_revision.estimate.method != DepreciationMethod::Linear {
            return Err(bad_input("only Linear supported"));
        }
        let total = self.buyer_revision.estimate.months;
        if month == 0 || month > total {
            return Ok(0);
        }
        let rev = if month == total {
            self.remaining_gain_minor
        } else {
            let rem = i128::from(total - month + 1);
            let s = div_rounded(i128::from(self.remaining_gain_minor), rem, rounding)
                .map_err(|e| bad_input(e.to_string()))?;
            i64::try_from(s)
                .map_err(|_| bad_input("overflow"))?
                .min(self.remaining_gain_minor)
        };
        self.amortized_gain_minor += rev;
        self.remaining_gain_minor -= rev;
        Ok(rev)
    }
}

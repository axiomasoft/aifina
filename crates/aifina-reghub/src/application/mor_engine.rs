//! Merchant of Record billing engine: per-`vendor_inn` 0%/15% cumulative zero-drift commission,
//! agency-only VAT, LIFO `reghub_fee_layer` unwind, cross-quarter `AgentFeeCorrection` (`5.02`),
//! 14-day holdbacks, and signed negative clawback settlement.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, Money, OrgId, PrefixedUlid, RationalRate, RoundingMode, apply_rational_rate,
};

use crate::domain::mor_billing::{
    AgencyFiscalTags, AgentFeeCorrection, CumulativeFeePlanner, FeeLayerRecord, HoldbackStatus,
    MoRBillingError, MoRPolicyConfig, PayoutHoldbackRecord, VendorSettlementBalance,
    VendorTaxProfile, add, fiscal_quarter_of, sub,
};
use crate::ports::{RegHubStoreError, TaxCommissionPort};

/// Production [`TaxCommissionPort`] computing VAT strictly on agency commission via `aifina_core`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RationalTaxCommissionAdapter;

impl TaxCommissionPort for RationalTaxCommissionAdapter {
    fn compute_commission_vat(
        &self,
        commission: Money,
        rate: RationalRate,
        rounding: RoundingMode,
    ) -> Result<Money, RegHubStoreError> {
        let vat = apply_rational_rate(commission.minor, rate, rounding)
            .map_err(|e| RegHubStoreError::ConstraintViolation(e.to_string()))?;
        Money::new(vat, commission.currency)
            .map_err(|e| RegHubStoreError::ConstraintViolation(e.to_string()))
    }
}

/// Incoming settled order request for MoR billing.
#[derive(Debug, Clone)]
pub struct MoROrderRequest {
    /// Order ULID.
    pub order_id: PrefixedUlid,
    /// Account organization ULID (threshold pools strictly by `vendor_inn`).
    pub org_id: OrgId,
    /// Vendor ULID.
    pub vendor_id: PrefixedUlid,
    /// Unique vendor tax identifier.
    pub vendor_inn: String,
    /// Agency fee UPD ULID.
    pub agent_upd_id: PrefixedUlid,
    /// Gross order amount.
    pub gross: Money,
    /// Settlement business date.
    pub order_date: BusinessDate,
    /// Optional receipt UUID bound to `order_id`.
    pub receipt_uuid: Option<String>,
}

/// Immutable posted order record per quarter (`0` mutations on cross-quarter refund).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledOrderEntry {
    /// Order ULID.
    pub order_id: PrefixedUlid,
    /// `(gross_minor, fee_minor, vat_minor)`.
    pub amounts: (i64, i64, i64),
}

/// Output of [`RegHubMoRBillingEngine::record_sale`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoROrderSettlement {
    /// Order ULID.
    pub order_id: PrefixedUlid,
    /// Agency commission delta.
    pub fee: Money,
    /// VAT strictly on `fee`.
    pub commission_vat: Money,
    /// Reserved 14-day holdback.
    pub holdback: Money,
    /// Net vendor payout after fee, holdback, and debt auto-offset.
    pub net_payout: Money,
    /// Preserved agency fiscal tags.
    pub agency_tags: AgencyFiscalTags,
}

/// Refund request unwinding fee layers in LIFO order.
#[derive(Debug, Clone)]
pub struct MoRRefundRequest {
    /// Refund ULID.
    pub refund_id: PrefixedUlid,
    /// Optional order ULID whose holdback absorbs first.
    pub order_id: Option<PrefixedUlid>,
    /// Vendor tax identifier.
    pub vendor_inn: String,
    /// Gross refund amount.
    pub refund_gross: Money,
    /// Refund business date (`economic_date` on cross-quarter corrections).
    pub refund_date: BusinessDate,
}

/// Output of [`RegHubMoRBillingEngine::record_refund`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoRRefundOutcome {
    /// Total `(fee_unwound_minor, vat_unwound_minor)`.
    pub unwound_totals: (i64, i64),
    /// Ordered `(layer_seq, unwound_delta)` pairs in LIFO (`layer_seq DESC`) order.
    pub unwound_layers: Vec<(i64, i64)>,
    /// Cross-quarter `AgentFeeCorrection` documents (`5.02`, op `18`).
    pub corrections: Vec<AgentFeeCorrection>,
    /// `(holdback_absorbed, clawback, settlement_balance_after)`.
    pub clawback: (i64, i64, i64),
}

/// Stateful Merchant of Record billing engine (`INV-MOR-FEE`, `INV-MOR-UKD`).
pub struct RegHubMoRBillingEngine {
    policy: MoRPolicyConfig,
    profiles: BTreeMap<String, VendorTaxProfile>,
    layers: BTreeMap<String, Vec<FeeLayerRecord>>,
    settlements: BTreeMap<String, VendorSettlementBalance>,
    holdbacks: BTreeMap<PrefixedUlid, PayoutHoldbackRecord>,
    quarter_ledgers: BTreeMap<String, Vec<SettledOrderEntry>>,
    closed_quarters: BTreeSet<String>,
    next_seq: (i64, u64),
}

impl RegHubMoRBillingEngine {
    /// Creates an engine configured by `policy`.
    #[must_use]
    pub fn new(policy: MoRPolicyConfig) -> Self {
        Self {
            policy,
            profiles: BTreeMap::new(),
            layers: BTreeMap::new(),
            settlements: BTreeMap::new(),
            holdbacks: BTreeMap::new(),
            quarter_ledgers: BTreeMap::new(),
            closed_quarters: BTreeSet::new(),
            next_seq: (1, 1),
        }
    }

    /// Seals a fiscal quarter so refunds emit cross-quarter corrections.
    pub fn close_quarter(&mut self, quarter: impl Into<String>) {
        self.closed_quarters.insert(quarter.into());
    }

    /// Returns immutable settled order entries recorded in `quarter`.
    #[must_use]
    pub fn quarter_ledger(&self, quarter: &str) -> &[SettledOrderEntry] {
        self.quarter_ledgers.get(quarter).map_or(&[], Vec::as_slice)
    }

    /// Returns the vendor tax profile for `vendor_inn`.
    #[must_use]
    pub fn profile(&self, vendor_inn: &str) -> Option<&VendorTaxProfile> {
        self.profiles.get(vendor_inn)
    }

    /// Returns mutable settlement balance for overdue accrual or direct payout offset.
    pub fn settlement_balance_mut(&mut self, inn: &str) -> Option<&mut VendorSettlementBalance> {
        self.settlements.get_mut(inn)
    }

    /// Releases all `Held` holdbacks whose `release_on <= as_of`.
    pub fn release_mature_holdbacks(&mut self, as_of: BusinessDate) -> Vec<PrefixedUlid> {
        self.holdbacks
            .iter_mut()
            .filter_map(|(oid, hb)| {
                (hb.status == HoldbackStatus::Held && as_of >= hb.release_on).then(|| {
                    hb.status = HoldbackStatus::Released;
                    oid.clone()
                })
            })
            .collect()
    }

    fn vat_on(&self, minor: i64, tax: &dyn TaxCommissionPort) -> Result<Money, MoRBillingError> {
        let m = Money::new(minor, self.policy.currency)?;
        Ok(tax.compute_commission_vat(
            m,
            self.policy.commission_vat.0,
            self.policy.commission_vat.1,
        )?)
    }

    /// Settles one order under `vendor_inn` cumulative threshold and agency-only VAT.
    pub fn record_sale(
        &mut self,
        req: MoROrderRequest,
        tax: &dyn TaxCommissionPort,
    ) -> Result<MoROrderSettlement, MoRBillingError> {
        let _org = &req.org_id;
        if req.vendor_inn.trim().is_empty() {
            return Err(MoRBillingError::InvalidInput("empty vendor_inn".into()));
        }
        if req.gross.currency != self.policy.currency {
            return Err(MoRBillingError::CurrencyMismatch(
                self.policy.currency,
                req.gross.currency,
            ));
        }
        let (prev_ytd, prev_cum) = self
            .profiles
            .get(&req.vendor_inn)
            .map_or((0, 0), |p| (p.ytd_gross_minor, p.fee_charged_cum_minor));
        let (ytd, cum, fee_d) =
            CumulativeFeePlanner::step(prev_ytd, prev_cum, req.gross.minor, false, &self.policy)?;
        let (fee, vat) = (
            Money::new(fee_d, self.policy.currency)?,
            self.vat_on(fee_d, tax)?,
        );
        let net_pre = sub(req.gross.minor, fee_d)?;
        let hb_m = apply_rational_rate(
            req.gross.minor,
            self.policy.holdback.0,
            self.policy.holdback.1,
        )?
        .min(net_pre);
        let settle =
            self.settlements
                .entry(req.vendor_inn.clone())
                .or_insert(VendorSettlementBalance {
                    balance_minor: 0,
                    doubtful_debt_minor: 0,
                    negative_since: None,
                });
        let (_, net_pay, _) = settle.apply_payout_with_auto_offset(sub(net_pre, hb_m)?)?;
        let prof = self
            .profiles
            .entry(req.vendor_inn.clone())
            .or_insert_with(|| VendorTaxProfile {
                vendor_id: req.vendor_id.clone(),
                vendor_inn: req.vendor_inn.clone(),
                ytd_gross_minor: 0,
                fee_charged_cum_minor: 0,
            });
        (prof.ytd_gross_minor, prof.fee_charged_cum_minor) = (ytd, cum);
        let qtr = fiscal_quarter_of(req.order_date);
        if fee_d > 0 {
            let seq = self.next_seq.0;
            self.next_seq.0 += 1;
            self.layers
                .entry(req.vendor_inn.clone())
                .or_default()
                .push(FeeLayerRecord {
                    ids: (req.order_id.clone(), req.agent_upd_id),
                    layer_seq: seq,
                    amounts: (fee_d, vat.minor, 0),
                    fiscal_quarter: qtr.clone(),
                });
        }
        self.holdbacks.insert(
            req.order_id.clone(),
            PayoutHoldbackRecord {
                order_id: req.order_id.clone(),
                holdback_minor: hb_m,
                release_on: req.order_date.checked_add_days(self.policy.holdback.2)?,
                receipt_uuid: req.receipt_uuid,
                refund_link_id: None,
                status: HoldbackStatus::Held,
            },
        );
        self.quarter_ledgers
            .entry(qtr)
            .or_default()
            .push(SettledOrderEntry {
                order_id: req.order_id.clone(),
                amounts: (req.gross.minor, fee_d, vat.minor),
            });
        Ok(MoROrderSettlement {
            order_id: req.order_id,
            fee,
            commission_vat: vat,
            holdback: Money::new(hb_m, self.policy.currency)?,
            net_payout: Money::new(net_pay, self.policy.currency)?,
            agency_tags: self.policy.agency_tags.clone(),
        })
    }

    /// Refunds an order: unwinds 15% tranche first (`layer_seq DESC` LIFO), emits Q2
    /// `AgentFeeCorrection` (`5.02`, op `18`) without mutating Q1, and applies clawback.
    pub fn record_refund(
        &mut self,
        req: MoRRefundRequest,
        tax: &dyn TaxCommissionPort,
    ) -> Result<MoRRefundOutcome, MoRBillingError> {
        if req.refund_gross.currency != self.policy.currency {
            return Err(MoRBillingError::CurrencyMismatch(
                self.policy.currency,
                req.refund_gross.currency,
            ));
        }
        let prof = self
            .profiles
            .get_mut(&req.vendor_inn)
            .ok_or_else(|| MoRBillingError::UnknownVendor(req.vendor_inn.clone()))?;
        let (ytd, cum, fee_u) = CumulativeFeePlanner::step(
            prof.ytd_gross_minor,
            prof.fee_charged_cum_minor,
            req.refund_gross.minor,
            true,
            &self.policy,
        )?;
        (prof.ytd_gross_minor, prof.fee_charged_cum_minor) = (ytd, cum);
        let ref_qtr = fiscal_quarter_of(req.refund_date);
        let (mut rem, mut vat_tot) = (fee_u, 0i64);
        let (mut unwound_layers, mut corrections) = (Vec::new(), Vec::new());
        let (closed, meta, cur, vrate) = (
            &self.closed_quarters,
            &self.policy.correction_meta,
            self.policy.currency,
            self.policy.commission_vat,
        );
        if let Some(v_layers) = self.layers.get_mut(&req.vendor_inn) {
            v_layers.sort_by_key(|a| std::cmp::Reverse(a.layer_seq));
            for l in v_layers.iter_mut().filter(|l| l.remaining_fee_minor() > 0) {
                if rem == 0 {
                    break;
                }
                let d = rem.min(l.remaining_fee_minor());
                let vd = tax
                    .compute_commission_vat(Money::new(d, cur)?, vrate.0, vrate.1)?
                    .minor
                    .min(l.amounts.1);
                l.amounts.2 = add(l.amounts.2, d)?;
                rem -= d;
                vat_tot = add(vat_tot, vd)?;
                unwound_layers.push((l.layer_seq, d));
                if l.fiscal_quarter != ref_qtr || closed.contains(&l.fiscal_quarter) {
                    let seq = self.next_seq.1;
                    self.next_seq.1 += 1;
                    let cid = PrefixedUlid::from_parts("doc", 1_700_000_000_000, 0, seq).map_err(
                        |e| MoRBillingError::Store(RegHubStoreError::Backend(e.to_string())),
                    )?;
                    corrections.push(AgentFeeCorrection {
                        ids: (cid, l.ids.1.clone()),
                        layer_seq: l.layer_seq,
                        quarters: (l.fiscal_quarter.clone(), ref_qtr.clone()),
                        economic_date: req.refund_date,
                        meta: meta.clone(),
                        reductions: (d, vd),
                    });
                }
            }
        }
        let owed = sub(req.refund_gross.minor, fee_u)?;
        let mut hb_abs = 0i64;
        if let Some(ref oid) = req.order_id
            && let Some(hb) = self.holdbacks.get_mut(oid)
            && hb.status == HoldbackStatus::Held
        {
            hb_abs = hb.holdback_minor.min(owed);
            hb.refund_link_id = Some(req.refund_id);
            hb.status = HoldbackStatus::ClawedBack;
        }
        let claw = sub(owed, hb_abs)?;
        let settle = self
            .settlements
            .get_mut(&req.vendor_inn)
            .ok_or_else(|| MoRBillingError::UnknownVendor(req.vendor_inn.clone()))?;
        settle.apply_clawback(claw, req.refund_date)?;
        Ok(MoRRefundOutcome {
            unwound_totals: (fee_u, vat_tot),
            unwound_layers,
            corrections,
            clawback: (hb_abs, claw, settle.balance_minor),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, div_rounded};

    pub(crate) fn default_policy() -> Result<MoRPolicyConfig, Box<dyn std::error::Error>> {
        Ok(MoRPolicyConfig {
            currency: CurrencyCode::RUB,
            free_threshold_minor: 100_000_000,
            excess_fee: (RationalRate::new(1500, 10_000)?, RoundingMode::HalfUp),
            commission_vat: (RationalRate::new(20, 100)?, RoundingMode::HalfUp),
            holdback: (RationalRate::new(10, 100)?, RoundingMode::HalfUp, 14),
            doubtful_debt_sla_days: 30,
            agency_tags: AgencyFiscalTags("1222".into(), "1224".into(), "1226".into()),
            correction_meta: ("5.02".into(), "18".into()),
        })
    }

    pub(crate) fn order(
        id: u64,
        org: u64,
        vendor: u64,
        inn: &str,
        minor: i64,
        date: BusinessDate,
    ) -> Result<MoROrderRequest, Box<dyn std::error::Error>> {
        Ok(MoROrderRequest {
            order_id: PrefixedUlid::from_parts("doc", 1, 0, id)?,
            org_id: OrgId::from_parts(1, 0, org),
            vendor_id: PrefixedUlid::from_parts("pty", 1, 0, vendor)?,
            vendor_inn: inn.into(),
            agent_upd_id: PrefixedUlid::from_parts("doc", 2, 0, id)?,
            gross: Money::new(minor, CurrencyCode::RUB)?,
            order_date: date,
            receipt_uuid: None,
        })
    }

    #[test]
    fn mor_1m_threshold_10k_zero_drift_and_agency_vat() -> Result<(), Box<dyn std::error::Error>> {
        let (tax, d1) = (
            RationalTaxCommissionAdapter,
            BusinessDate::new(2026, 2, 10)?,
        );
        let mut eng = RegHubMoRBillingEngine::new(default_policy()?);
        let s1 = eng.record_sale(order(1, 1, 1, "7701234567", 60_000_000, d1)?, &tax)?;
        let s2 = eng.record_sale(order(2, 2, 2, "7701234567", 60_000_000, d1)?, &tax)?;
        assert_eq!(
            (
                s1.fee.minor,
                s1.commission_vat.minor,
                s2.fee.minor,
                s2.commission_vat.minor
            ),
            (0, 0, 3_000_000, 600_000)
        );
        assert_eq!(
            s2.agency_tags,
            AgencyFiscalTags("1222".into(), "1224".into(), "1226".into())
        );
        eng.record_sale(order(10, 3, 3, "7709998887", 100_000_000, d1)?, &tax)?;
        let mut sum_fee = 0i64;
        for i in 1..=10_000u64 {
            sum_fee += eng
                .record_sale(order(100 + i, 3, 3, "7709998887", 1_003, d1)?, &tax)?
                .fee
                .minor;
        }
        let exp = i64::try_from(div_rounded(
            i128::from(10_000i64 * 1_003i64) * 1500,
            10_000,
            RoundingMode::HalfUp,
        )?)?;
        let prof = eng.profile("7709998887").ok_or("missing profile")?;
        assert_eq!((prof.fee_charged_cum_minor, sum_fee), (exp, exp));
        Ok(())
    }
}

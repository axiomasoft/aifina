//! Per-order self-employed receipt holdback reconciler isolated by `(order_id, receipt_uuid, refund_link_id)`.

use aifina_core::{BusinessDate, PrefixedUlid};

use crate::domain::mor_billing::{
    HoldbackStatus, MoRBillingError, PayoutHoldbackRecord, ReceiptVerificationOutcome,
};
use crate::ports::{ReceiptStatusProbe, SelfEmployedReceiptPort};

/// Reconciles self-employed vendor holdbacks strictly per order so `AnnulledByRefund` on one
/// order never blocks holdback release on sibling orders.
#[derive(Debug, Default, Clone, Copy)]
pub struct NpdReceiptHoldbackReconciler;

impl NpdReceiptHoldbackReconciler {
    /// Reconciles one [`PayoutHoldbackRecord`] strictly via `(order_id, receipt_uuid, refund_link_id)`.
    pub fn reconcile_holdback(
        &self,
        hb: &mut PayoutHoldbackRecord,
        as_of: BusinessDate,
        port: &dyn SelfEmployedReceiptPort,
    ) -> Result<ReceiptVerificationOutcome, MoRBillingError> {
        let rcpt = hb
            .receipt_uuid
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                MoRBillingError::InvalidInput(format!("missing receipt_uuid for {}", hb.order_id))
            })?;
        let probe = port.verify_order_receipt(&hb.order_id, rcpt, hb.refund_link_id.as_ref())?;
        Ok(match probe {
            ReceiptStatusProbe::Valid => {
                if hb.status == HoldbackStatus::Held && as_of >= hb.release_on {
                    hb.status = HoldbackStatus::Released;
                }
                ReceiptVerificationOutcome::Valid
            }
            ReceiptStatusProbe::AnnulledByRefund if hb.refund_link_id.is_some() => {
                hb.status = HoldbackStatus::AnnulledByRefund;
                ReceiptVerificationOutcome::AnnulledByRefund
            }
            ReceiptStatusProbe::AnnulledByRefund | ReceiptStatusProbe::AnnulledWithoutRefund => {
                hb.status = HoldbackStatus::HoldReceiptAnnulled;
                ReceiptVerificationOutcome::HoldReceiptAnnulled
            }
            ReceiptStatusProbe::StatusLost => {
                hb.status = HoldbackStatus::HoldReceiptAnnulled;
                ReceiptVerificationOutcome::StatusLost
            }
        })
    }

    /// Reconciles a vendor batch independently per order.
    pub fn reconcile_vendor_batch(
        &self,
        holdbacks: &mut [PayoutHoldbackRecord],
        as_of: BusinessDate,
        port: &dyn SelfEmployedReceiptPort,
    ) -> Result<Vec<(PrefixedUlid, ReceiptVerificationOutcome)>, MoRBillingError> {
        holdbacks
            .iter_mut()
            .map(|hb| {
                Ok((
                    hb.order_id.clone(),
                    self.reconcile_holdback(hb, as_of, port)?,
                ))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use aifina_core::{CurrencyCode, Money, PrefixedUlid};

    use super::*;
    use crate::application::mor_engine::tests::{default_policy, order};
    use crate::application::mor_engine::{
        MoRRefundRequest, RationalTaxCommissionAdapter, RegHubMoRBillingEngine,
    };
    use crate::ports::RegHubStoreError;

    struct StubReceiptPort(
        BTreeMap<(PrefixedUlid, String), (Option<PrefixedUlid>, ReceiptStatusProbe)>,
    );

    impl SelfEmployedReceiptPort for StubReceiptPort {
        fn verify_order_receipt(
            &self,
            oid: &PrefixedUlid,
            rcpt: &str,
            ref_link: Option<&PrefixedUlid>,
        ) -> Result<ReceiptStatusProbe, RegHubStoreError> {
            let (exp, probe) = self
                .0
                .get(&(oid.clone(), rcpt.to_owned()))
                .ok_or_else(|| RegHubStoreError::NotFound(oid.to_string()))?;
            if *probe == ReceiptStatusProbe::AnnulledByRefund && exp.as_ref() != ref_link {
                return Ok(ReceiptStatusProbe::AnnulledWithoutRefund);
            }
            Ok(*probe)
        }
    }

    #[test]
    fn mor_cross_quarter_lifo_clawback_and_npd_isolation() -> Result<(), Box<dyn std::error::Error>>
    {
        let (tax, q1, q2) = (
            RationalTaxCommissionAdapter,
            BusinessDate::new(2026, 3, 1)?,
            BusinessDate::new(2026, 4, 10)?,
        );
        let mut eng = RegHubMoRBillingEngine::new(default_policy()?);
        eng.record_sale(order(1, 1, 1, "7711111111", 100_000_000, q1)?, &tax)?;
        let s1 = eng.record_sale(order(2, 1, 1, "7711111111", 10_000_000, q1)?, &tax)?;
        let s2 = eng.record_sale(order(3, 1, 1, "7711111111", 20_000_000, q1)?, &tax)?;
        assert_eq!((s1.fee.minor, s2.fee.minor), (1_500_000, 3_000_000));
        eng.close_quarter("2026-Q1");
        let q1_snap = eng.quarter_ledger("2026-Q1").to_vec();
        assert_eq!(
            eng.release_mature_holdbacks(BusinessDate::new(2026, 3, 20)?)
                .len(),
            3
        );

        let ref_out = eng.record_refund(
            MoRRefundRequest {
                refund_id: PrefixedUlid::from_parts("doc", 9, 0, 1)?,
                order_id: Some(s2.order_id.clone()),
                vendor_inn: "7711111111".into(),
                refund_gross: Money::new(25_000_000, CurrencyCode::RUB)?,
                refund_date: q2,
            },
            &tax,
        )?;
        assert_eq!(ref_out.unwound_totals.0, 3_750_000);
        assert_eq!(ref_out.unwound_layers, vec![(2, 3_000_000), (1, 750_000)]);
        assert_eq!(ref_out.corrections.len(), 2);
        for c in &ref_out.corrections {
            assert_eq!(
                (
                    c.meta.0.as_str(),
                    c.meta.1.as_str(),
                    c.economic_date,
                    c.quarters.0.as_str(),
                    c.quarters.1.as_str(),
                ),
                ("5.02", "18", q2, "2026-Q1", "2026-Q2")
            );
        }
        assert_eq!(eng.quarter_ledger("2026-Q1"), q1_snap.as_slice());

        let claw = 25_000_000 - 3_750_000;
        assert_eq!(ref_out.clawback, (0, claw, -claw));
        let bal = eng.settlement_balance_mut("7711111111").ok_or("bal")?;
        assert_eq!(
            bal.apply_payout_with_auto_offset(10_000_000)?,
            (10_000_000, 0, -(claw - 10_000_000))
        );
        assert_eq!(
            bal.accrue_doubtful_debt_if_overdue(BusinessDate::new(2026, 5, 15)?, 30)?,
            claw - 10_000_000
        );

        let (o1, o2, o3, rl) = (
            PrefixedUlid::from_parts("doc", 2, 0, 1)?,
            PrefixedUlid::from_parts("doc", 2, 0, 2)?,
            PrefixedUlid::from_parts("doc", 2, 0, 3)?,
            PrefixedUlid::from_parts("doc", 2, 0, 9)?,
        );
        let (rel, now) = (
            BusinessDate::new(2026, 4, 1)?,
            BusinessDate::new(2026, 4, 5)?,
        );
        let mk = |oid: &PrefixedUlid, rcpt: &str, r: Option<PrefixedUlid>| PayoutHoldbackRecord {
            order_id: oid.clone(),
            holdback_minor: 50_000,
            release_on: rel,
            receipt_uuid: Some(rcpt.into()),
            refund_link_id: r,
            status: HoldbackStatus::Held,
        };
        let mut batch = vec![
            mk(&o1, "r1", Some(rl.clone())),
            mk(&o2, "r2", None),
            mk(&o3, "r3", None),
        ];
        let port = StubReceiptPort(BTreeMap::from([
            (
                (o1, "r1".into()),
                (Some(rl), ReceiptStatusProbe::AnnulledByRefund),
            ),
            ((o2, "r2".into()), (None, ReceiptStatusProbe::Valid)),
            (
                (o3, "r3".into()),
                (None, ReceiptStatusProbe::AnnulledWithoutRefund),
            ),
        ]));
        let res = NpdReceiptHoldbackReconciler.reconcile_vendor_batch(&mut batch, now, &port)?;
        assert_eq!(
            (
                res[0].1,
                batch[0].status,
                res[1].1,
                batch[1].status,
                res[2].1,
                batch[2].status
            ),
            (
                ReceiptVerificationOutcome::AnnulledByRefund,
                HoldbackStatus::AnnulledByRefund,
                ReceiptVerificationOutcome::Valid,
                HoldbackStatus::Released,
                ReceiptVerificationOutcome::HoldReceiptAnnulled,
                HoldbackStatus::HoldReceiptAnnulled,
            )
        );
        Ok(())
    }
}

//! Parity verification tests for `aifina_reghub` Merchant of Record billing
//! (`RegHubMoRBillingEngine` and `NpdReceiptHoldbackReconciler`).

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, RationalRate, RoundingMode,
};
use aifina_reghub::{
    AgencyFiscalTags, HoldbackStatus, MoRBillingError, MoROrderRequest, MoRPolicyConfig,
    MoRRefundRequest, NpdReceiptHoldbackReconciler, PayoutHoldbackRecord,
    RationalTaxCommissionAdapter, ReceiptStatusProbe, ReceiptVerificationOutcome,
    RegHubMoRBillingEngine, RegHubStoreError, SelfEmployedReceiptPort,
};

fn test_policy(free_threshold_minor: i64) -> Result<MoRPolicyConfig, Box<dyn std::error::Error>> {
    Ok(MoRPolicyConfig {
        currency: CurrencyCode::RUB,
        free_threshold_minor,
        excess_fee: (RationalRate::new(1500, 10_000)?, RoundingMode::HalfUp),
        commission_vat: (RationalRate::new(20, 100)?, RoundingMode::HalfUp),
        holdback: (RationalRate::new(10, 100)?, RoundingMode::HalfUp, 14),
        doubtful_debt_sla_days: 30,
        agency_tags: AgencyFiscalTags("1222".into(), "1224".into(), "1226".into()),
        correction_meta: ("5.02".into(), "18".into()),
    })
}

fn order_req(
    id: u64,
    org: u64,
    vendor: u64,
    tax_id: &str,
    gross: Money,
    order_date: BusinessDate,
) -> Result<MoROrderRequest, Box<dyn std::error::Error>> {
    Ok(MoROrderRequest {
        order_id: PrefixedUlid::from_parts("doc", 1, 0, id)?,
        org_id: OrgId::from_parts(1, 0, org),
        vendor_id: PrefixedUlid::from_parts("pty", 1, 0, vendor)?,
        vendor_tax_id: tax_id.into(),
        agent_upd_id: PrefixedUlid::from_parts("doc", 2, 0, id)?,
        gross,
        order_date,
        receipt_uuid: None,
    })
}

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
        let (expected, probe) = self
            .0
            .get(&(oid.clone(), rcpt.to_owned()))
            .ok_or_else(|| RegHubStoreError::NotFound(oid.to_string()))?;
        if *probe == ReceiptStatusProbe::AnnulledByRefund && expected.as_ref() != ref_link {
            return Ok(ReceiptStatusProbe::AnnulledWithoutRefund);
        }
        Ok(*probe)
    }
}

#[test]
fn threshold_boundary_exact_minor_units() -> Result<(), Box<dyn std::error::Error>> {
    let threshold = 100_000_000i64;
    let tax = RationalTaxCommissionAdapter;
    let day = BusinessDate::new(2026, 2, 10)?;

    // threshold - 1 minor -> 0 fee, 0 VAT
    let mut below = RegHubMoRBillingEngine::new(test_policy(threshold)?);
    let s_below = below.record_sale(
        order_req(
            1,
            1,
            1,
            "7701000001",
            Money::new(threshold - 1, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s_below.fee.minor, 0);
    assert_eq!(s_below.commission_vat.minor, 0);

    // exact threshold -> 0 fee, 0 VAT
    let mut at = RegHubMoRBillingEngine::new(test_policy(threshold)?);
    let s_at = at.record_sale(
        order_req(
            2,
            1,
            1,
            "7701000002",
            Money::new(threshold, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s_at.fee.minor, 0);
    assert_eq!(s_at.commission_vat.minor, 0);

    // threshold + 1 minor -> excess is 1 minor; 15% of 1 = 0.15 -> 0 minor (HalfUp)
    let mut above_one = RegHubMoRBillingEngine::new(test_policy(threshold)?);
    let s_above_one = above_one.record_sale(
        order_req(
            3,
            1,
            1,
            "7701000003",
            Money::new(threshold + 1, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s_above_one.fee.minor, 0);
    assert_eq!(s_above_one.commission_vat.minor, 0);
    let prof = above_one.profile("7701000003").ok_or("missing profile")?;
    assert_eq!(prof.ytd_gross_minor, threshold + 1);

    // threshold + 4 minor -> excess is 4 minor; 15% of 4 = 0.6 -> 1 minor (HalfUp); 20% VAT of 1 = 0.2 -> 0
    let s_above_four = above_one.record_sale(
        order_req(
            4,
            1,
            1,
            "7701000003",
            Money::new(3, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s_above_four.fee.minor, 1);
    assert_eq!(s_above_four.commission_vat.minor, 0);

    // threshold + 20 minor -> cumulative excess is 20 minor; 15% of 20 = 3 minor -> delta 2 minor
    let s_above_twenty = above_one.record_sale(
        order_req(
            5,
            1,
            1,
            "7701000003",
            Money::new(16, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s_above_twenty.fee.minor, 2);
    assert_eq!(s_above_twenty.commission_vat.minor, 0);
    let prof_final = above_one.profile("7701000003").ok_or("missing profile")?;
    assert_eq!(prof_final.fee_charged_cum_minor, 3);
    Ok(())
}

#[test]
fn two_studios_one_group_cross_threshold_in_single_sale() -> Result<(), Box<dyn std::error::Error>>
{
    let threshold = 100_000_000i64;
    let tax = RationalTaxCommissionAdapter;
    let day = BusinessDate::new(2026, 2, 15)?;
    let mut eng = RegHubMoRBillingEngine::new(test_policy(threshold)?);

    // Studio A (org 1, vendor 1) sells 600_000.00 RUB under shared tax ID.
    let s1 = eng.record_sale(
        order_req(
            10,
            1,
            1,
            "7702000001",
            Money::new(60_000_000, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s1.fee.minor, 0);
    assert_eq!(s1.commission_vat.minor, 0);

    // Studio B (org 2, vendor 2) sells 600_000.00 RUB under the same tax ID,
    // crossing the 1_000_000.00 RUB group threshold in a single sale (excess = 200_000.00 RUB).
    let s2 = eng.record_sale(
        order_req(
            11,
            2,
            2,
            "7702000001",
            Money::new(60_000_000, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    assert_eq!(s2.fee.minor, 3_000_000); // 15% of 20_000_000
    assert_eq!(s2.commission_vat.minor, 600_000); // 20% of 3_000_000
    assert_eq!(s2.holdback.minor, 6_000_000); // 10% of 60_000_000
    assert_eq!(s2.net_payout.minor, 51_000_000); // 60_000_000 - 3_000_000 - 6_000_000

    let prof = eng.profile("7702000001").ok_or("missing profile")?;
    assert_eq!(prof.ytd_gross_minor, 120_000_000);
    assert_eq!(prof.fee_charged_cum_minor, 3_000_000);
    Ok(())
}

#[test]
fn cross_currency_mixing_is_rejected_without_state_mutation()
-> Result<(), Box<dyn std::error::Error>> {
    let tax = RationalTaxCommissionAdapter;
    let day = BusinessDate::new(2026, 2, 20)?;
    let mut eng = RegHubMoRBillingEngine::new(test_policy(100_000_000)?);

    let sale_err = eng
        .record_sale(
            order_req(
                20,
                1,
                1,
                "7703000001",
                Money::new(50_000_000, CurrencyCode::USD)?,
                day,
            )?,
            &tax,
        )
        .unwrap_err();
    assert_eq!(
        sale_err,
        MoRBillingError::CurrencyMismatch(CurrencyCode::RUB, CurrencyCode::USD)
    );
    assert!(eng.profile("7703000001").is_none());

    eng.record_sale(
        order_req(
            21,
            1,
            1,
            "7703000001",
            Money::new(110_000_000, CurrencyCode::RUB)?,
            day,
        )?,
        &tax,
    )?;
    let before = eng.profile("7703000001").cloned();

    let refund_err = eng
        .record_refund(
            MoRRefundRequest {
                refund_id: PrefixedUlid::from_parts("doc", 9, 0, 21)?,
                order_id: None,
                vendor_tax_id: "7703000001".into(),
                refund_gross: Money::new(10_000_000, CurrencyCode::EUR)?,
                refund_date: day,
            },
            &tax,
        )
        .unwrap_err();
    assert_eq!(
        refund_err,
        MoRBillingError::CurrencyMismatch(CurrencyCode::RUB, CurrencyCode::EUR)
    );
    assert_eq!(eng.profile("7703000001"), before.as_ref());
    Ok(())
}

#[test]
fn refunds_unwind_fee_layers_in_lifo_order_and_holdbacks_stay_isolated()
-> Result<(), Box<dyn std::error::Error>> {
    let tax = RationalTaxCommissionAdapter;
    let q1 = BusinessDate::new(2026, 3, 1)?;
    let q2 = BusinessDate::new(2026, 4, 10)?;
    let mut eng = RegHubMoRBillingEngine::new(test_policy(100_000_000)?);

    // Reach threshold, then record two excess layers (seq 1: 1_500_000, seq 2: 3_000_000).
    eng.record_sale(
        order_req(
            30,
            1,
            1,
            "7704000001",
            Money::new(100_000_000, CurrencyCode::RUB)?,
            q1,
        )?,
        &tax,
    )?;
    let s1 = eng.record_sale(
        order_req(
            31,
            1,
            1,
            "7704000001",
            Money::new(10_000_000, CurrencyCode::RUB)?,
            q1,
        )?,
        &tax,
    )?;
    let s2 = eng.record_sale(
        order_req(
            32,
            1,
            1,
            "7704000001",
            Money::new(20_000_000, CurrencyCode::RUB)?,
            q1,
        )?,
        &tax,
    )?;
    assert_eq!((s1.fee.minor, s2.fee.minor), (1_500_000, 3_000_000));

    eng.close_quarter("2026-Q1");
    let q1_snapshot = eng.quarter_ledger("2026-Q1").to_vec();

    // Refund 250_000.00 RUB -> unwinds 3_750_000 fee strictly LIFO: layer 2 (3_000_000) then layer 1 (750_000).
    let refund = eng.record_refund(
        MoRRefundRequest {
            refund_id: PrefixedUlid::from_parts("doc", 9, 0, 32)?,
            order_id: Some(s2.order_id.clone()),
            vendor_tax_id: "7704000001".into(),
            refund_gross: Money::new(25_000_000, CurrencyCode::RUB)?,
            refund_date: q2,
        },
        &tax,
    )?;
    assert_eq!(refund.unwound_totals, (3_750_000, 750_000));
    assert_eq!(refund.unwound_layers, vec![(2, 3_000_000), (1, 750_000)]);
    assert_eq!(refund.corrections.len(), 2);
    assert_eq!(eng.quarter_ledger("2026-Q1"), q1_snapshot.as_slice());

    // Per-order NPD receipt holdback isolation.
    let o1 = PrefixedUlid::from_parts("doc", 3, 0, 1)?;
    let o2 = PrefixedUlid::from_parts("doc", 3, 0, 2)?;
    let o3 = PrefixedUlid::from_parts("doc", 3, 0, 3)?;
    let refund_link = PrefixedUlid::from_parts("doc", 9, 0, 1)?;
    let release_on = BusinessDate::new(2026, 4, 1)?;
    let as_of = BusinessDate::new(2026, 4, 5)?;
    let mut batch = vec![
        PayoutHoldbackRecord {
            order_id: o1.clone(),
            holdback_minor: 50_000,
            release_on,
            receipt_uuid: Some("r-1".into()),
            refund_link_id: Some(refund_link.clone()),
            status: HoldbackStatus::Held,
        },
        PayoutHoldbackRecord {
            order_id: o2.clone(),
            holdback_minor: 50_000,
            release_on,
            receipt_uuid: Some("r-2".into()),
            refund_link_id: None,
            status: HoldbackStatus::Held,
        },
        PayoutHoldbackRecord {
            order_id: o3.clone(),
            holdback_minor: 50_000,
            release_on,
            receipt_uuid: Some("r-3".into()),
            refund_link_id: None,
            status: HoldbackStatus::Held,
        },
    ];
    let port = StubReceiptPort(BTreeMap::from([
        (
            (o1, "r-1".into()),
            (Some(refund_link), ReceiptStatusProbe::AnnulledByRefund),
        ),
        ((o2, "r-2".into()), (None, ReceiptStatusProbe::Valid)),
        (
            (o3, "r-3".into()),
            (None, ReceiptStatusProbe::AnnulledWithoutRefund),
        ),
    ]));
    let outcomes = NpdReceiptHoldbackReconciler.reconcile_vendor_batch(&mut batch, as_of, &port)?;
    assert_eq!(outcomes[0].1, ReceiptVerificationOutcome::AnnulledByRefund);
    assert_eq!(batch[0].status, HoldbackStatus::AnnulledByRefund);
    assert_eq!(outcomes[1].1, ReceiptVerificationOutcome::Valid);
    assert_eq!(batch[1].status, HoldbackStatus::Released);
    assert_eq!(
        outcomes[2].1,
        ReceiptVerificationOutcome::HoldReceiptAnnulled
    );
    assert_eq!(batch[2].status, HoldbackStatus::HoldReceiptAnnulled);
    Ok(())
}

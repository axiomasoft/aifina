use super::RuConstructionPolicy;
use super::posting::{
    Pbu18CloseCtx, plan_ru_acceptance, plan_ru_progress, plan_ru_tolling_off_balance,
};
use crate::release_candidate::prepare_release;
use aifina_bridges::construction::{
    KS_PACKAGE_SCHEMA, KsPackageEnvelope, M15_REPORT_SCHEMA, M15OperationWire, M15ReportEnvelope,
};
use aifina_config_construction::domain::{
    AcceptanceKind,
    acceptance::{AcceptanceInput, PriorUnbilled, compute_retainage},
    progress::{
        CostKind, EstimateRevision, ProgressBalances, eligible_incurred_cost,
        expected_loss_provision,
    },
};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, RationalRate, RoundingMode};
use aifina_ledger::domain::month_close::inputs::{Pbu18Origin, PriorDeferredTaxBalance};

fn rub(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}
fn pdt(cat: &str, rate: RationalRate, ona: i64, ono: i64) -> PriorDeferredTaxBalance {
    PriorDeferredTaxBalance {
        pbu18_category: cat.into(),
        pbu18_origin: Pbu18Origin::Pnl99,
        rate,
        opening_ona_09_minor: ona,
        opening_ono_77_minor: ono,
    }
}
fn acc(net: i64, vat: RationalRate, ret: i64, prior: PriorUnbilled, wip: i64) -> AcceptanceInput {
    AcceptanceInput {
        kind: AcceptanceKind::Bilateral,
        claimed_and_accepted: (rub(net), rub(net)),
        vat: (vat, RoundingMode::HalfUp),
        retainage_and_gen_fee: (rub(ret), rub(0)),
        prior,
        tax_wip: (rub(wip), rub(net)),
    }
}

#[test]
fn cst_pbu2_003_transition_and_expected_loss() -> Result<(), Box<dyn std::error::Error>> {
    let (_, data) = prepare_release("2026.10.0", vec![])?.parse()?;
    let pol25 = RuConstructionPolicy::from_pack(&data, BusinessDate::parse("2025-12-31")?)?;
    let pol26 = RuConstructionPolicy::from_pack(&data, BusinessDate::parse("2026-06-25")?)?;
    assert_eq!(pol25.vat_rate, RationalRate::new(20, 100)?);
    assert_eq!(pol26.vat_rate, RationalRate::new(22, 100)?);
    assert_eq!(pol26.profit_tax_rate, RationalRate::new(25, 100)?);
    let digest = "ab".repeat(32);
    let cid = PrefixedUlid::from_parts("doc", 0, 0, 3)?;

    let m_in = plan_ru_tolling_off_balance(&pol26, M15OperationWire::ReceiptM15, rub(200_000_000))?;
    let m_st =
        plan_ru_tolling_off_balance(&pol26, M15OperationWire::IssueToSite, rub(200_000_000))?;
    assert_eq!(
        (m_in.accounts.as_slice(), m_in.off_balance),
        (["003.01".into(), "000.OB".into()].as_slice(), true)
    );
    assert_eq!(m_st.accounts, ["003.02", "003.01"]);

    let lines = [
        (CostKind::DirectContractCost, rub(480_000_000)),
        (CostKind::CustomerSuppliedOffBalance, rub(200_000_000)),
    ];
    let q1_c = eligible_incurred_cost(&lines, CurrencyCode::RUB)?;
    let rev = EstimateRevision {
        effective_period: "2026-01".into(),
        contract_price_net: rub(1_000_000_000),
        expected_total_cost: rub(800_000_000),
    };
    let mk_c = |pa, tds, pr| Pbu18CloseCtx {
        contract_ulid: &cid,
        period_amounts: pa,
        opening_tds: tds,
        prior_pbu18: pr,
        pack_sha256: &digest,
    };
    let c1 = mk_c((120_000_000, 0, 480_000_000), (0, 0, 0), &[]);
    let z = ProgressBalances::zero(CurrencyCode::RUB);
    let q1 = plan_ru_progress(&pol26, "CST-PBU2-003", &rev, (q1_c, q1_c, rub(0)), z, &c1)?;
    assert_eq!(
        (q1.plan.completion_bps, q1.plan.targets.unbilled_asset.minor),
        (6000, 732_000_000)
    );
    assert_eq!(
        (q1.plan.targets.deferred_vat.minor, q1.sales_book.is_empty()),
        (132_000_000, true)
    );
    let ono: i64 = q1
        .deferred_tax
        .balances
        .iter()
        .map(|b| b.snapshot.target_ono_77_minor)
        .sum();
    let ona: i64 = q1
        .deferred_tax
        .balances
        .iter()
        .map(|b| b.snapshot.target_ona_09_minor)
        .sum();
    assert_eq!(
        (ono, ona, q1.deferred_tax.identity_residual_minor),
        (150_000_000, 120_000_000, 0)
    );

    let priors = [
        pdt("PBU2_CONTRACT", pol26.profit_tax_rate, 0, 150_000_000),
        pdt("PBU2_TAX_WIP", pol26.profit_tax_rate, 120_000_000, 0),
    ];
    let ret = compute_retainage(
        rub(1_220_000_000),
        RationalRate::new(5, 100)?,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(ret.minor, 61_000_000);
    let q1_u = PriorUnbilled {
        asset: q1.plan.targets.unbilled_asset,
        net: q1.plan.unbilled_net,
        deferred_vat: q1.plan.targets.deferred_vat,
    };
    let c2 = mk_c(
        (80_000_000, 50_000_000, 0),
        (600_000_000, -480_000_000, 0),
        &priors,
    );
    let a2 = acc(1_000_000_000, pol26.vat_rate, ret.minor, q1_u, 800_000_000);
    let q2 = plan_ru_acceptance(&pol26, &a2, rub(320_000_000), "KS2-003", &c2)?;
    assert_eq!(
        (q2.sales_book[0].kvo.as_str(), q2.sales_book[0].amounts[1]),
        ("01", 220_000_000)
    );
    assert!(
        q2.entries
            .iter()
            .any(|e| e.accounts == ["62.ГУ", "62.01"] && e.amounts[0] == 61_000_000)
    );
    assert_eq!(
        q1.plan.targets.unbilled_asset.minor - q2.plan.closed_unbilled.0.minor,
        0
    );
    assert_eq!(
        q1.plan.targets.deferred_vat.minor - q2.plan.closed_unbilled.2.minor,
        0
    );
    let dt_rem: i64 = q2
        .deferred_tax
        .balances
        .iter()
        .map(|b| b.snapshot.target_ono_77_minor + b.snapshot.target_ona_09_minor)
        .sum();
    assert_eq!(dt_rem, 0);
    let m_out = plan_ru_tolling_off_balance(
        &pol26,
        M15OperationWire::UsageReportApproved,
        rub(200_000_000),
    )?;
    assert_eq!(m_out.accounts, ["000.OB", "003.02"]);

    let pr25 = PriorUnbilled {
        asset: rub(720_000_000),
        net: rub(600_000_000),
        deferred_vat: rub(120_000_000),
    };
    let ctr = mk_c((0, 150_000_000, 0), (600_000_000, 0, 0), &priors[..1]);
    let tr = plan_ru_acceptance(
        &pol26,
        &acc(600_000_000, pol26.vat_rate, 0, pr25, 0),
        rub(0),
        "KS2-TR",
        &ctr,
    )?;
    assert_eq!(
        (
            tr.plan.closed_unbilled.2.minor,
            tr.plan.newly_vat_and_transition.1.minor
        ),
        (120_000_000, 12_000_000)
    );
    assert!(tr.entries.iter().any(|e| e.tag == "VAT_RATE_TRANSITION"
        && e.accounts == ["90.03", "68.02"]
        && e.amounts[0] == 12_000_000));
    assert_eq!(
        expected_loss_provision(rub(10_000_000), rub(12_000_000), rub(0))?.minor,
        2_000_000
    );

    let u7 = "0195a000-0000-7000-8000-000000000001";
    let ks_raw = format!(
        r#"{{"schema":"{KS_PACKAGE_SCHEMA}","contractUuid":"{u7}","role":"GENERAL_CONTRACTOR","stageNumber":1,"acceptedOn":"2026-06-25","smeta421Digest":"{digest}","ks2TotalGross":{{"currency":"RUB","minor":"1220000000"}},"ks2Vat":{{"currency":"RUB","minor":"220000000"}},"retainageGuarantee":{{"currency":"RUB","minor":"61000000"}},"retainageReleaseDate":"2028-06-25","edoEnvelopeRef":"edo-003"}}"#
    );
    assert_eq!(
        KsPackageEnvelope::parse(ks_raw.as_bytes())?
            .accepted_net()?
            .minor,
        1_000_000_000
    );
    assert!(
        KsPackageEnvelope::parse(ks_raw.replace("\"1220000000\"", "1220000000.0").as_bytes())
            .is_err()
    );
    let m15_raw = format!(
        r#"{{"schema":"{M15_REPORT_SCHEMA}","contractUuid":"{u7}","role":"GENERAL_CONTRACTOR","operation":"RECEIPT_M15","reportedOn":"2026-05-04","smeta421Digest":"{digest}","itemCode":"STEEL-01","qtyMicro":"10000000","amount":{{"currency":"RUB","minor":"200000000"}},"m15DocRef":"M15-001"}}"#
    );
    let m15 = M15ReportEnvelope::parse(m15_raw.as_bytes())?;
    assert_eq!(
        (m15.qty_micro.0, m15.amount.minor),
        (10_000_000, 200_000_000)
    );
    Ok(())
}

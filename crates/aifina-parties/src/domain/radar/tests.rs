use super::*;
use aifina_core::CurrencyCode;

fn date(day: i8) -> BusinessDate {
    BusinessDate::new(2026, 1, day).unwrap()
}

fn seen<T>(value: T) -> Evidence<T> {
    Evidence::Observed {
        value,
        extract: RegistryExtract {
            source_ref: "signed-extract".into(),
            sha256: [3; 32],
            observed_on: date(1),
            fresh_through: date(2),
        },
    }
}

fn clean() -> (RegistryManifest, DealContext) {
    let deal = DealContext {
        org: OrgId::from_parts(1, 0, 1),
        party: PartyId::from_parts(1, 0, 2),
        as_of: date(2),
        amount: Money::new(100, CurrencyCode::USD).unwrap(),
        large_deal_threshold: Money::new(100, CurrencyCode::USD).unwrap(),
        prepayment: true,
    };
    (
        RegistryManifest {
            org: deal.org.clone(),
            party: deal.party.clone(),
            status: seen(RegistryStatus::default()),
            age_months: seen(6),
            staff: seen(2),
            changes: seen(RecentChanges::default()),
            risk: seen(ComplianceRisk::Low),
            block: seen(AccountBlock::None),
            debt: seen(WireMoney::new(25, CurrencyCode::USD)),
            bad_supplier: seen(false),
        },
        deal,
    )
}

#[test]
fn legal_evidence_green_yellow_and_exact_score_boundaries() {
    use RadarDisposition::*;
    let (mut manifest, deal) = clean();
    let result = manifest.assess(&deal);
    assert_eq!((result.score, result.disposition), (100, Green));
    assert!(result.disposition.opens_gate_eight());
    assert_eq!(manifest.digest().unwrap().len(), 64);
    manifest.age_months = seen(5);
    manifest.staff = seen(1);
    let result = manifest.assess(&deal);
    assert_eq!((result.score, result.disposition), (60, Yellow));
    assert_eq!(
        result.reasons,
        [RadarReason::YoungParty, RadarReason::SmallStaffLargeDeal]
    );
    assert!(result.disposition.requires_tier_two_and_business_purpose());
    for (score, expected) in [(39, Red), (40, Yellow), (74, Yellow), (75, Green)] {
        assert_eq!(RadarDisposition::classify(score, false, true), expected);
    }
}

#[test]
fn legal_evidence_each_veto_blocks_clean_score() {
    let (base, deal) = clean();
    for veto in 0..9 {
        let mut m = base.clone();
        let mut status = RegistryStatus::default();
        match veto {
            0 => status.terminated = true,
            1 => status.in_liquidation = true,
            2 => status.under_observation = true,
            3 => status.bankrupt = true,
            4 => m.risk = seen(ComplianceRisk::High),
            5 => status.disqualified = true,
            6 => status.invalid_id = true,
            7 => status.unreliable_particulars_days = 181,
            _ => m.block = seen(AccountBlock::ActiveTax),
        }
        m.status = seen(status);
        let result = m.assess(&deal);
        assert_eq!(result.score, 100);
        assert_eq!(result.reasons.len(), 1);
        assert_eq!(result.disposition, RadarDisposition::Red);
        assert!(!result.disposition.opens_gate_eight());
        assert!(result.disposition.warn_treasury_and_control_026());
    }
}

#[test]
fn legal_evidence_penalties_apply_once_in_order_and_clamp() {
    use RadarReason::*;
    let (mut m, mut deal) = clean();
    m.changes = seen(RecentChanges {
        days_since_director_change: Some(89),
        days_since_region_change: Some(1),
    });
    m.risk = seen(ComplianceRisk::Medium);
    m.block = seen(AccountBlock::Partial);
    let result = m.assess(&deal);
    assert_eq!(result.score, 55);
    assert_eq!(result.reasons, [RecentChange, ElevatedRiskOrPartialBlock]);
    m.age_months = seen(0);
    m.staff = seen(0);
    m.debt = seen(WireMoney::new(i64::MAX, CurrencyCode::USD));
    deal.amount.minor = i64::MAX;
    m.bad_supplier = seen(true);
    let result = m.assess(&deal);
    assert_eq!(
        result.reasons,
        [
            YoungParty,
            SmallStaffLargeDeal,
            RecentChange,
            ElevatedRiskOrPartialBlock,
            HighDebt,
            BadSupplier
        ]
    );
    assert_eq!(result.score, 0);
}

#[test]
fn legal_evidence_missing_stale_currency_and_scope_close_gate() {
    let (mut m, mut deal) = clean();
    let incomplete = |m: &RegistryManifest, d: &DealContext| {
        let disposition = m.assess(d).disposition;
        assert_eq!(disposition, RadarDisposition::Incomplete);
        assert!(!disposition.opens_gate_eight());
    };
    deal.as_of = date(3);
    incomplete(&m, &deal);
    deal.as_of = date(1);
    deal.org = OrgId::from_parts(1, 0, 3);
    incomplete(&m, &deal);
    deal.org = m.org.clone();
    m.debt = seen(WireMoney::new(0, CurrencyCode::EUR));
    incomplete(&m, &deal);
    m.debt = seen(WireMoney::new(0, CurrencyCode::USD));
    m.staff = Evidence::Unavailable;
    incomplete(&m, &deal);
}

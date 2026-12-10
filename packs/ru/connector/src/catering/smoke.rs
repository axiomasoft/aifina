use super::{
    eligibility::{AnnualEvidence, Policy, Turnover, decide},
    posting::{Books, Inventory, Valuation},
};
use crate::release_candidate::{prepare_catering_region, prepare_release};
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, TaxId, WireMoney};
use aifina_tax::domain::pack::ParentPack;
use std::collections::BTreeMap;

#[test]
fn catering_year_and_kitchen_postings() -> Result<(), Box<dyn std::error::Error>> {
    let base = prepare_release("2026.10.0", vec![])?;
    let (manifest, data) = base.parse()?;
    let money = |n| Money::new(n, CurrencyCode::RUB);
    let region = "RU-30";
    let overlay = prepare_catering_region(
        &manifest,
        region,
        2025,
        money(6000000)?,
        "filed regional wage series",
    )?;
    let m = serde_json::from_slice(&overlay.manifest)?;
    let parent = ParentPack {
        install_id: TaxId::from_parts(0, 0, 1),
        digest: "ab".repeat(32),
        component_digest: None,
    };
    let data = overlay.compose(&m, data, parent)?;
    let date = BusinessDate::parse("2026-06-30")?;
    let regional = "cd".repeat(32);
    let policy = Policy::resolve(&m, &data, &regional, date, region).ok_or("missing policy")?;
    let org = OrgId::from_parts(0, 0, 2);
    let rub = |n| WireMoney::new(n, CurrencyCode::RUB);
    let mut evidence = AnnualEvidence {
        org: org.clone(),
        year: 2025,
        region: region.into(),
        income: rub(300000000000),
        own_net: rub(210000000000),
        wage: rub(6000000),
        sources: ["annual".into(), "filed-rsv".into()],
    };
    let turnover = Turnover {
        income: rub(300000000001),
        usn_crossing: Some((date, rub(2000000001))),
    };
    let evaluate = |e: &AnnualEvidence| decide(&org, date, Some(&policy), Some(e), Some(&turnover));
    let d = evaluate(&evidence)?;
    assert_eq!(d.eligible, Some(true));
    assert_eq!(d.valid_through, Some("2026-12-31".parse()?));
    assert_eq!(d.forecast, Some("2027-01-01".parse()?));
    assert_eq!(d.switch, None);
    assert_eq!(d.digests, Some(["ab".repeat(32), regional]));
    evidence.wage.minor -= 1;
    let d = evaluate(&evidence)?;
    assert_eq!(d.eligible, Some(false));
    assert_eq!(d.switch, Some("2026-07-01".parse()?));
    evidence.income.minor = 0;
    assert_eq!(evaluate(&evidence)?.switch, None);
    let books = Books::from_pack(&data, date).ok_or("missing accounts")?;
    let Valuation::Confirmed { cost, entries } = books.kitchen(Some(money(6500000)?), false)?
    else {
        return Err("unexpected pending cost".into());
    };
    assert_eq!(cost.minor, 6500000);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].accounts, ["20.01", "10.01"]);
    assert_eq!(entries[1].accounts, ["90.02.1", "20.01"]);
    assert!(entries.iter().all(|e| e.amounts == [6500000; 2]));
    assert!(matches!(
        books.kitchen(None, false)?,
        Valuation::PendingValuation
    ));
    let group = Some(("2026-06", "custodian", "apples"));
    let sheet = Inventory {
        surplus: money(80000)?,
        shortage: money(105000)?,
        surplus_group: group,
        shortage_group: group,
        norm_basis: money(25000)?,
        norm: "documented_allowance",
        employee_liable: false,
    };
    let postings = books.inventory(Some(&sheet))?.ok_or("pending inventory")?;
    let actual: BTreeMap<_, _> = postings.iter().map(|e| (e.accounts, e.amounts)).collect();
    assert_eq!(actual[&["10.01", "10.01"]], [80000, 0]);
    assert_eq!(actual[&["10.01", "91.01"]], [0, 80000]);
    assert_eq!(actual[&["20.01", "94"]], [25000; 2]);
    assert_eq!(actual[&["94", "10.01"]], [25000, 105000]);
    assert_eq!(actual.len(), 4); // No restored VAT entry.
    Ok(())
}

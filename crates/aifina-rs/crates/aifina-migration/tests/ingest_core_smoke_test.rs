//! In-custody byte sources through the production normalization entry points.

use aifina_core::{CurrencyCode, Money, PrefixedUlid};
use aifina_migration::ingest::*;
use serde_json::{Value, json};

#[path = "common/extractor_archive.rs"]
mod extractor_archive;
use extractor_archive::{afmig, archive};

type Error = Box<dyn std::error::Error>;
const ORG: &str = "org_01J00000000000000000000000";
const XML: &[u8] = b"<Message FormatVersion='1.5'><Body><Catalog.Items><KeyProperties><Ref>123</Ref></KeyProperties><Description>Private Name</Description></Catalog.Items><Document.Sale><Ref>456</Ref><Amount>123.45</Amount></Document.Sale></Body></Message>";

#[test]
fn verified_manifest_routes_private_bytes_and_chunks_restart_stable_rows() -> Result<(), Error> {
    let org = PrefixedUlid::parse(ORG)?;
    let bytes = afmig("EXTRACTED", false, false)?;
    let adapter = AfmigAdapter { archive: &bytes };
    let out = adapter.normalize(&org)?;
    assert_eq!(
        out.batches
            .iter()
            .map(|b| b.rows().len())
            .collect::<Vec<_>>(),
        [500, 2]
    );
    assert_eq!(out.batches, adapter.normalize(&org)?.batches);
    assert_eq!(out.pii[0].rows, 1);
    assert_eq!(out.pii[0].path, "pii/06_hr_pii_subjects.jsonl");
    let staged: Value = serde_json::from_slice(&out.batches[0].rows()[0].raw)?;
    assert_eq!(
        staged["balances"]["closing"][0],
        json!({"minor":"10001","currency":"RUB"})
    );
    assert_eq!(out.osv[0].closing_debit_minor, 10001);
    assert_eq!(out.osv[1].closing_credit_minor, 10001);
    for row in out.batches.iter().flat_map(|b| b.rows()) {
        let raw = std::str::from_utf8(&row.raw)?;
        assert!(!raw.contains("Private") && !raw.contains("0000 000000") && !raw.contains("pii/"));
    }
    let other = PrefixedUlid::parse("org_01J00000000000000000000001")?;
    assert_ne!(
        out.batches[0].rows()[0].dedup_hash,
        adapter.normalize(&other)?.batches[0].rows()[0].dedup_hash
    );
    for (status, tamper, missing) in [
        ("UNIMPLEMENTED_ADAPTER", false, false),
        ("EXTRACTED", true, false),
        ("EXTRACTED", false, true),
    ] {
        let bad = afmig(status, tamper, missing)?;
        assert!(AfmigAdapter { archive: &bad }.normalize(&org).is_err());
    }
    Ok(())
}

#[test]
fn exchange_and_dump_with_control_workbook_produce_identical_business_rows() -> Result<(), Error> {
    let org = PrefixedUlid::parse(ORG)?;
    let topology = DonorTopology::AccountingSingle;
    let ed = EnterpriseDataAdapter {
        xml: XML,
        currency: CurrencyCode::RUB,
        topology,
    }
    .normalize(&org)?;
    assert_eq!(ed.objects[0].description.as_deref(), Some("Private Name"));
    assert_eq!(
        ed.objects[1].amount,
        Some(Money::new(12345, CurrencyCode::RUB)?)
    );
    let projection: Value = serde_json::from_slice(&ed.batches[0].rows()[1].raw)?;
    assert_eq!(
        projection["amount"],
        json!({"minor":"12345","currency":"RUB"})
    );
    assert!(!std::str::from_utf8(&ed.batches[0].rows()[0].raw)?.contains("Private Name"));
    let xlsx = extractor_archive::workbook()?;
    let paired = ZeroEpfBundleAdapter {
        exchange: XML,
        osv_xlsx: Some(&xlsx),
        topology,
    }
    .normalize(&org)?;
    let dump = archive(&[("trial.xlsx", &xlsx), ("EnterpriseData.xml", XML)])?;
    let packed = ZeroEpfBundleAdapter {
        exchange: &dump,
        osv_xlsx: None,
        topology,
    }
    .normalize(&org)?;
    assert_eq!(paired.batches, packed.batches);
    assert_eq!(packed.objects, ed.objects);
    assert_eq!(packed.osv[0].closing_debit_minor, 12345);
    assert_eq!(packed.osv[1].closing_credit_minor, 12345);
    assert_eq!(packed.batches[0].rows().len(), 4);
    Ok(())
}

#[test]
fn operational_registers_produce_balanced_opening_equity() -> Result<(), Error> {
    let positions = [
        (PositionKind::Receivable, 14567),
        (PositionKind::Payable, 2100),
        (PositionKind::Receivable, 3),
    ]
    .into_iter()
    .map(|(kind, n)| {
        Ok(OperationalPosition {
            kind,
            subconto: "contract".into(),
            amount: Money::new(n, CurrencyCode::RUB)?,
        })
    })
    .collect::<Result<Vec<_>, Error>>()?;
    let rows = OperationalFirstSynthesizer::synthesize(DonorTopology::OperationalOnly, &positions)?;
    assert_eq!(
        rows.iter()
            .map(|r| (
                r.account.as_str(),
                r.opening_debit_minor,
                r.opening_credit_minor
            ))
            .collect::<Vec<_>>(),
        [("60.01", 0, 2100), ("62.01", 14570, 0), ("84", 0, 12470)]
    );
    assert!(
        OperationalFirstSynthesizer::synthesize(DonorTopology::AccountingSingle, &positions)
            .is_err()
    );
    Ok(())
}

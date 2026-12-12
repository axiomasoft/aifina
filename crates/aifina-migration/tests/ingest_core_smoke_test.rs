//! In-custody byte sources through the production normalization entry points.

use aifina_core::{CurrencyCode, Money, PrefixedUlid};
use aifina_migration::ingest::*;
use serde_json::{Value, json};

use aifina_testkit::extractor_archive;
use extractor_archive::{afmig, archive};

type Error = Box<dyn std::error::Error>;
const ORG: &str = "org_01J00000000000000000000000";
const XML: &[u8] = b"<Message FormatVersion='1.5'><Body><Catalog.Items><KeyProperties><Ref>123</Ref></KeyProperties><Description>Private Name</Description></Catalog.Items><Document.Sale><Ref>456</Ref><Amount>123.45</Amount></Document.Sale></Body></Message>";

// Literal digests were calculated independently from the expected ordered
// arrays of canonical row strings, including batch boundaries.
fn batch_digest(out: &NormalizedImport) -> Result<String, Error> {
    let mut batches = Vec::new();
    for batch in &out.batches {
        let mut rows = Vec::new();
        for row in batch.rows() {
            rows.push(std::str::from_utf8(&row.raw)?);
        }
        batches.push(rows);
    }
    Ok(aifina_core::jcs_sha256_hex(&batches)?)
}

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
    let [PiiArchiveRoute { path, sha256, rows }] = out.pii.as_slice() else {
        return Err("expected one private route".into());
    };
    assert_eq!(
        (path.as_str(), sha256.as_str(), *rows),
        (
            "pii/06_hr_pii_subjects.jsonl",
            "c6183fcf693504180de96642f69b1332510c85bd94919334f462c85d10889db2",
            1
        )
    );
    for normalized in [&out, &adapter.normalize(&org)?] {
        assert_eq!(
            batch_digest(normalized)?,
            "19c785f123c746720aa95cc8e8745a64c88d9580b1fc428509008b1d37b2eb91"
        );
        assert_eq!(
            normalized.batches[0].rows()[0].dedup_hash,
            "97a3709eb2a8dce12afff333a9071aa8c26d35e8765cd9812bddbe13623b679f"
        );
    }
    let staged: Value = serde_json::from_slice(&out.batches[0].rows()[0].raw)?;
    assert_eq!(
        staged["balances"]["closing"][0],
        json!({"minor":"10001","currency":"RUB"})
    );
    assert_eq!(out.osv[0].closing_debit_minor, 10001);
    assert_eq!(out.osv[1].closing_credit_minor, 10001);
    for row in out.batches.iter().flat_map(|b| b.rows()) {
        let raw = std::str::from_utf8(&row.raw)?;
        assert!(
            !raw.contains("Private")
                && !raw.contains("0000 000000")
                && !raw.contains("pii/")
                && !raw.contains("passport")
        );
    }
    let other = PrefixedUlid::parse("org_01J00000000000000000000001")?;
    assert_eq!(
        adapter.normalize(&other)?.batches[0].rows()[0].dedup_hash,
        "d5ebd4d45514b8c3733cbbeb3e8f2507d0dfb488a7dc5bb5298391b322a0e5f2"
    );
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
    for out in [paired, packed] {
        assert_eq!(
            batch_digest(&out)?,
            "974c1fca6c444a512e9371d3bd593945153add46eaee156cec87823ed0d937f6"
        );
        assert_eq!(out.batches.len(), 1);
        assert_eq!(out.objects.len(), 2);
        assert_eq!(
            out.osv
                .iter()
                .map(|r| (
                    r.account.as_str(),
                    r.closing_debit_minor,
                    r.closing_credit_minor
                ))
                .collect::<Vec<_>>(),
            [("62", 12345, 0), ("84", 0, 12345)]
        );
        let rows = out.batches[0].rows();
        assert_eq!(rows.len(), 4);
        for (row, (role, source, ordinal, hash)) in rows.iter().zip([
            (
                "catalog",
                "EnterpriseData.xml",
                0,
                "ac0d4ba54b861c09c225838e1b02983b6df3abc4dbafa91cc2eaae5f75c2e226",
            ),
            (
                "document",
                "EnterpriseData.xml",
                1,
                "19ccd1bdf0b22ceeb577e92e18f7f0938ed05408bc0aad327ad251d9bf436f1b",
            ),
            (
                "CONTROL_OSV",
                "osv.xlsx",
                0,
                "5565741cae68de8e16915f1cd0b2875b189d4db28d1a4969dfb06aab0b5a56b6",
            ),
            (
                "CONTROL_OSV",
                "osv.xlsx",
                1,
                "d444958a52b16164a3a79c517c8841cc416d3d148b138d278db26cd4f2e02840",
            ),
        ]) {
            let raw: Value = serde_json::from_slice(&row.raw)?;
            assert_eq!(row.dedup_hash, hash);
            assert_eq!(raw["role"], role);
            assert_eq!(raw["source"], source);
            assert_eq!(raw["ordinal"], ordinal);
            assert_eq!(raw["fingerprint"], hash);
        }
    }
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
    let err = OperationalFirstSynthesizer::synthesize(DonorTopology::AccountingSingle, &positions)
        .err()
        .ok_or("unexpected acceptance")?;
    assert_eq!(err.ffi_status_code(), 61);
    assert!(
        matches!(err,aifina_xml_xsd::XmlXsdError::AfmigContainerInvalid(s) if s=="expected operational-only donor")
    );
    Ok(())
}

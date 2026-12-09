//! In-custody byte sources through the production normalization entry points.
use std::io::{Cursor, Write};

use aifina_core::{CurrencyCode, Money, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_migration::ingest::*;
use rust_xlsxwriter::{Format, Workbook};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

type Error = Box<dyn std::error::Error>;
const ORG: &str = "org_01J00000000000000000000000";
const XML: &[u8] = b"<Message FormatVersion='1.5'><Body><Catalog.Items><KeyProperties><Ref>123</Ref></KeyProperties><Description>Private Name</Description></Catalog.Items><Document.Sale><Ref>456</Ref><Amount>123.45</Amount></Document.Sale></Body></Message>";

fn archive(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(
            *name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

fn afmig(status: &str, tamper: bool, missing_metadata: bool) -> Result<Vec<u8>, Error> {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../../plan/examples/onec-extractor/extraction-manifest.v1.schema.json"
    ))?;
    let mut manifest = schema["examples"][0].clone();
    manifest["control_totals"]["control_osv_debit_minor_str"] = json!("10001");
    manifest["control_totals"]["control_osv_credit_minor_str"] = json!("10001");
    let control = b"{\"account_code\":\"62\",\"debit_bu_minor_str\":\"10001\",\"credit_bu_minor_str\":\"0\"}\n{\"account_code\":\"80\",\"debit_bu_minor_str\":\"0\",\"credit_bu_minor_str\":\"10001\"}\n";
    let items = (0..499)
        .map(|id| format!("{{\"id\":{id},\"name\":\"Private Name\"}}\n"))
        .collect::<String>();
    let open = if status == "EXTRACTED" {
        b"{\"id\":1}\n".as_slice()
    } else {
        b""
    };
    let mut files: Vec<(&str, &[u8])> = vec![
        ("control_osv.jsonl", control),
        ("nsi/items.jsonl", items.as_bytes()),
        (
            "pii/06_hr_pii_subjects.jsonl",
            b"{\"passport\":\"PRIVATE PASSPORT\"}\n",
        ),
        ("opening_balances/ar_ap.jsonl", open),
    ];
    let mut roles = vec![
        "CONTROL_OSV",
        "NSI_ITEMS",
        "SUBLEDGER_06B_HR_PII_SUBJECTS",
        "SUBLEDGER_01_AR_AP_OPEN_ITEMS",
    ];
    for (name, role) in [
        ("coa.jsonl", "COA_CUSTOM"),
        ("vat.jsonl", "SUBLEDGER_02_VAT_ADVANCE_76AB_76VA"),
        ("stock.jsonl", "SUBLEDGER_03_INVENTORY_FIFO_LOTS"),
        ("paid.jsonl", "SUBLEDGER_04_USN_KUDIR_PAID_LOTS"),
        ("assets.jsonl", "SUBLEDGER_05_FA_AND_FSBU25_LEASES"),
        ("hr.jsonl", "SUBLEDGER_06_HR_AVG_12M_AND_96"),
        ("tax.jsonl", "SUBLEDGER_07_TAX_YTD_ENS_EQUITY"),
    ] {
        roles.push(role);
        files.push((name, b""));
    }
    let mut descriptors = Vec::new();
    for ((name, data), role) in files.iter().zip(roles) {
        let sum = if role == "CONTROL_OSV" { "10001" } else { "0" };
        descriptors.push(json!({"archive_path":name,"role":role,"sha256":format!("{:x}",Sha256::digest(data)),"adapter_status":if role.ends_with("OPEN_ITEMS"){status}else{"EXTRACTED"},"row_count":data.iter().filter(|b| **b==b'\n').count(),"uncompressed_bytes":data.len(),"sum_debit_minor_str":sum,"sum_credit_minor_str":sum}));
    }
    manifest["files"] = descriptors.into();
    if missing_metadata {
        manifest["donor_infobase"]["safe_mode_compatible"] = json!(false);
    }
    if tamper {
        files[2].1 = b"{\"passport\":\"MODIFIED\"}\n";
    }
    let raw = canonicalize_jcs_bytes(&manifest)?;
    files.push(("manifest.json", &raw));
    archive(&files)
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
        assert!(!raw.contains("Private") && !raw.contains("PASSPORT") && !raw.contains("pii/"));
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
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet
        .write_string(0, 0, "Account")?
        .merge_range(0, 1, 0, 2, "Closing", &Format::new())?;
    sheet
        .write_string(1, 1, "Debit")?
        .write_string(1, 2, "Credit")?;
    sheet
        .write_string(2, 0, "62")?
        .write_string(2, 1, "123.45")?;
    sheet
        .write_string(3, 0, "84")?
        .write_string(3, 2, "123.45")?;
    let xlsx = book.save_to_buffer()?;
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

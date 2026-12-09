//! Signed 1C extractor archives and spreadsheets for migration-ingest tests.
use aifina_core::canonicalize_jcs_bytes;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
type Error = Box<dyn std::error::Error>;

/// Zip the given files uncompressed, in order.
pub fn archive(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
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

/// Build an `.afmig` extractor archive with the given status, optionally tampered or without metadata.
pub fn afmig(status: &str, tamper: bool, missing_metadata: bool) -> Result<Vec<u8>, Error> {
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
            b"{\"passport\":\"0000 000000\"}\n",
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

/// Build a small XLSX workbook for spreadsheet intake.
pub fn workbook() -> Result<Vec<u8>, Error> {
    use rust_xlsxwriter::{Format, Workbook};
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
    Ok(book.save_to_buffer()?)
}

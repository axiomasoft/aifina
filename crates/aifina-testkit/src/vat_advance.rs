//! Deployed baselines and shared rows for VAT advance storage tests.
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

/// Read and verify the archived predecessor schema for the requested dialect.
pub fn deployed(dialect: &str) -> Result<String, Box<dyn std::error::Error>> {
    // Exact 0003 files from the supplied 4b93e13 slice base.
    let digest = match dialect {
        "sqlite" => "392e1f03b1ca180f553fa8f2afffa9d9caa4d7ad7a23309be6c4e98269a97894",
        "pg" => "860839ab99acb1638fe84c3d3359534c745524ab9f96bd837953a7d27a2bde13",
        _ => return Err("unknown VAT fixture dialect".into()),
    };
    let mut baseline = String::new();
    zip::ZipArchive::new(Cursor::new(include_bytes!(
        "../fixtures/vat_advance/deployed.zip"
    )))?
    .by_name(&format!("{dialect}.sql"))?
    .read_to_string(&mut baseline)?;
    assert_eq!(hex::encode(Sha256::digest(&baseline)), digest);
    Ok(baseline)
}

/// Historical VAT invoice and settlement rows.
pub const HISTORY: &str = include_str!("../fixtures/vat_advance/history.sql");
/// Insert an advance lot for the supplied invoice and open item.
pub const INSERT_LOT: &str = "INSERT INTO ru_vat_advance_ledger(id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,orig_vat_minor,open_vat_minor,updated_at_ms)
    SELECT id,org_id,$1,id,$2,counterparty_id,$3,$4,1300 FROM ru_vat_invoice WHERE number=$5";

/// Insert a zero cap for invoice A-3.
pub const ZERO_CAP: &str = "INSERT INTO ru_vat_deduction_cap(id,org_id,vat_invoice_id,orig_vat_minor,window_expires_on,updated_at_ms)
    SELECT id,org_id,id,0,'2028-12-20',1300 FROM ru_vat_invoice WHERE number='A-3'";

/// Open item referenced by the advance fixtures.
pub const ITEM: &str = "itm_01J00000000000000000000002";
/// Received advance ledger kind.
pub const RECEIVED: &str = "RECEIVED_76AV";
/// Invalid combinations of ledger kind, item, original amount and open amount.
pub const INVALID: [(&str, Option<&str>, i64, i64); 5] = [
    (RECEIVED, Some(ITEM), -1, 0),
    ("ISSUED_76VA", Some(ITEM), 0, 0),
    (RECEIVED, None, 0, 0),
    (RECEIVED, Some(ITEM), 1, 2),
    (RECEIVED, Some(ITEM), 1, -1),
];

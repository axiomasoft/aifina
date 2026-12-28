use aifina_analytics::month_close::month_close_copilot_service::MonthCloseSnapshot;
use aifina_core::canonicalize_jcs_bytes;

use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    io::{Cursor, Write},
};
use zip::{ZipWriter, write::SimpleFileOptions};

pub(crate) const RULES: &[u8] =
    include_bytes!("../../../../packs/ru/atcp/rules/month_close_mc16_mc26_cel.json");
pub(crate) const PATH: &str =
    aifina_analytics::month_close::mc_predicates_16_to_26_tax_pack_bridge::RULE_FILE;
pub(crate) fn signed_pack(
    key: &SigningKey,
    rules: &[u8],
    digest_of: &[u8],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let path = PATH;
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"packId":"month-close","files":[
            {"path":path,"size_bytes":rules.len(),"sha256":hex::encode(Sha256::digest(digest_of))}
        ]}),
    )?;
    let signature = key.sign(&manifest).to_bytes();
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        (path, rules),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        archive.start_file(name, SimpleFileOptions::default())?;
        archive.write_all(bytes)?;
    }
    Ok(archive.finish()?.into_inner())
}

pub(crate) fn clean_snapshot() -> MonthCloseSnapshot {
    let tax_inputs = [
        "advance_deduction_due",
        "advance_tax_booked",
        "advance_tax_deducted",
        "advance_tax_due",
        "agent_tax_due",
        "agent_tax_withheld",
        "allocation_difference",
        "director_base_minor",
        "director_subject",
        "elected_band",
        "eligible_activity",
        "income_excluding_tax",
        "income_minor",
        "income_register_net",
        "ineligible_lot_expenses",
        "missing_shipment_refs",
        "obsolete_rate_shipments",
        "prohibited_input_credit",
        "purchase_book_difference",
        "qualifying_share_bps",
        "reduced_contributions",
        "sales_book_difference",
        "unapplied_deduction_due",
    ]
    .map(|key| (key.to_owned(), 0));
    MonthCloseSnapshot {
        tax: BTreeMap::from([("settlement".into(), BTreeMap::from(tax_inputs))]),
        ..Default::default()
    }
}

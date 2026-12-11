//! SQLite accounting data for catering route and writer tests.
use aifina_core::{OrgId, TaxId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::FileCustodyPort;
use aifina_tax::domain::pack::Archive;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
/// Error returned by the catering fixture.
pub type Error = Box<dyn std::error::Error>;
/// Organization used by the shift-close scenario.
pub const ORG: &str = "org_01J00000000000000000000001";
/// Install the accounting data and regional tax overlay for the supplied wage.
pub fn seed_with_archives(
    db: &Connection,
    base: &Archive,
    overlay: &Archive,
    wage: &str,
) -> Result<(), Error> {
    db.execute_batch(include_str!("fixtures/accounting.sql"))?;
    let (_manifest, data) = base.parse()?;
    let id = TaxId::generate();
    let insert = |name, id: &TaxId, digest: &str, m: &[u8], d: String| -> Result<(), Error> {
        db.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES (?1,'ten_01J00000000000000000000001',?2,?3,'tax_00000000000000000000000001','2026.10.0',?4,'verified','ACTIVE',1,'pkg_00000000000000000000000001',?5,?6,X'00','{}')",params![id.as_str(),ORG,name,digest,std::str::from_utf8(m)?,d])?;
        Ok(())
    };
    insert(
        "base",
        &id,
        &"ab".repeat(32),
        &base.manifest,
        canonicalize_jcs_string(&data)?,
    )?;
    let regional = overlay.compose(
        &serde_json::from_slice(&overlay.manifest)?,
        data,
        serde_json::from_value(
            json!({"install_id":id,"digest":"ab".repeat(32),"component_digest":null}),
        )?,
    )?;
    insert(
        "region",
        &TaxId::generate(),
        &"cd".repeat(32),
        &overlay.manifest,
        canonicalize_jcs_string(&regional)?,
    )?;
    db.execute_batch(&include_str!("fixtures/year.sql").replace("WAGE", wage))?;
    Ok(())
}
/// Convenience wrapper for unit tests inside `aifina-store-sqlite`.
#[cfg(test)]
pub fn seed(db: &Connection, wage: &str) -> Result<(), Error> {
    use aifina_core::{CurrencyCode, Money};
    use aifina_pack_ru_pack_builder::release_candidate::{
        prepare_catering_region, prepare_release,
    };
    let base = prepare_release("2026.10.0", vec![])?;
    let (manifest, _) = base.parse()?;
    let overlay = prepare_catering_region(
        &manifest,
        "RU-30",
        2025,
        Money::new(6000000, CurrencyCode::RUB)?,
        "published",
    )?;
    seed_with_archives(db, &base, &overlay, wage)
}
/// Build a closed shift with cash and card tenders.
pub fn shift() -> Value {
    json!({"schema":aifina_bridges::shift_close::SHIFT_SCHEMA,"shiftUlid":"ext_00000000000000000000000001","kktRegNumber":"001","fnNumber":"002","zReportNumber":10,"openedAt":"2026-06-14T06:00:00Z","closedAt":"2026-06-14T21:00:00Z","economicDate":"2026-06-14","salesCateringOwnMinor":"450000","salesRetailResaleMinor":"0","tenders":{"cashMinor":"150000","cardAcquiringMinor":"300000","sbpMinor":"0"},"ffd12Settlements":{"prepaymentOffset1215Minor":"0","creditTransfer1216Minor":"0"},"refunds":[],"slips":[]})
}
/// Store the shift and attach its immutable reference.
pub async fn custody(cas: &dyn FileCustodyPort, org: &OrgId, mut v: Value) -> Result<Value, Error> {
    let receipt = cas
        .put_immutable_blob(
            org,
            &canonicalize_jcs_bytes(&v)?,
            "application/json",
            "source",
        )
        .await?;
    v["originalDocRef"] = json!(receipt.blob_ref.0);
    Ok(v)
}

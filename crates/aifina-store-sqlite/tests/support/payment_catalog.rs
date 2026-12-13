//! Signed payment directory fixture with inventory and signature verification.
use aifina_core::canonicalize_jcs_bytes;
use aifina_parser_sandbox::atcp_archive::PackArchive;
use serde_json::{Value, json};
pub(super) const PATH: &str = "catalogs/payment_58n_rules.json";
pub(super) fn signed(
    catalog: &Value,
) -> Result<(Vec<u8>, PackArchive), Box<dyn std::error::Error>> {
    use ed25519_dalek::{Signature, Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::io::{Cursor, Write};
    let bytes = canonicalize_jcs_bytes(catalog)?;
    let path = PATH;
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"files":[{"path":path,"size_bytes":bytes.len(),"sha256":hex::encode(Sha256::digest(&bytes))}]}),
    )?;
    let key = SigningKey::from_bytes(&[58; 32]);
    let signature = key.sign(&manifest).to_bytes();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        (path, bytes.as_slice()),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(data)?;
    }
    let raw = zip.finish()?.into_inner();
    let archive = aifina_parser_sandbox::atcp_archive::read_pack(&raw)?;
    key.verifying_key().verify_strict(
        &archive.manifest,
        &Signature::from_slice(&archive.signature)?,
    )?;
    Ok((raw, archive))
}

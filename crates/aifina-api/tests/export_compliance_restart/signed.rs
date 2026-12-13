//! Test publisher only. The synthetic rate is not a production policy.
use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_testkit::vat_scenario::fixtures::resolve_ru_wasm_bytes;
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub(super) fn schedule() -> Value {
    json!({"start":"2026-11-12","bands":[300,150,300],"currency":"RUB","procedure":"ru.vat.export_penalty",
        "segments":[{"fromDay":1,"throughDay":1,"band":1,"outstanding":"RECALCULATED_VAT",
            "rateNum":3,"rateDen":100,"rounding":"HALF_UP"},
        {"fromDay":2,"throughDay":30,"band":1,"outstanding":"RECALCULATED_VAT",
            "rateNum":6,"rateDen":100,"rounding":"HALF_UP"},
        {"fromDay":31,"throughDay":90,"band":2,"outstanding":{"minor":"0","currency":"RUB"},
            "rateNum":6,"rateDen":100,"rounding":"HALF_UP"}]})
}
pub(super) struct Signed {
    pub publisher: String,
    pub manifest: String,
    pub signature: String,
    pub data: String,
    pub digest: String,
    pub bytes: Vec<u8>,
    pub module: Vec<u8>,
}

pub(super) fn release(rule: Option<Value>) -> Result<Signed, Box<dyn std::error::Error>> {
    let mut pack = prepare_release("2026.10.0", resolve_ru_wasm_bytes()?)?;
    if let Some(rule) = rule {
        let path = "catalogs/catalog_attributes.json";
        let mut attrs: Value = serde_json::from_slice(&pack.files[path])?;
        attrs["export_penalty"] =
            json!({"2026-05-15":{"schedule":canonicalize_jcs_string(&rule)?}});
        pack.files
            .insert(path.into(), canonicalize_jcs_bytes(&attrs)?);
        let mut m: Value = serde_json::from_slice(&pack.manifest)?;
        m["files"]=Value::Array(pack.files.iter().map(|(path,b)|json!({"path":path,"size_bytes":b.len(),"sha256":hex::encode(Sha256::digest(b))})).collect());
        pack.manifest = canonicalize_jcs_bytes(&m)?;
    }
    let data = canonicalize_jcs_string(&pack.parse()?.1)?;
    let key = SigningKey::from_bytes(&[25; 32]);
    let signature = key.sign(&pack.manifest).to_bytes();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    pack.files
        .insert("manifest.jcs.json".into(), pack.manifest.clone());
    pack.files
        .insert("manifest.jcs.sig".into(), signature.to_vec());
    for (name, bytes) in pack.files {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )?;
        zip.write_all(&bytes)?;
    }
    let bytes = zip.finish()?.into_inner();
    Ok(Signed {
        publisher: canonicalize_jcs_string(
            &json!({"publisherVerifyingKeyHex":hex::encode(key.verifying_key().as_bytes())}),
        )?,
        manifest: String::from_utf8(pack.manifest)?,
        signature: STANDARD.encode(signature),
        data,
        digest: hex::encode(Sha256::digest(&bytes)),
        bytes,
        module: pack.module.ok_or("missing guest")?,
    })
}

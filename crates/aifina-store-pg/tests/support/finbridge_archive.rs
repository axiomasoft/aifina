use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{facts::signed_payload, retained::range},
    service::{Service, SignedCollection},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn archive(
    s: &Service,
    batch: &[Value],
    ending: &str,
) -> Result<SignedCollection, Box<dyn std::error::Error>> {
    let lines = batch
        .iter()
        .map(canonicalize_jcs_string)
        .collect::<Result<Vec<_>, _>>()?;
    let body = lines.join("\n") + ending;
    let mut manifest = range(s, 0, batch);
    manifest["schema"] = json!("finbridge.accounting.archive.v1");
    manifest["sha256"] = json!(format!("sha256:{:x}", Sha256::digest(body.as_bytes())));
    let signed = signed_payload(&SigningKey::from_bytes(&[13; 32]), 0, &manifest);
    Ok(SignedCollection {
        after: 0,
        limit: 3,
        body,
        manifest: Some(URL_SAFE_NO_PAD.encode(canonicalize_jcs_bytes(&manifest)?)),
        signature: signed["signature"].as_str().unwrap().into(),
    })
}

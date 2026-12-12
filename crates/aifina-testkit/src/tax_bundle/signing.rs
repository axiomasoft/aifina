//! Test-only TUF envelopes and rotation shared with the tax verifier's integration suite.
use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
type Res<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub(super) fn canonical(value: &Value) -> Result<String, String> {
    canonicalize_jcs_string(value).map_err(|e| e.to_string())
}
/// Create a canonical metadata envelope with the specified distinct test signers.
pub fn envelope(signed: Value, signers: &[(&str, &SigningKey)]) -> Result<String, String> {
    let bytes = canonicalize_jcs_bytes(&signed).map_err(|e| e.to_string())?;
    let sigs: Vec<_> = signers
        .iter()
        .map(|(k, sk)| json!({"keyid":k,"sig":hex::encode(sk.sign(&bytes).to_bytes())}))
        .collect();
    canonical(&json!({"signed":signed,"signatures":sigs}))
}
pub(crate) fn link(raw: &str, version: u32) -> Value {
    json!({"version":version,"length":raw.len(),"hashes":{"sha256":sha(raw.as_bytes())}})
}
pub(crate) fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
pub(crate) fn public(n: u8) -> String {
    hex::encode(key(n).verifying_key().to_bytes())
}
pub(crate) fn signed(raw: &Value) -> Res<Value> {
    let mut doc: Value = serde_json::from_str(raw.as_str().ok_or("metadata")?)?;
    Ok(doc["signed"].take())
}

pub(crate) fn roots(raw: &str) -> Res<(String, String)> {
    let mut root = signed(&json!(raw))?;
    root["roles"]["targets"] = json!({"keyids":["a","b"],"threshold":1});
    let first = envelope(root.clone(), &[("a", &key(11)), ("b", &key(12))])?;
    root["version"] = json!(2);
    for (id, n) in [("d", 14), ("e", 15), ("f", 16)] {
        root["keys"][id] =
            json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":public(n)}});
    }
    root["roles"]["root"] = json!({"keyids":["d","e","f"],"threshold":2});
    root["roles"]["targets"] = json!({"keyids":["a","b","c"],"threshold":2});
    let next = envelope(
        root,
        &[
            ("a", &key(11)),
            ("b", &key(12)),
            ("d", &key(14)),
            ("e", &key(15)),
        ],
    )?;
    Ok((first, next))
}

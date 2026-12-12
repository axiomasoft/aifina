use aifina_core::canonicalize_jcs_bytes;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

pub(super) fn claims(jti: &str, now: i64) -> Value {
    json!({
        "iss":"urn:axioma:sibling","aud":"urn:axioma:aifina","jti":jti,"iat":now,"exp":now+45,
        "account_id":"01963a80-7c10-7000-8000-112233445566",
        "company_id":"01963a80-7c10-7000-8000-aabbccddeeff",
        "subject_id":"01963a80-7c10-7000-8000-998877665544",
        "active_role_id":"role_chief_accountant","actor_kind":"human",
        "sibling_policy_epoch":19
    })
}

pub(super) fn sign(
    kid: &str,
    seed: u8,
    claims: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let header = json!({"alg":"EdDSA","crv":"Ed25519","typ":"axioma.sibling+jwt","kid":kid});
    let encode = |v: &Value| canonicalize_jcs_bytes(v).map(|bytes| URL_SAFE_NO_PAD.encode(bytes));
    let payload = format!("{}.{}", encode(&header)?, encode(claims)?);
    let sig = SigningKey::from_bytes(&[seed; 32]).sign(payload.as_bytes());
    Ok(format!(
        "{payload}.{}",
        URL_SAFE_NO_PAD.encode(sig.to_bytes())
    ))
}

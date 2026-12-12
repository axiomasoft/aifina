use super::*;
use aifina_core::OrgId;
use ed25519_dalek::Signer;
use std::{collections::BTreeMap, sync::LazyLock};
// Frozen using billium-rust@a94f00545979, FactProjector::project and
// ProjectedFact::signature with the accounting_facts.rs "billing" fixture key.
// Each record is the header, economic_content_sha256, and full canonical body.
const SIGNED: &str = include_str!("../signed_facts.txt");
pub(super) static VALIDATOR: LazyLock<FactValidator> =
    LazyLock::new(|| FactValidator::for_profile(&super::billium::profile()).unwrap());

pub(super) fn trusted_source(installation: &str, seller: &str) -> TrustedSource {
    TrustedSource {
        org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        installation_ref: installation.into(),
        environment: "prod".into(),
        seller_ref: seller.into(),
        keys: BTreeMap::from([(
            "billing".into(),
            SigningKey::from_bytes(&[13; 32]).verifying_key(),
        )]),
    }
}

pub(super) fn donor() -> TrustedSource {
    trusted_source("inst_cloud_ru1", "seller_example_ooo")
}

pub(super) fn fixtures() -> Vec<[&'static str; 3]> {
    let lines: Vec<_> = SIGNED.lines().collect();
    let (records, remainder) = lines.as_chunks::<3>();
    assert!(remainder.is_empty());
    records.to_vec()
}

pub(super) fn signature(bytes: &[u8]) -> String {
    let sig = SigningKey::from_bytes(&[13; 32]).sign(bytes);
    format!(
        "ed25519;kid=billing;sig={}",
        URL_SAFE_NO_PAD.encode(sig.to_bytes())
    )
}

pub(super) fn validate(source: &TrustedSource, wire: &Value) -> Result<ValidatedFact, FactError> {
    let body = canonicalize_jcs_bytes(wire).unwrap();
    VALIDATOR.validate(source, &body, &signature(&body))
}

pub(super) fn with_digest(mut wire: Value) -> Value {
    wire.as_object_mut().unwrap().remove("digest");
    wire["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&wire).unwrap()));
    wire
}

//! Deterministic publisher, independent of the SDK parser and its digest projection.
use aifina_core::{canonicalize_jcs_bytes, jcs_sha256_hex};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

pub(super) const PLATE: &str = "01963a90-1100-7000-8000-000000000002";
pub(super) const VERIFIER: &str = "axioma_ir_gate_v2";
pub(super) const SEED: [u8; 32] = [41; 32];
/// Fixture setup or transport failure.
pub(super) type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn fleet(module: &str, version: u8, widgets: usize) -> Res<Value> {
    let mut schema: Value = serde_json::from_str(include_str!(
        "../../../../plan/examples/schemas/axioma-ir-v2.schema.json"
    ))?;
    let mut ast = schema["examples"][0].take();
    ast["moduleKey"] = module.into();
    ast["version"] = format!("{version}.0.0").into();
    for group in [
        "documents",
        "reports",
        "roles",
        "scenarios",
        "infoRegisters",
        "calculationRegisters",
        "accumulationRegisters",
    ] {
        ast[group] = json!([]);
    }
    let entries = ast["keyLedger"]["entries"]
        .as_object_mut()
        .ok_or("ledger")?;
    entries.retain(|uid, _| {
        ["001", "002", "003", "00e"]
            .iter()
            .any(|suffix| uid.ends_with(suffix))
    });
    // The sample note UUID contains a digit run with a valid card checksum.
    // Keep a synthetic UUIDv7 on both sides of the HTTP ledger check.
    let note = "01963a90-1100-7000-8000-00000000000a";
    let entry = entries
        .remove("01963a90-1100-7000-8000-000000000003")
        .ok_or("note")?;
    entries.insert(note.into(), entry);
    ast["catalogs"][0]["fields"][1]["irUid"] = note.into();
    if version > 1 {
        ast["keyLedger"]["entries"][PLATE]["symbol"] = "reg_plate".into();
        ast["catalogs"][0]["fields"][0]["key"] = "reg_plate".into();
    }
    let slot = "doc.vehicle.header.right";
    let page = &mut ast["pages"][0];
    page["visibleRules"] = json!({});
    page["slots"] = json!([slot]);
    page["ui_nodes"] = json!([{"component":"AfPage","children":[]}]);
    let link = &mut ast["moduleLinks"][0];
    link["slot"] = slot.into();
    link["target"] = "acme.fleet.vehicle".into();
    link["module_link"]["ref"] = format!("{module}.vehicle").into();
    link["ui_nodes"] = json!(vec![json!({"component":"AfField"}); widgets]);
    Ok(ast)
}

pub(super) fn sign(mut ast: Value) -> Res<Value> {
    let mut att = ast["publishGates"]
        .as_object_mut()
        .ok_or("gates")?
        .remove("attestation")
        .ok_or("attestation")?;
    att["bundleAstSha256"] = format!("sha256:{}", jcs_sha256_hex(&ast)?).into();
    att.as_object_mut()
        .ok_or("signature")?
        .remove("signatureEd25519");
    let sig = SigningKey::from_bytes(&SEED).sign(&canonicalize_jcs_bytes(&att)?);
    att["signatureEd25519"] = STANDARD.encode(sig.to_bytes()).into();
    ast["publishGates"]["attestation"] = att;
    Ok(ast)
}

//! Assemble the next RU VAT pack before the external publisher signs its manifest.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_tax::domain::{
    entry_kind::EntryKind,
    pack::{Archive, Manifest},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{BUNDLED_MANIFEST_JCS, BUNDLED_VAT_RULES_JSON, bad_pack, bundled_archive};

const RULE_ENTRY_KINDS: &str = include_str!("../../release/rule_entry_kinds.json");
const RULES_PATH: &str = "rules/rules.json";

/// Produces release rules with one explicit ledger classification per rule, ready for signing.
pub fn classified_rules() -> Result<Vec<u8>, ProblemDetails> {
    let mut kinds: BTreeMap<String, EntryKind> =
        serde_json::from_str(RULE_ENTRY_KINDS).map_err(bad_pack)?;
    let mut rules: Vec<Value> = serde_json::from_str(BUNDLED_VAT_RULES_JSON).map_err(bad_pack)?;
    for rule in &mut rules {
        let code = rule["rule_code"]
            .as_str()
            .ok_or_else(|| bad_pack("missing rule_code"))?;
        let kind = kinds
            .remove(code)
            .ok_or_else(|| bad_pack(format!("missing or duplicated classification for {code}")))?;
        rule["entry_kind"] = json!(kind);
    }
    if !kinds.is_empty() {
        return Err(bad_pack("classification refers to an unknown rule"));
    }
    canonicalize_jcs_bytes(&rules).map_err(bad_pack)
}

/// Prepares the complete candidate data, canonical manifest and exact guest for external signing.
pub fn prepare_release(version: &str, component: Vec<u8>) -> Result<Archive, ProblemDetails> {
    let mut archive = bundled_archive(None);
    let mut manifest: Value = serde_json::from_str(BUNDLED_MANIFEST_JCS).map_err(bad_pack)?;
    let published: Manifest = serde_json::from_slice(&archive.manifest).map_err(bad_pack)?;
    let rules = classified_rules()?;
    let inventory = manifest["files"]
        .as_array_mut()
        .ok_or_else(|| bad_pack("missing file inventory"))?;
    let entry = inventory
        .iter_mut()
        .find(|f| f["path"] == RULES_PATH)
        .ok_or_else(|| bad_pack("rules absent from release inventory"))?;
    entry["sha256"] = json!(hex::encode(Sha256::digest(&rules)));
    entry["size_bytes"] = json!(rules.len());
    archive.files.insert(RULES_PATH.to_owned(), rules);
    let path = "rules/month_close_mc16_mc26_cel.json";
    let controls = include_bytes!("../../atcp/rules/month_close_mc16_mc26_cel.json");
    inventory.push(json!({"path":path,"size_bytes":controls.len(),"sha256":hex::encode(Sha256::digest(controls))}));
    archive.files.insert(path.into(), controls.to_vec());
    manifest["version"] = json!(version);
    manifest["wasm_module_sha256"] = json!(hex::encode(Sha256::digest(&component)));
    archive.manifest = canonicalize_jcs_bytes(&manifest).map_err(bad_pack)?;
    archive.signature.clear();
    archive.module = Some(component);
    let (candidate, _) = archive.parse()?;
    if candidate.version <= published.version {
        return Err(bad_pack(
            "a candidate must be newer than the signed release",
        ));
    }
    Ok(archive)
}

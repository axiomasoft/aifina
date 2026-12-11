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

#[cfg(test)]
mod payroll_smoke;
/// Payroll statutory XSD schemas, `KsRuleAst` rules, and form mappings for `.atcp`.
pub mod payroll_statutory;
mod payroll_tax;
#[cfg(test)]
mod payroll_tax_smoke;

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

fn payroll_attributes(raw: &str) -> Result<BTreeMap<String, Value>, ProblemDetails> {
    let mut groups: BTreeMap<String, Value> = serde_json::from_str(raw).map_err(bad_pack)?;
    for key in ["payroll_components", "payroll_events", "payroll_payment"] {
        if groups
            .get(key)
            .and_then(Value::as_object)
            .is_none_or(|rows| rows.is_empty())
        {
            return Err(bad_pack(format!("missing payroll rule group {key}")));
        }
    }
    let baseline: Value =
        serde_json::from_str(include_str!("../../atcp/baseline/payroll_catalog.json"))
            .map_err(bad_pack)?;
    groups.insert(
        "earnings_tariffs".into(),
        json!({"2026": {
            "amounts": baseline["amounts"].to_string(),
            "rates": baseline["contribution_rates"].to_string(),
        }}),
    );
    payroll_tax::project(&mut groups, &baseline)?;
    Ok(groups)
}

/// Prepares the complete candidate data, canonical manifest and exact guest for external signing.
pub fn prepare_release(version: &str, component: Vec<u8>) -> Result<Archive, ProblemDetails> {
    let mut archive = bundled_archive(None);
    let mut manifest: Value = serde_json::from_str(BUNDLED_MANIFEST_JCS).map_err(bad_pack)?;
    let published: Manifest = serde_json::from_slice(&archive.manifest).map_err(bad_pack)?;
    let rules = classified_rules()?;
    const ATTRS: &str = "catalogs/catalog_attributes.json";
    let mut attrs: Value =
        serde_json::from_slice(archive.files.get(ATTRS).ok_or_else(|| bad_pack(ATTRS))?)
            .map_err(bad_pack)?;
    let policy: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/catering_policy.json"))
            .map_err(bad_pack)?;
    let procurement: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/procurement_policy.json"))
            .map_err(bad_pack)?;
    let payroll = payroll_attributes(include_str!("../../release/payroll_components.json"))?;
    let seller_tax: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/seller_tax_policy.json"))
            .map_err(bad_pack)?;
    let eaeu: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/eaeu_compliance_policy.json"))
            .map_err(bad_pack)?;
    let construction: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/construction_policy.json"))
            .map_err(bad_pack)?;
    let holding: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../release/holding_policy.json"))
            .map_err(bad_pack)?;
    let districts: BTreeMap<String, BTreeMap<String, Value>> = serde_json::from_str(include_str!(
        "../../atcp/baseline/federal_rk_sn_districts.json"
    ))
    .map_err(bad_pack)?;
    let mut norms = BTreeMap::new();
    for (district, fields) in districts {
        let mut row = BTreeMap::new();
        for key in ["coefficient_bps", "max_seniority_supplement_bps"] {
            row.insert(
                key,
                fields
                    .get(key)
                    .and_then(Value::as_i64)
                    .ok_or_else(|| bad_pack(key))?
                    .to_string(),
            );
        }
        norms.insert(district, row);
    }
    attrs["payroll_districts"] = json!(norms);
    for (name, value) in policy
        .into_iter()
        .chain(procurement)
        .chain(payroll)
        .chain(seller_tax)
        .chain(eaeu)
        .chain(construction)
        .chain(holding)
    {
        attrs[name] = value;
    }
    payroll_statutory::inject(&mut archive, &mut attrs)?;
    archive.files.insert(
        ATTRS.into(),
        canonicalize_jcs_bytes(&attrs).map_err(bad_pack)?,
    );
    manifest["extensionSlots"]
        .as_array_mut()
        .ok_or_else(|| bad_pack("missing extension slots"))?
        .push(json!(WAGE_SLOT));
    archive.files.insert(RULES_PATH.into(), rules);
    archive.files.insert(
        "rules/month_close_mc16_mc26_cel.json".into(),
        include_bytes!("../../atcp/rules/month_close_mc16_mc26_cel.json").to_vec(),
    );
    archive.files.insert(
        "schemas/fts_statform_pp891.xsd".into(),
        include_bytes!("../../release/fts_statform_pp891.xsd").to_vec(),
    );
    manifest["files"] = inventory(&archive);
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

pub(crate) const WAGE_SLOT: &str = "RU_CATERING_OKVED_56_WAGE";
fn inventory(archive: &Archive) -> Value {
    Value::Array(archive.files.iter().map(|(path,data)|json!({"path":path,"size_bytes":data.len(),"sha256":hex::encode(Sha256::digest(data))})).collect())
}
/// Assemble an unsigned regional candidate from the publisher's documented wage benchmark.
pub fn prepare_catering_region(
    base: &Manifest,
    region: &str,
    year: i16,
    benchmark: aifina_core::Money,
    source: &str,
) -> Result<Archive, ProblemDetails> {
    use aifina_core::{BusinessDate, CurrencyCode};
    if !base.extension_slots.contains(WAGE_SLOT)
        || base.jurisdiction != "RU"
        || benchmark.currency != CurrencyCode::RUB
        || benchmark.minor <= 0
        || region.trim().is_empty()
        || source.trim().is_empty()
    {
        return Err(bad_pack("invalid regional wage evidence"));
    }
    let start = BusinessDate::new(year, 1, 1).map_err(bad_pack)?;
    let end = BusinessDate::new(
        year.checked_add(1)
            .ok_or_else(|| bad_pack("invalid wage year"))?,
        1,
        1,
    )
    .map_err(bad_pack)?;
    let rules = json!([{"rule_code":WAGE_SLOT,"valid_from":start,"valid_to":end,"rate_num":0,"rate_den":1,"minimum":benchmark,
        "rounding_mode":"HALF_UP","condition_cel":"false","repartition":{"benchmark":1},"entry_kind":"TAX_OUTPUT","gl_role":"main_production","legal_source_ref":source}]);
    let files = BTreeMap::from([
        (
            "golden_tests/vat_2026.json".into(),
            include_bytes!("../../atcp/golden_tests/vat_2026.json").to_vec(),
        ),
        (
            RULES_PATH.into(),
            canonicalize_jcs_bytes(&rules).map_err(bad_pack)?,
        ),
        (
            "catalogs/coverage_registry.json".into(),
            canonicalize_jcs_bytes(&json!({region:"VerifiedRateActive"})).map_err(bad_pack)?,
        ),
    ]);
    let mut archive = Archive {
        bytes: vec![],
        manifest: vec![],
        signature: vec![],
        files,
        module: None,
    };
    let manifest = json!({"packId":format!("{}.{}",base.pack_id,region),"contentPackVersion":2,"version":base.version,"minSdkVersion":base.min_sdk_version,"jurisdiction":"RU","channel":base.channel,"packKind":"regional_overlay","parentBasePackId":base.pack_id,"parentBaseVersionRange":format!("={}",base.version),"populatedSlots":[WAGE_SLOT],"targetRegionCode":region,"files":inventory(&archive)});
    archive.manifest = canonicalize_jcs_bytes(&manifest).map_err(bad_pack)?;
    Ok(archive)
}

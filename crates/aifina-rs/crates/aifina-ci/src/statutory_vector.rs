//! Sealed statutory corpus, checked against the exact on-disk family inventory.
use crate::CiError;
use aifina_core::{BusinessDate, Money, canonicalize_jcs_bytes, scan_json_strict};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use walkdir::WalkDir;

const FAMILIES: [(&str, usize, &str); 12] = [
    ("01_vat_2026_transition", 40, "P04"),
    ("02_usn_20m_5_7_kudir_lattice", 36, "P04"),
    ("03_osno_25_pbu18_121n", 28, "P04"),
    ("04_fx_pbu3_vs_363fz", 24, "P04"),
    ("05_fsbu25_lease_fsbu6_28_4", 30, "P06"),
    ("06_ndfl_5step_rksn_deductions", 32, "P11"),
    ("07_insurance_sme_4125r_it_eio", 28, "P11"),
    ("08_avg_earnings_540_fssp_99", 24, "P11"),
    ("09_acquiring_57_03_vat22_sbp", 18, "P05"),
    ("10_sellers_wb_ozon_eaeu", 28, "P10"),
    ("11_construction_pbu2_holding_vgo", 20, "P12"),
    ("12_cross_lang_jcs_billium_seams", 16, "P09"),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    schema_version: u32,
    vectors: BTreeMap<String, String>,
    #[serde(rename = "merkleRootSha256")]
    root: String,
}
fn invalid(e: impl ToString) -> CiError {
    CiError::Corpus(e.to_string())
}
fn canonical(path: &Path) -> Result<(Value, Vec<u8>), CiError> {
    let bytes = fs::read(path).map_err(invalid)?;
    scan_json_strict(&bytes).map_err(invalid)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    if canonicalize_jcs_bytes(&v).map_err(invalid)? != bytes {
        return Err(invalid(format!("noncanonical JSON in {}", path.display())));
    }
    Ok((v, bytes))
}
fn check_amounts(v: &Value) -> Result<(), CiError> {
    match v {
        Value::Object(o) if o.contains_key("minor") => {
            serde_json::from_value::<Money>(v.clone()).map_err(invalid)?;
        }
        Value::Object(o) => {
            for child in o.values() {
                check_amounts(child)?;
            }
        }
        Value::Array(a) => {
            for child in a {
                check_amounts(child)?;
            }
        }
        _ => (),
    }
    Ok(())
}
fn publication_dates() -> Result<BTreeMap<String, BusinessDate>, CiError> {
    #[derive(Deserialize)]
    struct Recipe {
        manifest: Publication,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Publication {
        pack_id: String,
        version: String,
        published_at: BusinessDate,
    }
    let recipes: Vec<Recipe> = serde_json::from_str(include_str!(
        "../../../../../packs/ru/atcp/baseline/releases.json"
    ))
    .map_err(invalid)?;
    Ok(recipes
        .into_iter()
        .map(|r| {
            (
                format!("{}@{}", r.manifest.pack_id, r.manifest.version),
                r.manifest.published_at,
            )
        })
        .collect())
}
fn check_provenance(v: &Value, releases: &BTreeMap<String, BusinessDate>) -> Result<(), CiError> {
    let date = releases
        .get(
            v["atcp_pack_ref"]
                .as_str()
                .ok_or_else(|| invalid("missing pack reference"))?,
        )
        .ok_or_else(|| invalid("unknown pack reference"))?;
    for act in v["legal_provenance"]
        .as_array()
        .ok_or_else(|| invalid("missing acts"))?
    {
        let raw = act["date"]
            .as_str()
            .ok_or_else(|| invalid("missing act date"))?;
        if BusinessDate::parse(raw).map_err(invalid)? > *date {
            return Err(invalid(format!(
                "future act {raw} for {}",
                v["atcp_pack_ref"]
            )));
        }
    }
    Ok(())
}
fn verify_jcs_example(v: &Value) -> Result<(), CiError> {
    let facts = &v["commands"][0]["facts"];
    let oracle = &v["expected_registers"];
    if oracle["expectedOutcome"] == "REJECT" {
        use aifina_core::jcs::LexicalJsonError;
        let cases = facts["invalidInputsJsonText"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| invalid("missing rejection cases"))?;
        for case in cases {
            let raw = case
                .as_str()
                .ok_or_else(|| invalid("invalid rejection input"))?;
            let code = match scan_json_strict(raw.as_bytes()) {
                Err(LexicalJsonError::UnsafeIntegerLiteral(_)) => "JcsUnsafeIntegerException",
                Err(LexicalJsonError::LoneSurrogateEscape(_)) => "JcsLoneSurrogateException",
                _ => return Err(invalid("unexpected rejection result")),
            };
            if oracle["expectedErrorCode"] != code {
                return Err(invalid("wrong JCS rejection"));
            }
        }
    } else {
        let input: Value = serde_json::from_str(
            facts["inputJsonText"]
                .as_str()
                .ok_or_else(|| invalid("missing JCS example"))?,
        )
        .map_err(invalid)?;
        let bytes = canonicalize_jcs_bytes(&input).map_err(invalid)?;
        if oracle["expectedOutcome"] != "ACCEPT"
            || oracle["expectedUtf8Hex"] != hex::encode(&bytes)
            || oracle["expectedSha256"] != hex::encode(Sha256::digest(&bytes))
            || oracle["expectedCanonicalJcs"].as_str().map(str::as_bytes) != Some(&bytes)
        {
            return Err(invalid(format!("JCS example mismatch for {}", v["id"])));
        }
    }
    Ok(())
}

fn mirror(dir: &Path) -> Result<BTreeSet<String>, CiError> {
    #[derive(Deserialize)]
    struct Mirror {
        files: BTreeMap<String, Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        sha256: String,
    }
    let dir = dir.join("xsd_mirror");
    let (value, _) = canonical(&dir.join("xsd_manifest.lock.json"))?;
    let lock: Mirror = serde_json::from_value(value).map_err(invalid)?;
    let mut names = BTreeSet::new();
    for file in fs::read_dir(&dir).map_err(invalid)? {
        let file = file.map_err(invalid)?;
        let name = file
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid schema filename"))?;
        if name == "xsd_manifest.lock.json" {
            continue;
        }
        let entry = lock
            .files
            .get(&name)
            .ok_or_else(|| invalid("unlisted XSD"))?;
        if !file.file_type().map_err(invalid)?.is_file()
            || !name.ends_with(".xsd")
            || hex::encode(Sha256::digest(fs::read(file.path()).map_err(invalid)?)) != entry.sha256
        {
            return Err(invalid("invalid XSD inventory entry"));
        }
        names.insert(name);
    }
    if names.len() != lock.files.len() || names.is_empty() {
        return Err(invalid("incomplete XSD inventory"));
    }
    Ok(names)
}
fn merkle(mut level: Vec<[u8; 32]>) -> Result<String, CiError> {
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|p| {
                let right = p.get(1).unwrap_or(&p[0]);
                Sha256::new()
                    .chain_update(p[0])
                    .chain_update(right)
                    .finalize()
                    .into()
            })
            .collect();
    }
    level
        .first()
        .map(hex::encode)
        .ok_or_else(|| invalid("empty tree"))
}

pub(super) fn verify(manifest: &Path) -> Result<(), CiError> {
    let dir = manifest
        .parent()
        .ok_or_else(|| invalid("missing harness directory"))?;
    let (value, _) = canonical(manifest)?;
    let lock: Lock = serde_json::from_value(value).map_err(invalid)?;
    if lock.schema_version != 2 || lock.vectors.len() != 324 {
        return Err(invalid("invalid lock version or count"));
    }
    let schema: Value = serde_json::from_slice(
        &fs::read(dir.join("schema/statutory_vector.v1.schema.json")).map_err(invalid)?,
    )
    .map_err(invalid)?;
    let validator = jsonschema::draft202012::new(&schema).map_err(invalid)?;
    let schemas = mirror(dir)?;
    let releases = publication_dates()?;
    let mut paths = BTreeSet::new();
    for entry in WalkDir::new(dir.join("vectors")).min_depth(1) {
        let entry = entry.map_err(invalid)?;
        if entry.file_type().is_dir() && entry.depth() == 1 {
            continue;
        }
        if !entry.file_type().is_file() || entry.depth() != 2 {
            return Err(invalid("unexpected corpus entry"));
        }
        paths.insert(
            entry
                .path()
                .strip_prefix(dir)
                .map_err(invalid)?
                .to_str()
                .ok_or_else(|| invalid("invalid path encoding"))?
                .to_owned(),
        );
    }
    if !paths.iter().eq(lock.vectors.keys()) {
        return Err(invalid("corpus inventory mismatch"));
    }
    let mut leaves = Vec::new();
    let mut counts = [0usize; 12];
    let mut protocol_core = 0;
    let mut ids = BTreeSet::new();
    for (path, digest) in lock.vectors {
        let (v, bytes) = canonical(&dir.join(&path))?;
        let leaf: [u8; 32] = Sha256::digest(&bytes).into();
        if hex::encode(leaf) != digest {
            return Err(invalid(format!("{path}: SHA-256 mismatch")));
        }
        validator
            .validate(&v)
            .map_err(|e| invalid(format!("{path}: {e}")))?;
        for name in v["required_xml_validations"]
            .as_array()
            .ok_or_else(|| invalid("invalid XML references"))?
        {
            if !name.as_str().is_some_and(|s| schemas.contains(s)) {
                return Err(invalid("missing declared XSD"));
            }
        }
        check_amounts(&v)?;
        check_provenance(&v, &releases)?;
        let idx = FAMILIES
            .iter()
            .position(|(name, _, _)| v["family"] == *name)
            .ok_or_else(|| invalid("unknown family"))?;
        let (family, _, phase) = FAMILIES[idx];
        let id = v["id"].as_str().ok_or_else(|| invalid("missing id"))?;
        if path != format!("vectors/{family}/{id}.json") || !ids.insert(id.to_owned()) {
            return Err(invalid("vector identity mismatch"));
        }
        if idx == 11 && v["target_phase"] == "P04" {
            verify_jcs_example(&v)?;
            protocol_core += 1;
        } else if v["target_phase"] != phase {
            return Err(invalid("incorrect target phase"));
        }
        counts[idx] += 1;
        leaves.push(leaf);
    }
    if counts != FAMILIES.map(|(_, n, _)| n) || protocol_core != 8 || merkle(leaves)? != lock.root {
        return Err(invalid("invalid quotas, phase split or Merkle root"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn statutory_smoke() -> Result<(), CiError> {
        verify(&crate::discover_repo_root()?.join("tools/statutory_harness/vectors.lock.json"))?;
        let future = serde_json::json!({"atcp_pack_ref":"ru-federal-2026@2026.4.1","legal_provenance":[{"date":"2026-07-04"}]});
        assert_eq!(
            check_provenance(&future, &publication_dates()?)
                .expect_err("future act")
                .exit_code(),
            42
        );
        Ok(())
    }
}

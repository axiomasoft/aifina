//! Sign test releases with explicit historical rounding and monotonic TUF metadata.
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::collections::BTreeMap;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
use crate::tax_bundle::{Release, envelope};
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Write};

/// Resign a VAT release after changing the historical rounding rule.
pub fn configure(release: &mut Release, mode: &str, revision: u32) -> TestResult {
    let sha = |v: &[u8]| hex::encode(Sha256::digest(v));
    let raw = STANDARD.decode(
        release.request["archive"]
            .as_str()
            .ok_or("missing release archive")?,
    )?;
    let mut zip = zip::ZipArchive::new(Cursor::new(raw))?;
    let mut files = BTreeMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let mut data = Vec::new();
        f.read_to_end(&mut data)?;
        files.insert(f.name()?.into_owned(), data);
    }
    let path = "rules/rules.json";
    let mut rules: Vec<Value> = serde_json::from_slice(&files[path])?;
    for rule in &mut rules {
        if matches!(
            rule["rule_code"].as_str(),
            Some("ru.vat.22.direct" | "ru.vat.22_122.advance")
        ) {
            rule["rounding_mode"] = json!(mode);
        }
    }
    let rules = aifina_core::canonicalize_jcs_bytes(&rules)?;
    let mut manifest: Value = serde_json::from_slice(&files["manifest.jcs.json"])?;
    release.version = format!("2026.9.1-test.{revision}");
    manifest["version"] = json!(release.version);
    let item = manifest["files"]
        .as_array_mut()
        .ok_or("missing release file list")?
        .iter_mut()
        .find(|f| f["path"] == path)
        .ok_or("missing VAT rules in release")?;
    item["sha256"] = json!(sha(&rules));
    item["size_bytes"] = json!(rules.len());
    files.insert(path.into(), rules);
    let bytes = aifina_core::canonicalize_jcs_bytes(&manifest)?;
    files.insert(
        "manifest.jcs.sig".into(),
        SigningKey::from_bytes(&[25; 32])
            .sign(&bytes)
            .to_bytes()
            .to_vec(),
    );
    files.insert("manifest.jcs.json".into(), bytes);
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        archive.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )?;
        archive.write_all(&data)?;
    }
    let bytes = archive.finish()?.into_inner();
    release.digest = sha(&bytes);
    release.request["archive"] = json!(STANDARD.encode(&bytes));
    let target = release.request["target"]
        .as_str()
        .ok_or("missing release target")?
        .to_string();
    let meta = &mut release.request["metadata"];
    let signed = |v: &Value| -> TestResult<Value> {
        Ok(serde_json::from_str::<Value>(v.as_str().ok_or("missing signed release metadata")?)?["signed"].clone())
    };
    let mut delegated = signed(&meta["delegated"][1])?;
    delegated["version"] = json!(revision);
    delegated["targets"][target] = json!({"length":bytes.len(),"hashes":{"sha256":release.digest}});
    let raw = envelope(
        delegated,
        &[("ru-delegation-ops", &SigningKey::from_bytes(&[24; 32]))],
    )?;
    let link = |s: &str| json!({"version":revision,"length":s.len(),"hashes":{"sha256":sha(s.as_bytes())}});
    let signer = SigningKey::from_bytes(&[21; 32]);
    meta["delegated"][1] = json!(raw);
    let mut snapshot = signed(&meta["snapshot"])?;
    snapshot["version"] = json!(revision);
    snapshot["meta"]["ru-publisher.json"] = link(&raw);
    let raw = envelope(snapshot, &[("a", &signer)])?;
    meta["snapshot"] = json!(raw);
    let mut timestamp = signed(&meta["timestamp"])?;
    timestamp["version"] = json!(revision);
    timestamp["meta"]["snapshot.json"] = link(&raw);
    meta["timestamp"] = json!(envelope(timestamp, &[("a", &signer)])?);
    let mut export = signed(&meta["export"])?;
    export["targetSha256"] = json!(release.digest);
    meta["export"] = json!(envelope(export, &[("a", &signer)])?);
    Ok(())
}

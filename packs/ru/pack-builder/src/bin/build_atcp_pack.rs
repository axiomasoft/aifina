//! Rebuild development-channel archives and their joint, offline TUF repository.
//! Run with --pack ru|ae [--verify-reproducible] from any working directory.
#![forbid(unsafe_code)]

use aifina_core::{canonicalize_jcs_bytes, scan_json_strict};
use aifina_parser_sandbox::atcp_archive::read_pack;
use aifina_tax::{
    application::trust::{BundleMetadata, TrustState},
    domain::pack::Archive,
};
use ed25519_dalek::{Signer, SigningKey};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    io::{Cursor, Write},
    path::{Component, Path, PathBuf},
};
use zip::{CompressionMethod, DateTime, ZipWriter, write::SimpleFileOptions};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
struct Recipe {
    manifest: Value,
    sources: BTreeMap<String, String>,
}

/// These keys are public CI fixtures. Only the development channel is supported.
fn dev_key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn checked_path(raw: &str) -> Result<&Path> {
    let p = Path::new(raw);
    if p.as_os_str().is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("invalid relative pack path".into());
    }
    Ok(p)
}
fn build(dir: &Path, recipe: Recipe) -> Result<Archive> {
    let mut manifest = recipe.manifest;
    if manifest["channel"] != "development" {
        return Err("only development releases may use fixture keys".into());
    }
    let mut files = BTreeMap::new();
    let mut inventory = Vec::new();
    for (name, src) in recipe.sources {
        checked_path(&name)?;
        let path = dir.join(checked_path(&src)?);
        if !path.canonicalize()?.starts_with(dir.canonicalize()?) {
            return Err("source escapes pack".into());
        }
        let mut bytes = fs::read(path)?;
        if name.ends_with(".json") {
            scan_json_strict(&bytes)?;
            bytes = canonicalize_jcs_bytes(&serde_json::from_slice::<Value>(&bytes)?)?;
        }
        inventory.push(json!({"path":name,"size_bytes":bytes.len(),"sha256":sha(&bytes)}));
        files.insert(name, bytes);
    }
    manifest["files"] = json!(inventory);
    let canonical = canonicalize_jcs_bytes(&manifest)?;
    files.insert(
        "manifest.jcs.sig".into(),
        dev_key(21).sign(&canonical).to_bytes().to_vec(),
    );
    files.insert("manifest.jcs.json".into(), canonical);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        zip.start_file(name, options)?;
        zip.write_all(&data)?;
    }
    let bytes = zip.finish()?.into_inner();
    let data = read_pack(&bytes)?;
    let archive = Archive {
        bytes,
        files: data.files,
        manifest: data.manifest,
        signature: data.signature,
        module: None,
    };
    if manifest["packKind"] == "federal_base" {
        archive.parse()?;
    }
    Ok(archive)
}

fn envelope(signed: Value, signers: &[u8]) -> Result<String> {
    let bytes = canonicalize_jcs_bytes(&signed)?;
    let signatures = signers
        .iter()
        .map(|n| {
            json!({
                "keyid":n.to_string(),"sig":hex::encode(dev_key(*n).sign(&bytes).to_bytes())
            })
        })
        .collect::<Vec<_>>();
    Ok(String::from_utf8(canonicalize_jcs_bytes(
        &json!({"signed":signed,"signatures":signatures}),
    )?)?)
}
fn file_meta(bytes: &[u8]) -> Value {
    json!({"length":bytes.len(),"hashes":{"sha256":sha(bytes)}})
}
fn role_link(raw: &str) -> Value {
    let mut v = file_meta(raw.as_bytes());
    v["version"] = json!(1);
    v
}

struct Repository {
    root: String,
    timestamp: String,
    snapshot: String,
    targets: String,
}
impl Repository {
    fn new(releases: &BTreeMap<String, Archive>) -> Result<Self> {
        let keys=[11,12,13,21,22,23].into_iter().map(|n|(
            n.to_string(),json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":hex::encode(dev_key(n).verifying_key().to_bytes())}})
        )).collect::<BTreeMap<_,_>>();
        let single = |n: &str| json!({"threshold":1,"keyids":[n]});
        let root = envelope(
            json!({"_type":"root","version":1,"expires":"2027-12-03T00:00:00Z","keys":keys,
            "roles":{"root":{"threshold":2,"keyids":["11","12","13"]},"targets":single("21"),"snapshot":single("22"),"timestamp":single("23")}}),
            &[11, 12],
        )?;
        let entries = releases
            .iter()
            .map(|(name, a)| (name, file_meta(&a.bytes)))
            .collect::<BTreeMap<_, _>>();
        let targets = envelope(
            json!({"_type":"targets","version":1,"expires":"2027-03-01T00:00:00Z","targets":entries}),
            &[21],
        )?;
        let snapshot = envelope(
            json!({"_type":"snapshot","version":1,"expires":"2026-12-17T00:00:00Z","meta":{"targets.json":role_link(&targets)}}),
            &[22],
        )?;
        let timestamp = envelope(
            json!({"_type":"timestamp","version":1,"expires":"2026-12-06T00:00:00Z","meta":{"snapshot.json":role_link(&snapshot)}}),
            &[23],
        )?;
        Ok(Self {
            root,
            timestamp,
            snapshot,
            targets,
        })
    }
    fn metadata(&self, archive: &Archive) -> Result<BundleMetadata> {
        let export = envelope(
            json!({"exportedAtUtc":"2026-12-04T00:00:00Z","targetSha256":sha(&archive.bytes)}),
            &[21],
        )?;
        Ok(BundleMetadata {
            roots: vec![],
            timestamp: self.timestamp.clone(),
            snapshot: self.snapshot.clone(),
            targets: self.targets.clone(),
            delegated: None,
            export,
        })
    }
}

fn artifact(path: &Path, bytes: &[u8], verify: bool) -> Result<()> {
    if path.is_symlink() {
        return Err(format!("symlink release artifact: {}", path.display()).into());
    }
    if verify {
        if fs::read(path)? != bytes {
            return Err(format!("release mismatch: {}", path.display()).into());
        }
    } else {
        fs::create_dir_all(path.parent().ok_or("missing output directory")?)?;
        fs::write(path, bytes)?;
    }
    Ok(())
}
fn releases() -> Result<BTreeMap<String, Archive>> {
    let packs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut releases = BTreeMap::new();
    for (c, path) in [("ru", "baseline/releases.json"), ("ae", "releases.json")] {
        let dir = packs.join(c).join("atcp");
        let raw = fs::read(dir.join(path))?;
        scan_json_strict(&raw)?;
        let recipes: Vec<Recipe> = serde_json::from_slice(&raw)?;
        for recipe in recipes {
            let id = recipe.manifest["packId"].as_str().ok_or("missing packId")?;
            let version = recipe.manifest["version"]
                .as_str()
                .ok_or("missing version")?;
            if recipe.manifest["jurisdiction"] != c.to_uppercase()
                || id.contains('/')
                || version.contains('/')
            {
                return Err("invalid release identity".into());
            }
            let name = format!("{version}/{id}.atcp");
            checked_path(&name)?;
            if releases
                .insert(name, build(&packs.join(c), recipe)?)
                .is_some()
            {
                return Err("duplicate release".into());
            }
        }
    }
    Ok(releases)
}

fn inventory(dir: &Path, expected: &BTreeSet<PathBuf>) -> Result<()> {
    if !dir.symlink_metadata()?.is_dir() {
        return Err("invalid release directory".into());
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_dir() && expected.iter().any(|p| p.starts_with(&path) && p != &path)
        {
            inventory(&path, expected)?;
        } else if !item.file_type()?.is_file() || !expected.contains(&path) {
            return Err(format!("unexpected release entry {}", path.display()).into());
        }
    }
    Ok(())
}
fn companion(country: &str, packs: &Path) -> Result<String> {
    let file = if country == "ru" {
        PathBuf::from(
            std::env::var_os("AIFINA_RU_VAT_COMPONENT").ok_or("missing AIFINA_RU_VAT_COMPONENT")?,
        )
    } else {
        PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").ok_or("missing CARGO_TARGET_DIR")?)
            .join("wasm32-wasip2/release/aifina_pack_ae_wasm.wasm")
    };
    let bytes = fs::read(file)?;
    aifina_wasm_host::validate_wasm_policy(&bytes, 16 << 20, true)?;
    let digest = sha(&bytes);
    if country == "ae" && fs::read(packs.join("ae/ae.wasm"))? != bytes {
        return Err(format!("AE detached component differs from build {digest}").into());
    }
    Ok(digest)
}

fn outputs(
    country: &str,
    releases: &BTreeMap<String, Archive>,
    clock: i64,
) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let repo = Repository::new(releases)?;
    let root = TrustState::from_anchor(&repo.root)?;
    let mut files = BTreeMap::new();
    for (name, bytes) in [
        ("root", &repo.root),
        ("targets", &repo.targets),
        ("snapshot", &repo.snapshot),
        ("timestamp", &repo.timestamp),
    ] {
        files.insert(
            PathBuf::from(format!("releases/tuf/{name}.json")),
            bytes.as_bytes().to_vec(),
        );
    }
    for (name, a) in releases {
        let manifest: Value = serde_json::from_slice(&a.manifest)?;
        let meta = repo.metadata(a)?;
        root.verify(&meta, clock, 0, name, &a.bytes, &a.manifest, &a.signature)?;
        if manifest["jurisdiction"] != country.to_uppercase() {
            continue;
        }
        files.insert(PathBuf::from(format!("releases/{name}")), a.bytes.clone());
        files.insert(
            PathBuf::from(format!("releases/{name}.export.json")),
            meta.export.into_bytes(),
        );
        if country == "ae" {
            files.insert("manifest.jcs.json".into(), a.manifest.clone());
            files.insert("manifest.jcs.sig".into(), a.signature.clone());
        }
    }
    Ok(files)
}
fn run(country: &str, verify: bool) -> Result<()> {
    let packs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let releases = releases()?;
    let dir = packs.join(country).join("atcp");
    let files = outputs(country, &releases, jiff::Timestamp::now().as_millisecond())?;
    if verify || dir.join("releases").exists() {
        inventory(
            &dir.join("releases"),
            &files.keys().map(|p| dir.join(p)).collect(),
        )?;
    }
    if verify {
        for (path, data) in &files {
            artifact(&dir.join(path), data, true)?;
        }
    }
    // Generation publishes joint TUF targets. Check the other country's inputs
    // before writing anything, even when only one output tree was requested.
    verify_companion(country, &packs, &releases)?;
    if !verify {
        verify_companion(if country == "ru" { "ae" } else { "ru" }, &packs, &releases)?;
        for (path, data) in files {
            artifact(&dir.join(path), &data, false)?;
        }
    }
    Ok(())
}
fn verify_companion(
    country: &str,
    packs: &Path,
    releases: &BTreeMap<String, Archive>,
) -> Result<()> {
    let digest = companion(country, packs)?;
    let mut count = 0;
    for archive in releases.values() {
        let m: Value = serde_json::from_slice(&archive.manifest)?;
        if m["jurisdiction"] == country.to_uppercase() && m["packKind"] == "federal_base" {
            count += 1;
            if m["wasm_module_sha256"] != digest {
                return Err(format!(
                    "{country} component digest mismatch: built {digest}, pinned {}",
                    m["wasm_module_sha256"]
                )
                .into());
            }
        }
    }
    let expected = if country == "ru" { 3 } else { 1 };
    if count != expected {
        return Err("incorrect federal release count".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "build_atcp_pack/signed_releases.rs"]
mod signed_releases;
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(args.len() == 2 || args.len() == 3 && args[2] == "--verify-reproducible")
        || args[0] != "--pack"
        || !["ae", "ru"].contains(&args[1].as_str())
    {
        return Err("usage: build_atcp_pack --pack ru|ae [--verify-reproducible]".into());
    }
    run(&args[1], args.len() == 3)
}

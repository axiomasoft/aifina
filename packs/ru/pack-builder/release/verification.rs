//! Read-only verification of the signed RU release data and its external WASI component.

use std::{collections::BTreeSet, error::Error};

use aifina_core::{canonicalize_jcs_bytes, scan_json_strict};
use aifina_pack_ru_pack_builder::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
};
use aifina_wasm_host::validate_wasm_policy;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct File {
    path: String,
    size_bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Release {
    files: Vec<File>,
    wasm_module_sha256: String,
}

/// Authenticates the publisher, the exact canonical manifest and every inventoried file.
pub(super) fn verified_component_digest() -> Result<String, Box<dyn Error>> {
    verify_release_archive(
        RU_PACK_PUBLISHER_PUBKEY_HEX,
        BUNDLED_MANIFEST_JCS.as_bytes(),
        BUNDLED_MANIFEST_SIG,
        &bundled_archive(None),
    )
}

/// Verifies publisher signature, canonical manifest, and per-file SHA-256 inventory.
pub(super) fn verify_release_archive(
    pubkey_hex: &str,
    source: &[u8],
    signature: &[u8],
    archive: &aifina_tax::domain::pack::Archive,
) -> Result<String, Box<dyn Error>> {
    let mut key = [0; 32];
    hex::decode_to_slice(pubkey_hex, &mut key)?;
    VerifyingKey::from_bytes(&key)?.verify_strict(source, &Signature::from_slice(signature)?)?;
    scan_json_strict(source)?;
    let raw: serde_json::Value = serde_json::from_slice(source)?;
    if canonicalize_jcs_bytes(&raw)? != source {
        return Err("publisher manifest is not RFC 8785 canonical JSON".into());
    }
    let release: Release = serde_json::from_value(raw)?;
    let mut verified = BTreeSet::new();
    for file in &release.files {
        let bytes = archive
            .files
            .get(&file.path)
            .ok_or("missing inventoried file")?;
        if !verified.insert(&file.path)
            || u64::try_from(bytes.len())? != file.size_bytes
            || hex::encode(Sha256::digest(bytes)) != file.sha256
        {
            return Err(format!("invalid inventory entry '{}'", file.path).into());
        }
        if file.path.ends_with(".json") {
            scan_json_strict(bytes)?;
        }
    }
    if archive.files.len() != verified.len() {
        return Err("archive contains an undeclared file".into());
    }
    let mut digest = [0; 32];
    hex::decode_to_slice(&release.wasm_module_sha256, &mut digest)?;
    Ok(release.wasm_module_sha256)
}

/// Requires the precise component named by the authenticated manifest and the zero-float WASI policy.
pub(super) fn verify_published_component(bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let expected = verified_component_digest()?;
    let actual = hex::encode(Sha256::digest(bytes));
    if actual != expected {
        return Err(format!(
            "published component digest mismatch: the signed RU manifest pins {expected} but the \
             built component is {actual}; the publisher key holder must re-sign the manifest pin \
             (wasm_module_sha256) for the `ru-wasm-component` CI artifact (QUALITY-PROPOSALS.md, \
             proposal 21)"
        )
        .into());
    }
    validate_wasm_policy(bytes, 16 << 20, true)?;
    bundled_archive(None).parse()?;
    Ok(())
}

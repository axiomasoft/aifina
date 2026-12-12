//! Read-only verification of the signed RU release data and its external WASI component.

use std::error::Error;

use aifina_pack_ru_pack_builder::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
    verify_release_archive,
};
use aifina_wasm_host::validate_wasm_policy;
use sha2::{Digest, Sha256};

/// Authenticates the publisher, the exact canonical manifest and every inventoried file.
pub(super) fn verified_component_digest() -> Result<String, Box<dyn Error>> {
    verify_release_archive(
        RU_PACK_PUBLISHER_PUBKEY_HEX,
        BUNDLED_MANIFEST_JCS.as_bytes(),
        BUNDLED_MANIFEST_SIG,
        &bundled_archive(None),
    )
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

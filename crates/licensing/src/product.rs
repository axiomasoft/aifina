//! Product-scoped `.axlic` verification over the unified `erp_sdk_licensing` (`v1` / `v1.1`) codec.
use crate::{
    AxlicSchemaValidator, AxlicVerifyOptions, TrustedKeyRing, VerifiedAxlicEnvelope,
    parse_and_verify_axlic_with_options,
};
use aifina_core::{ProblemDetails, TenantId};

/// Verify the installed product `.axlic` envelope directly (preserving full v1.1 fields and `Option<u32>` quotas).
pub fn verify_installed_axlic(
    raw: &str,
    keys: &TrustedKeyRing,
    validator: Option<&AxlicSchemaValidator>,
) -> Result<VerifiedAxlicEnvelope, ProblemDetails> {
    let options = if std::env::var("AIFINA_ALLOW_LEGACY_AXLIC_V1").as_deref() == Ok("1") {
        AxlicVerifyOptions::for_product_with_legacy_v1(crate::PRODUCT_CODE)
    } else {
        AxlicVerifyOptions::for_product(crate::PRODUCT_CODE)
    };
    let signed = parse_and_verify_axlic_with_options(raw, keys, validator, options)?;
    TenantId::parse(&signed.envelope.payload.account_id).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "Invalid entitlement envelope",
        )
        .with_status(403)
    })?;
    Ok(signed)
}

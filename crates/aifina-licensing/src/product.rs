//! Bridge the signed v1.1 wire representation to the workspace's v1 state machine.
//! Preserve the original JCS and digest for persistence and all subsequent verification.
use crate::{AxlicSchemaValidator, TrustedKeyRing, VerifiedAxlicEnvelope, versioned};
use aifina_core::{ProblemDetails, TenantId};
use serde_json::Value;

/// Verify the installed product before projecting fields into the v1 evaluator.
pub fn verify_installed_axlic(
    raw: &str,
    keys: &TrustedKeyRing,
    validator: Option<&AxlicSchemaValidator>,
) -> Result<VerifiedAxlicEnvelope, ProblemDetails> {
    let invalid = || {
        ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "Invalid entitlement envelope",
        )
        .with_status(403)
    };
    aifina_core::scan_json_strict(raw.as_bytes()).map_err(|_| invalid())?;
    let mut root: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    let kid = root["keyId"].as_str().ok_or_else(invalid)?;
    let mut ring = versioned::TrustedKeyRing::empty();
    ring.insert(kid, *keys.get(kid).ok_or_else(invalid)?);
    let options = if std::env::var("AIFINA_ALLOW_LEGACY_AXLIC_V1").as_deref() == Ok("1") {
        versioned::AxlicVerifyOptions::for_product_with_legacy_v1(crate::PRODUCT_CODE)
    } else {
        versioned::AxlicVerifyOptions::for_product(crate::PRODUCT_CODE)
    };
    let signed = versioned::parse_and_verify_axlic_with_options(raw, &ring, None, options)
        .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(e.status))?;
    TenantId::parse(&signed.envelope.payload.account_id).map_err(|_| invalid())?;
    if validator.is_some_and(|v| !v.is_valid(&root)) {
        return Err(invalid());
    }
    let payload = &mut root["payload"];
    for (path, fields) in [
        ("", &["productCode", "edition"][..]),
        (
            "/planeAInstance",
            &[
                "hubIdentityPubKey",
                "onlineLeaseUntil",
                "activationHoldUntil",
                "rebindLineageParent",
            ],
        ),
        ("/planeCTariffler", &["scopeKey", "scopeAttrs"]),
        (
            "/planeCTariffler/quotas",
            &["maxActiveVenues", "extraQuotas", "productLimits"],
        ),
    ] {
        let obj = payload
            .pointer_mut(path)
            .and_then(Value::as_object_mut)
            .ok_or_else(invalid)?;
        for field in fields {
            obj.remove(*field);
        }
    }
    let quotas = &mut payload["planeCTariffler"]["quotas"];
    for key in ["maxActiveOrgs", "maxConcurrentSeats"] {
        if quotas[key].is_null() {
            quotas[key] = u32::MAX.into();
        }
    }
    Ok(VerifiedAxlicEnvelope {
        envelope: serde_json::from_value(root).map_err(|_| invalid())?,
        payload_jcs_bytes: signed.payload_jcs_bytes,
        payload_sha256_hex: signed.payload_sha256_hex,
        envelope_jcs: signed.envelope_jcs,
    })
}

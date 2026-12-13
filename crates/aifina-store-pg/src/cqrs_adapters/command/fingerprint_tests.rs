use super::*;

#[test]
fn borrowed_fingerprint_keeps_the_canonical_digest() -> Result<(), aifina_core::JcsError> {
    for payload in [
        json!(null),
        json!({"memo":"υπέρ / оплатить 🧾","money":{"minor":"999999999999999","currency":"EUR"},"nested":[true,null,"line\nbreak"]}),
    ] {
        let fingerprint = Fingerprint {
            command_key: "example.post",
            org_id: "org_01J00000000000000000000001",
            payload: &payload,
        };
        let previous = json!({"commandKey":fingerprint.command_key,"orgId":fingerprint.org_id,"payload":payload});
        assert_eq!(
            canonicalize_jcs_string(&fingerprint)?,
            canonicalize_jcs_string(&previous)?
        );
        assert_eq!(jcs_sha256_hex(&fingerprint)?, jcs_sha256_hex(&previous)?);
    }
    Ok(())
}

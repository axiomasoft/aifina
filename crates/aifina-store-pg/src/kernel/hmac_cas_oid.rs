//! Leak-free per-tenant `HMAC-SHA256(tenant_cas_salt, content_or_digest)` CAS Object IDs.
//!
//! Prevents cross-tenant content-existence oracle leaks: two tenants uploading identical files
//! produce completely independent 64-hex CAS OIDs scoped under `t/{tenant_id}/<first2>/<cas_oid>`.

use aifina_core::{PrefixedUlid, ProblemDetails};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Canonical lowercase hex length of a per-tenant HMAC-SHA256 CAS OID (`64` chars).
pub const CAS_OID_HEX_LEN: usize = 64;

const TENANT_SALT_DOMAIN: &[u8] = b"AIFINA_TENANT_CAS_SALT_V1:";
const CAS_OID_DOMAIN: &[u8] = b"AIFINA_TENANT_CAS_OID_V1:";

/// Derives a deterministic 32-byte per-tenant CAS salt from a master/instance key and `tenant_id`.
#[must_use]
pub fn derive_tenant_cas_salt(master_key: &[u8; 32], tenant_id: &str) -> [u8; 32] {
    let mut mac = match HmacSha256::new_from_slice(master_key) {
        Ok(m) => m,
        Err(_) => return [0u8; 32],
    };
    mac.update(TENANT_SALT_DOMAIN);
    mac.update(tenant_id.as_bytes());
    mac.finalize().into_bytes().into()
}

/// Computes the leak-free per-tenant CAS OID `HMAC-SHA256(tenant_cas_salt, content_bytes)`.
#[must_use]
pub fn compute_tenant_cas_oid(tenant_cas_salt: &[u8; 32], content_bytes: &[u8]) -> String {
    let mut mac = match HmacSha256::new_from_slice(tenant_cas_salt) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    mac.update(CAS_OID_DOMAIN);
    mac.update(content_bytes);
    hex::encode(mac.finalize().into_bytes())
}

/// Builds the canonical tenant-isolated CAS object storage key `t/{tenant_id}/{first2}/{cas_oid}`.
pub fn tenant_cas_object_path(tenant_id: &str, cas_oid: &str) -> Result<String, ProblemDetails> {
    PrefixedUlid::parse_with_prefix("ten", tenant_id).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid tenant_id for CAS object path",
        )
    })?;
    if cas_oid.len() != CAS_OID_HEX_LEN || !cas_oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid HMAC-SHA256 CAS OID: expected 64 hex chars",
        ));
    }
    let clean = cas_oid.to_ascii_lowercase();
    Ok(format!("t/{tenant_id}/{}/{clean}", &clean[..2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_bytes_produce_distinct_hmac_cas_oids_per_tenant()
    -> Result<(), Box<dyn std::error::Error>> {
        let master = [0x21u8; 32];
        let salt_a = derive_tenant_cas_salt(&master, "ten_01J00000000000000000000001");
        let salt_b = derive_tenant_cas_salt(&master, "ten_01J00000000000000000000002");
        let oid_a = compute_tenant_cas_oid(&salt_a, b"identical-secret-invoice-pdf");
        let oid_b = compute_tenant_cas_oid(&salt_b, b"identical-secret-invoice-pdf");
        assert_eq!(oid_a.len(), CAS_OID_HEX_LEN);
        assert_eq!(oid_b.len(), CAS_OID_HEX_LEN);
        assert_ne!(oid_a, oid_b, "cross-tenant CAS OIDs must never collide");

        let path = tenant_cas_object_path("ten_01J00000000000000000000001", &oid_a)?;
        assert!(path.starts_with("t/ten_01J00000000000000000000001/"));
        assert!(path.ends_with(&oid_a));
        Ok(())
    }
}

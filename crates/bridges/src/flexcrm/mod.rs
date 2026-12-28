//! Isolated FlexCRM sibling profile (thin Layer-1 adapter over `axioma-integrations`).
use crate::sibling::SiblingPolicy;
use erp_sdk_integrations::facts::FactTopic;
/// External identity namespace.
pub const EXTERNAL_SYSTEM: &str = "FLEXCRM";
/// Trusted launch issuer.
pub const ISSUER: &str = "urn:axioma:flexcrm";
/// Historical header understood by external adapters.
pub const LEGACY_TOKEN_HEADER: &str = "X-Flex-Sibling-Token";
/// Canonical fact topic emitted by deal milestone events from this profile.
pub const CANONICAL_DEAL_TOPIC: FactTopic = FactTopic::CrmDealMilestoneReached;
/// Launch policy for this integration.
pub fn policy() -> SiblingPolicy {
    SiblingPolicy {
        allowed_issuers: vec![ISSUER.to_owned()],
        ..SiblingPolicy::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sibling::{SiblingJwsHeader, verify};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer, SigningKey};
    use aifina_core::canonicalize_jcs_bytes;
    use serde_json::json;

    #[test]
    fn legacy_epoch_is_admitted_by_the_configured_issuer_policy() {
        let header = SiblingJwsHeader {
            alg: "EdDSA".into(),
            crv: "Ed25519".into(),
            kid: "launch".into(),
            typ: "axioma.sibling+jwt".into(),
        };
        let claims = json!({
            "iss": ISSUER, "aud": "urn:axioma:aifina", "jti": "launch-one", "iat": 100, "exp": 145,
            "account_id": "01963a80-7c10-7000-8000-112233445566",
            "company_id": "01963a80-7c10-7000-8000-aabbccddeeff",
            "subject_id": "01963a80-7c10-7000-8000-998877665544",
            "active_role_id": "auditor", "actor_kind": "human", "crm_policy_epoch": 17,
            "aifina_policy_epoch": 1
        });
        let encode = |bytes| URL_SAFE_NO_PAD.encode(bytes);
        let payload = format!(
            "{}.{}",
            encode(canonicalize_jcs_bytes(&header).unwrap()),
            encode(canonicalize_jcs_bytes(&claims).unwrap())
        );
        let signer = SigningKey::from_bytes(&[9; 32]);
        let token = format!(
            "{payload}.{}",
            URL_SAFE_NO_PAD.encode(signer.sign(payload.as_bytes()).to_bytes())
        );
        let keys = [("launch".into(), signer.verifying_key())].into();
        assert!(verify(&token, &keys, &SiblingPolicy::default(), 110).is_err());
        let launch = verify(&token, &keys, &policy(), 110).unwrap();
        assert_eq!(launch.claims().sibling_policy_epoch, 17);
    }
}

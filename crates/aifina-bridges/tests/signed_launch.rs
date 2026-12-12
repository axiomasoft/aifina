//! Signed launch profile and key rotation.
#[path = "support/launch.rs"]
mod launch;
use aifina_bridges::{flexcrm, sibling::verify};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use serde_json::json;

#[test]
fn conflicting_minimum_aliases_fail_closed() {
    let mut c = claims("conflict", 100);
    c["iss"] = json!(flexcrm::ISSUER);
    c["aifina_epoch_min"] = json!(41);
    c["target_epoch_min"] = json!(43);
    let keys = [(
        "old".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    )]
    .into();
    let err = verify(&sign("old", 7, &c).unwrap(), &keys, &flexcrm::policy(), 100)
        .err()
        .expect("two minimum epochs");
    assert_eq!(err.code, "axioma.auth.unauthenticated");
}

#[test]
fn profile_admits_only_current_keys_and_trusted_issuer() {
    type KeyRing = &'static [(&'static str, u8)];
    const EXPECT: &[(KeyRing, &str, u8, bool)] = &[
        (&[("old", 7)], "old", 7, true),
        (&[("old", 7)], "new", 8, false),
        (&[("old", 7), ("new", 8)], "old", 7, true),
        (&[("old", 7), ("new", 8)], "new", 8, true),
        (&[("new", 8)], "old", 7, false),
        (&[("new", 8)], "new", 8, true),
        (&[("new", 8)], "unknown", 8, false),
        (&[("new", 8)], "new", 7, false),
    ];
    for &(ring, kid, seed, allowed) in EXPECT {
        let keys = ring
            .iter()
            .map(|&(id, key)| {
                (
                    id.to_owned(),
                    SigningKey::from_bytes(&[key; 32]).verifying_key(),
                )
            })
            .collect();
        let mut c = claims("profile", 100);
        c["iss"] = json!(flexcrm::ISSUER);
        c.as_object_mut().unwrap().remove("sibling_policy_epoch");
        c["crm_policy_epoch"] = json!(17);
        c["target_policy_epoch"] = json!(42);
        let token = sign(kid, seed, &c).unwrap();
        let result = verify(&token, &keys, &flexcrm::policy(), 110);
        if allowed {
            let launch = result.unwrap();
            assert_eq!(launch.claims().sibling_policy_epoch, 17);
            assert_eq!(launch.claims().aifina_policy_epoch, Some(42));
            launch.check_epoch(42).unwrap();
            assert_eq!(
                launch.check_epoch(43).unwrap_err().code,
                "axioma.auth.policy_epoch_stale"
            );
            assert_eq!(
                verify(&token, &keys, &Default::default(), 110)
                    .err()
                    .unwrap()
                    .code,
                "axioma.auth.unauthenticated"
            );
        } else {
            assert_eq!(result.err().unwrap().code, "axioma.auth.unauthenticated");
        }
    }
}

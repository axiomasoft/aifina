use super::*;

#[test]
fn tuf_root_policy_rejects_2of2_duplicate_keys_and_non_ed25519_delegated_roles()
-> Result<(), String> {
    let r1 = TufEd25519Key::from_seed(0x01)?;
    let r2 = TufEd25519Key::from_seed(0x02)?;
    let r3 = TufEd25519Key::from_seed(0x03)?;
    let ts = TufEd25519Key::from_seed(0x04)?;
    let sn = TufEd25519Key::from_seed(0x05)?;
    let tg = TufEd25519Key::from_seed(0x06)?;
    let expires = Timestamp::from_second(Timestamp::now().as_second() + 86_400)
        .map_err(|e| e.to_string())?
        .to_string();

    // 1. 2-of-2 root (only 2 distinct root keys) MUST be rejected.
    let root_2of2 = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &ts.key_id: ts.key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ts.key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_2of2: tough::schema::Root =
        serde_json::from_value(root_2of2).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_2of2),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    // 2. Duplicate root keyids (`[r1, r2, r2]`) MUST NOT bypass 2-of-3 distinct key requirement.
    let root_dup = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &ts.key_id: ts.key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id, r2.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ts.key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_dup: tough::schema::Root =
        serde_json::from_value(root_dup).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_dup),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    // 3. Non-Ed25519 key (ECDSA) used by timestamp/snapshot/targets MUST be rejected!
    let ecdsa_key_json = json!({
        "keytype": "ecdsa-sha2-nistp256",
        "keyval": {
            "public": "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==\n-----END PUBLIC KEY-----\n"
        },
        "scheme": "ecdsa-sha2-nistp256"
    });
    let parsed_ecdsa_key: tough::schema::key::Key =
        serde_json::from_value(ecdsa_key_json.clone()).map_err(|e| e.to_string())?;
    let ecdsa_key_id = hex::encode(parsed_ecdsa_key.key_id().map_err(|e| e.to_string())?);
    let root_ecdsa_ts = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &r3.key_id: r3.key_json,
            &ecdsa_key_id: ecdsa_key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id, r3.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ecdsa_key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_ecdsa: tough::schema::Root =
        serde_json::from_value(root_ecdsa_ts).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_ecdsa),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));
    Ok(())
}

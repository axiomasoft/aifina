use super::*;

pub(super) async fn assert_token_bounds(
    org: &OrgId,
    token_sk: &SigningKey,
    now_ms: i64,
    keys: &BTreeMap<String, ed25519_dalek::VerifyingKey>,
) -> Result<(), String> {
    let bad_ttl = RuntimeAuthorityTokenPayloadV1 {
        version: aifina_store_pg::authority::RUNTIME_AUTHORITY_VERSION.to_owned(),
        kid: "kid_main".to_owned(),
        org_id: org.as_str().to_owned(),
        pod_id: "pod_1".to_owned(),
        placement_epoch: "1".to_owned(),
        origin_lineage_id: "lin_orig".to_owned(),
        lineage_id: "lin_orig".to_owned(),
        expected_writer_epoch: "1".to_owned(),
        high_water_effect_seq: "0".to_owned(),
        issued_at_utc_ms: now_ms.to_string(),
        expires_at_utc_ms: (now_ms + 181_000).to_string(),
    };
    assert!(
        RuntimeAuthorityTokenV1::sign(bad_ttl.clone(), token_sk).is_err(),
        "TTL > 180s MUST be rejected"
    );

    let mut good_pl = bad_ttl;
    good_pl.expires_at_utc_ms = (now_ms + 120_000).to_string();
    let tok = RuntimeAuthorityTokenV1::sign(good_pl, token_sk)?;
    assert!(tok.verify(keys, now_ms).is_ok());
    assert!(
        tok.verify(keys, now_ms - 1).is_err(),
        "issued > now MUST fail"
    );
    assert!(
        tok.verify(keys, now_ms + 120_000).is_err(),
        "now >= expires MUST fail"
    );
    assert!(
        tok.verify(&BTreeMap::new(), now_ms).is_err(),
        "untrusted kid MUST fail"
    );
    Ok(())
}

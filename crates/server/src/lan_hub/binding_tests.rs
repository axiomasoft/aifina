use super::{
    Result, key,
    pairing::check_host_and_origin,
    tls_spki_binding::{SignedBinding, issue},
};

#[test]
fn reject_substituted_leaf_wrong_hub_or_expired_pin() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let identity = key(dir.path(), "identity", true)?;
    let public = identity.verifying_key();
    let host = "office.test";
    let hub = "inst_01J00000000000000000000001";
    let (_, signed) = issue(dir.path(), hub, host, &identity, 100)?;
    let (_, foreign) = issue(other.path(), hub, host, &identity, 100)?;
    let verify = |b: &SignedBinding, id: &str, now| {
        b.client(id, &public, host, ([127, 0, 0, 1], 8443).into(), now)
    };
    verify(&signed, hub, 101)?;
    assert!(verify(&signed, hub, 31536100).is_err());
    assert!(verify(&signed, "inst_01J00000000000000000000002", 101).is_err());
    let mut doc = serde_json::to_value(signed)?;
    doc["certificate"] = serde_json::to_value(foreign)?["certificate"].take();
    assert!(verify(&serde_json::from_value(doc)?, hub, 101).is_err());
    Ok(())
}

#[test]
fn reconnect_with_new_dhcp_address_without_reinstalling_root() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity = key(dir.path(), "identity", true)?;
    let public = identity.verifying_key();
    let host = "office.test";
    let hub = "inst_01J00000000000000000000001";
    let (_, signed) = issue(dir.path(), hub, host, &identity, 100)?;
    // Initial connection and reconnect after DHCP address change reuse the same signed leaf.
    signed.client(hub, &public, host, ([192, 168, 1, 10], 8443).into(), 101)?;
    signed.client(hub, &public, host, ([192, 168, 1, 42], 8443).into(), 200)?;
    Ok(())
}

#[test]
fn reject_dns_rebinding_host_and_origin_mismatch() {
    let host = "office.test";
    let portal = Some("https://portal.example.com");
    assert_eq!(
        check_host_and_origin(Some("office.test:8443"), None, host, portal),
        Ok(())
    );
    assert_eq!(
        check_host_and_origin(
            Some("OFFICE.TEST"),
            Some("https://office.test:8443"),
            host,
            portal
        ),
        Ok(())
    );
    assert_eq!(
        check_host_and_origin(
            Some("office.test"),
            Some("https://portal.example.com"),
            host,
            portal
        ),
        Ok(())
    );
    assert_eq!(
        check_host_and_origin(None, None, host, portal),
        Err((403, "LAN_HOST_MISSING"))
    );
    assert_eq!(
        check_host_and_origin(Some("evil.example"), None, host, portal),
        Err((403, "LAN_HOST_MISMATCH"))
    );
    assert_eq!(
        check_host_and_origin(
            Some("office.test"),
            Some("https://evil.example"),
            host,
            portal
        ),
        Err((403, "LAN_ORIGIN_MISMATCH"))
    );
    assert_eq!(
        check_host_and_origin(
            Some("office.test"),
            Some("http://office.test"),
            host,
            portal
        ),
        Err((403, "LAN_ORIGIN_MISMATCH"))
    );
}

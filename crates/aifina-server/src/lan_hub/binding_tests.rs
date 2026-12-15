use super::{
    Result, key,
    tls_spki_binding::{SignedBinding, issue},
};

#[test]
fn reject_substituted_leaf_wrong_hub_or_expired_pin() -> Result<()> {
    #[expect(
        deprecated,
        reason = "exercise the server's configured rustls ring provider"
    )]
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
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

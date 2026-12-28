//! Unmodified Tariffler tests/Fixtures/Axlic vectors.
use crate::{
    AxlicVerifyOptions, TrustedKeyRing, parse_and_verify_axlic_for_product,
    parse_and_verify_axlic_with_options, verify_installed_axlic,
};

#[test]
fn signed_issuer_products() -> Result<(), Box<dyn std::error::Error>> {
    let keys = include_str!("golden/keys.json");
    let ring = TrustedKeyRing::from_json_str(keys)?;
    let host = TrustedKeyRing::from_json_str(keys)?;
    for (raw, orgs, seats, sha) in [
        (
            include_str!("golden/shared.axlic"),
            Some(10),
            Some(2),
            "d2399ce50b671b0e55f0578bd4848f58b8f1dbccdf9f4a7e5330ec303a787395",
        ),
        (
            include_str!("golden/enterprise.axlic"),
            None,
            Some(50),
            "a5f2640c6a0da883e2c3d4d7a15f81156ae7a61438154ab8571954544ba1f070",
        ),
    ] {
        let verified = parse_and_verify_axlic_for_product(raw, &ring, None, "aifina")?;
        let q = verified.envelope.payload.plane_c_tariffler.quotas;
        assert_eq!((q.max_active_orgs, q.max_concurrent_seats), (orgs, seats));
        assert_eq!(
            verify_installed_axlic(raw, &host, None)?.payload_sha256_hex,
            sha
        );
        assert_eq!(
            parse_and_verify_axlic_for_product(raw, &ring, None, "other")
                .expect_err("foreign product")
                .status,
            403
        );
    }
    let legacy = include_str!("golden/legacy.axlic");
    let compat = AxlicVerifyOptions::for_product_with_legacy_v1("aifina");
    assert!(parse_and_verify_axlic_for_product(legacy, &ring, None, "aifina").is_err());
    parse_and_verify_axlic_with_options(legacy, &ring, None, compat)?;
    assert!(
        parse_and_verify_axlic_with_options(
            include_str!("golden/missing-product.axlic"),
            &ring,
            None,
            compat
        )
        .is_err()
    );
    Ok(())
}

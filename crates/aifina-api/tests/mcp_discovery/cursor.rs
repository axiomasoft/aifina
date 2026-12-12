use super::*;
use aifina_api::mcp::pagination::{JcsBudget, PageError, SafePageBuilder};
use aifina_core::{OrgId, TenantId, canonicalize_jcs_bytes};

#[test]
fn continuation_authenticates_the_entire_listing_scope() {
    let (state, mut ctx) = owner().unwrap();
    let mut snap = state.authz.compile_snapshot_for_ctx(&ctx, 1).unwrap();
    ctx.tenant_id = TenantId::parse("ten_01J00000000000000000000001").unwrap();
    ctx.org_id = OrgId::parse("org_01J00000000000000000000002").unwrap();
    ctx.session_id = SessionId::parse("ses_01J00000000000000000000003").unwrap();
    snap.catalog_merkle_root = "ab".repeat(32);
    let key = [8; 32];
    let builder = SafePageBuilder::for_listing(&key, &ctx, &snap, false, "ledger").unwrap();
    // Independently calculated HMAC-SHA256 vector over the six-element JCS scope and "a".
    let token = "YQ.CSekl2reaKc863Cv-ABtqAUmUDvEKJgSETBwqgWLiBQ";
    let expected =
        br#"{"nextCursor":"YQ.CSekl2reaKc863Cv-ABtqAUmUDvEKJgSETBwqgWLiBQ","tools":["a"]}"#;
    let payload = "é".repeat(393_209);
    let entries = [payload.as_str(), "a"];
    for _ in 0..2 {
        let page = builder.build(&entries, |s| s, None).unwrap();
        assert_eq!(canonicalize_jcs_bytes(&page).unwrap(), expected);
    }
    let next = builder.build(&entries, |s| s, Some(token)).unwrap();
    assert!(next.next_cursor.is_none());
    assert_eq!(next.tools.len(), 1);
    assert_eq!(canonicalize_jcs_bytes(&next).unwrap().len(), 786_432);
    let invalid = |b: &SafePageBuilder, cursor: &str| {
        assert!(matches!(
            b.build(&["a", "b"], |s| s, Some(cursor)),
            Err(PageError::InvalidCursor)
        ));
    };
    invalid(&builder, "Yg.CSekl2reaKc863Cv-ABtqAUmUDvEKJgSETBwqgWLiBQ");
    invalid(&builder, "YQ.DSekl2reaKc863Cv-ABtqAUmUDvEKJgSETBwqgWLiBQ");
    for broken in ["", "a", "..", "!.*", "YQ."] {
        invalid(&builder, broken);
    }
    assert!(matches!(
        builder.build(&["b"], |s| s, Some(token)),
        Err(PageError::InvalidCursor)
    ));
    assert!(matches!(
        builder.build(&["b", "a", "b"], |s| s, None),
        Err(PageError::DuplicateKey)
    ));
    let mut changed_key = key;
    changed_key[31] ^= 1;
    for (secret, sibling, intent) in [
        (&changed_key, false, "ledger"),
        (&key, true, "ledger"),
        (&key, false, "Ledger"),
    ] {
        invalid(
            &SafePageBuilder::for_listing(secret, &ctx, &snap, sibling, intent).unwrap(),
            token,
        );
    }
    for field in ["tenant", "org", "session"] {
        let mut other = ctx.to_owned();
        match field {
            "tenant" => other.tenant_id = TenantId::from_parts(1, 0, 1),
            "org" => other.org_id = OrgId::from_parts(1, 0, 2),
            _ => other.session_id = SessionId::from_parts(1, 0, 3),
        }
        invalid(
            &SafePageBuilder::for_listing(&key, &other, &snap, false, "ledger").unwrap(),
            token,
        );
    }
    snap.catalog_merkle_root.replace_range(..1, "c");
    invalid(
        &SafePageBuilder::for_listing(&key, &ctx, &snap, false, "ledger").unwrap(),
        token,
    );
}

#[test]
fn utf8_and_json_overhead_count_towards_limits() {
    for (budget, limit) in [
        (JcsBudget::Arguments, 262_144),
        (JcsBudget::Result, 1_048_576),
        (JcsBudget::Event, 2_097_152),
    ] {
        let mut value = "é".repeat((limit - 2) / 2);
        assert_eq!(budget.encode(&value).unwrap().len(), limit);
        value.push('x');
        assert!(matches!(budget.encode(&value),Err(PageError::TooLarge(n)) if n==limit));
    }
    let builder = SafePageBuilder::new(&[1; 32], b"scope").unwrap();
    let oversized = [format!("{}x", "é".repeat(393_209))];
    assert!(matches!(
        builder.build(&oversized, |s| s, None),
        Err(PageError::TooLarge(786_432))
    ));
    let names = ["\u{e000}", "𐀀", "a"];
    let page = builder.build(&names, |s| s, None).unwrap();
    assert_eq!(
        canonicalize_jcs_bytes(&page).unwrap(),
        "{\"tools\":[\"a\",\"𐀀\",\"\u{e000}\"]}".as_bytes()
    );
}

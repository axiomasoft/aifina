use super::*;
use snapshot::{owner, wire};

#[test]
fn signed_page_binds_every_position_and_subscriber_before_releasing_members() {
    let source = SubscriptionSource {
        profile: crate::finbridge::billium::profile(),
        tenant_id: owner().tenant_id,
        tenant_ref: "tenant".into(),
        subscriber_ref: "accounting".into(),
        source: donor(),
    };
    let page = json!({"schema":"billium.accounting.page.v1","afterCursor":"0","throughCursor":"10403",
        "limit":2,"count":2,"facts":[wire(0),wire(1)],"tenantRef":"tenant","subscriberRef":"accounting",
        "installationRef":source.source.installation_ref,"environment":"prod","sellerRef":source.source.seller_ref});
    let verify = |page: &Value| {
        let raw = canonicalize_jcs_bytes(page).unwrap();
        VALIDATOR.admit_page(&source, 0, &raw, &signature(&raw))
    };
    let records = verify(&page).unwrap();
    assert_eq!(
        records
            .iter()
            .map(|r| (r.previous(), r.cursor()))
            .collect::<Vec<_>>(),
        [(0, 10401), (10401, 10403)]
    );
    for (field, v) in [
        ("subscriberRef", json!("other")),
        ("tenantRef", json!("other")),
        ("count", json!(1)),
        ("throughCursor", json!("10401")),
    ] {
        let mut bad = page.clone();
        bad[field] = v;
        assert!(verify(&bad).is_err());
    }
    let mut reversed = page.clone();
    reversed["facts"].as_array_mut().unwrap().reverse();
    assert!(verify(&reversed).is_err());
    let mut tampered = page.clone();
    tampered["facts"][1]["money"]["amount"] = json!("2.00");
    assert!(matches!(verify(&tampered), Err(FactError::Digest)));
}

#[test]
fn authenticate_future_revision_and_preserve_oversized_credits_before_orphan_decision() {
    let admit = |w: Value| {
        let bytes = canonicalize_jcs_bytes(&with_digest(w)).unwrap();
        VALIDATOR.admit_single(&donor(), 0, &bytes, &signature(&bytes))
    };
    let mut credit = wire(3);
    credit.as_object_mut().unwrap().remove("originalFactRef");
    credit["money"]["amount"] = json!("10000000000000.00");
    let overflow = admit(credit.clone()).unwrap();
    let DeliveryRecord::OutsideLedger(fact, _) = overflow.record() else {
        panic!("expected bounded-money refusal")
    };
    assert_eq!(fact.details().money.minor, aifina_core::MAX_GL_MINOR + 1);
    let tx = snapshot::Snapshot::new(fact, snapshot::rule("VAT_22", 22, 122));
    assert!(matches!(project(fact, &tx), Err(ProjectionError::Money(_))));
    credit["specRevision"] = json!("2027-02");
    assert!(matches!(
        admit(credit.clone()).unwrap().record(),
        DeliveryRecord::Opaque(_)
    ));
    credit["cursorSeq"] = json!("-1");
    assert!(admit(credit).is_err());
}

#[test]
fn signed_capture_at_gl_ceiling_plans_both_cash_and_advance_vat() {
    let capture = snapshot::signed(0, "9999999999999.99", |_| {});
    let view = snapshot::Snapshot::new(&capture, snapshot::rule("VAT_22_122", 22, 122));
    let plan = view.plan(&capture);
    let moves: Vec<_> = plan
        .movements
        .iter()
        .map(|m| (m.debit, m.credit, m.amount.minor))
        .collect();
    assert_eq!(
        moves,
        [
            ("51", "62.02", aifina_core::MAX_GL_MINOR),
            ("76.АВ", "68.02", 180_327_868_852_459)
        ]
    );
}

#[test]
fn authenticated_refusal_requires_the_entire_order_and_exact_container_framing() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    let route = SubscriptionSource {
        profile: crate::finbridge::billium::profile(),
        tenant_id: owner().tenant_id,
        tenant_ref: "tenant".into(),
        subscriber_ref: "accounting".into(),
        source: donor(),
    };
    let mut middle = wire(1);
    middle["money"]["amount"] = json!("2.00");
    let mut tail = wire(1);
    tail["cursorSeq"] = json!("10409");
    let mut page = json!(route.envelope("billium.accounting.page.v1"));
    page["afterCursor"] = json!("0");
    page["throughCursor"] = tail["cursorSeq"].clone();
    page["limit"] = json!(3);
    page["count"] = json!(3);
    page["facts"] = json!([wire(0), middle, tail]);
    let signed = |p: &Value, archive: bool, lf: bool| {
        let mut header = p.clone();
        let mut body = aifina_core::canonicalize_jcs_string(p).unwrap();
        let mut manifest = None;
        if archive {
            body = p["facts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| format!("{}\n", aifina_core::canonicalize_jcs_string(f).unwrap()))
                .collect();
            if !lf {
                body.pop();
            }
            header.as_object_mut().unwrap().remove("facts");
            header["schema"] = json!("billium.accounting.archive.v1");
            header["sha256"] = json!(format!("sha256:{:x}", Sha256::digest(body.as_bytes())));
            manifest = Some(URL_SAFE_NO_PAD.encode(canonicalize_jcs_bytes(&header).unwrap()));
        }
        SignedCollection {
            after: 0,
            limit: 3,
            body,
            manifest,
            signature: signature(&canonicalize_jcs_bytes(&header).unwrap()),
        }
    };
    for archive in [false, true] {
        let inspect = |p: &Value| VALIDATOR.inspect_collection(&route, &signed(p, archive, true));
        let members = inspect(&page).unwrap();
        assert!(members[0].delivery.is_ok());
        assert!(matches!(members[1].delivery, Err(FactError::Digest)));
        for (field, value) in [
            ("sourceFactRef", json!(format!("sha256:{}", "a".repeat(64)))),
            ("factType", json!("invalid")),
        ] {
            let mut bad = page.clone();
            bad["facts"][1][field] = value;
            bad["facts"][1] = with_digest(bad["facts"][1].clone());
            let m = inspect(&bad).unwrap();
            assert!(matches!(
                &m[1].delivery,
                Err(FactError::Identity | FactError::Contract(_))
            ));
        }
        for (field, value) in [
            ("tenantRef", json!("other")),
            ("installationRef", json!("other")),
            ("cursorSeq", json!("10400")),
            ("cursorSeq", json!("01")),
        ] {
            let mut bad = page.clone();
            bad["facts"][2][field] = value;
            assert!(inspect(&bad).is_err(), "{field}");
        }
        for (field, value) in [
            ("limit", json!(2)),
            ("count", json!(2)),
            ("afterCursor", json!("1")),
            ("throughCursor", json!("10408")),
        ] {
            let mut bad = page.clone();
            bad[field] = value;
            assert!(inspect(&bad).is_err(), "{field}");
        }
        for sig in [
            "",
            "ed25519;kid=other;sig=broken",
            "two;ed25519;kid=x;sig=x",
        ] {
            let mut bad = signed(&page, archive, true);
            bad.signature = sig.into();
            assert!(VALIDATOR.inspect_collection(&route, &bad).is_err());
        }
    }
    assert!(
        VALIDATOR
            .inspect_collection(&route, &signed(&page, true, false))
            .is_err()
    );
}

#[test]
fn cursor_reader_bounds_historical_numbers_and_requires_canonical_strings() {
    for n in [0, aifina_core::IJSON_MAX_SAFE_INT] {
        assert_eq!(cursor_wire::deserialize(json!(n)).unwrap(), n);
    }
    for n in [0, aifina_core::IJSON_MAX_SAFE_INT + 1, i64::MAX] {
        assert_eq!(cursor_wire::deserialize(json!(n.to_string())).unwrap(), n);
    }
    for v in [
        json!(-1),
        json!(aifina_core::IJSON_MAX_SAFE_INT + 1),
        json!("01"),
        json!("+1"),
        json!("-0"),
        json!("9223372036854775808"),
        Value::Null,
    ] {
        assert!(cursor_wire::deserialize(v).is_err());
    }
}

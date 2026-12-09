use super::*;
use snapshot::{owner, wire};

#[test]
fn signed_page_binds_every_position_and_subscriber_before_releasing_members() {
    let source = SubscriptionSource {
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

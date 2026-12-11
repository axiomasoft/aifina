use super::{snapshot::*, *};
use aifina_core::{CurrencyCode, OrgId};

fn quarantine(result: Result<ProjectionDecision, ProjectionError>, code: &str) {
    assert!(
        matches!(result, Ok(ProjectionDecision::Quarantine(reason)) if reason.as_str() == code),
        "{result:?}"
    );
}

#[test]
fn applied_receipt_is_keyed_by_org_and_reference_and_rechecks_unhashed_hints() {
    let payment = signed(0, "146400", |_| {});
    let rate = rule("VAT_22_122", 22, 122);
    let mut tx = Snapshot::new(&payment, rate);
    let reference = &payment.details().source_fact_ref;
    let receipt = AppliedReceipt::from(&tx.plan(&payment));
    let other = OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap();
    tx.receipts
        .insert((other.clone(), reference.clone()), receipt.clone());
    tx.receipts.insert(
        (tx.scope.org_id.clone(), "other-reference".into()),
        receipt.clone(),
    );
    assert_eq!(
        tx.plan(&payment).economic_digest,
        payment.economic_content_sha256()
    );
    tx.receipts
        .insert((tx.scope.org_id.clone(), reference.clone()), receipt);
    let replay = signed(0, "146400.0000", |w| {
        w["cursorSeq"] = json!("99012");
        w["specRevision"] = json!("2027-01");
    });
    assert!(matches!(
        project(&replay, &tx),
        Ok(ProjectionDecision::NoopAlreadyApplied)
    ));
    let conflict = signed(0, "146401", |_| {});
    quarantine(project(&conflict, &tx), "PAYLOAD_CONFLICT_SAME_FACT_REF");
    let hint = signed(0, "146400", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_10")
    });
    assert_eq!(
        hint.economic_content_sha256(),
        payment.economic_content_sha256()
    );
    quarantine(project(&hint, &tx), "VAT_HINT_MISMATCH");
    tx.scope.org_id = other;
    assert!(matches!(
        project(&payment, &tx),
        Err(ProjectionError::Scope)
    ));
}

#[test]
fn invoice_replay_uses_the_receipts_hints_after_the_advances_are_gone() {
    let invoice = |reverse: bool, code: &str| {
        signed(2, "122000", |w| {
            let refs = w["settledAdvanceRefs"].as_array_mut().unwrap();
            refs[0]["vatRateCode"] = json!(code);
            if reverse {
                refs.reverse();
            }
        })
    };
    let fact = invoice(false, "VAT_5_105");
    let mut tx = Snapshot::new(&fact, rule("VAT_22", 22, 122));
    let first = &fact.details().settled_advance_refs[0];
    tx.advances
        .insert(first.document_key(), rule("VAT_5_105", 5, 105));
    let receipt = AppliedReceipt::from(&tx.plan(&fact));
    tx.receipts.insert(
        (
            tx.scope.org_id.clone(),
            fact.details().source_fact_ref.clone(),
        ),
        receipt,
    );
    tx.advances.clear();
    for replay in [&fact, &invoice(true, "VAT_5_105")] {
        assert!(matches!(
            project(replay, &tx),
            Ok(ProjectionDecision::NoopAlreadyApplied)
        ));
    }
    let wrong = invoice(true, "VAT_22_122");
    assert!(fact.same_economic_content(&wrong));
    quarantine(project(&wrong, &tx), "VAT_HINT_MISMATCH");
}

#[test]
fn missing_parent_and_unknown_version_require_authenticated_source() {
    let credit = signed(3, "12000", |_| {});
    let tx = Snapshot::new(&credit, rule("VAT_20_ARCHIVE_2025", 20, 120));
    quarantine(project(&credit, &tx), "MISSING_ORIGINAL_FACT_REF");

    let decide = |wire: Value, source: &TrustedSource, bad_sig: bool| {
        let bytes = canonicalize_jcs_bytes(&with_digest(wire)).unwrap();
        let sig = signature(if bad_sig { b"wrong" } else { &bytes });
        project_envelope(&VALIDATOR, source, &bytes, &sig, &tx)
    };
    let mut missing = wire(3);
    missing.as_object_mut().unwrap().remove("originalFactRef");
    quarantine(
        decide(missing, &donor(), false),
        "MISSING_ORIGINAL_FACT_REF",
    );
    let mut future = wire(3);
    future["schema"] = json!("billium.accounting.fact.v2");
    quarantine(
        decide(future.clone(), &donor(), false),
        "UNKNOWN_SCHEMA_VERSION",
    );
    for (installation, seller) in [
        ("another", "seller_example_ooo"),
        ("inst_cloud_ru1", "another"),
    ] {
        assert!(matches!(
            decide(future.clone(), &trusted_source(installation, seller), false),
            Err(ProjectionError::Wire(FactError::Untrusted))
        ));
    }
    assert!(matches!(
        decide(future, &donor(), true),
        Err(ProjectionError::Wire(FactError::Signature))
    ));
}

#[test]
fn invalid_nested_vat_hints_and_inadmissible_amounts_cannot_produce_a_plan() {
    let f = signed(2, "122000", |_| {});
    let mut tx = Snapshot::new(&f, rule("VAT_22", 22, 122));
    let wrong = signed(2, "122000", |w| {
        w["settledAdvanceRefs"][0]["vatRateCode"] = json!("VAT_5_105")
    });
    assert!(f.same_economic_content(&wrong));
    quarantine(project(&wrong, &tx), "VAT_HINT_MISMATCH");
    tx.advances.clear();
    quarantine(project(&f, &tx), "MISSING_ORIGINAL_FACT_REF");

    let f = signed(0, "92233720368547758.07", |_| {});
    let mut tx = Snapshot::new(&f, rule("VAT_22_122", 22, 122));
    assert!(matches!(project(&f, &tx), Err(ProjectionError::Money(_))));
    let f = signed(0, "146400", |_| {});
    tx.state.currency = CurrencyCode::USD;
    assert!(matches!(project(&f, &tx), Err(ProjectionError::State(_))));
    tx.state.currency = CurrencyCode::RUB;
    tx.state.target_period.state = aifina_ledger::domain::settlement::PeriodLockState::HardClosed;
    assert!(matches!(project(&f, &tx), Err(ProjectionError::State(_))));
}

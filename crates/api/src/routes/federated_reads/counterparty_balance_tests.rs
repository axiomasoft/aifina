//! Regression tests for `POST /federated/v1/sdui/counterparty-balance` (`C66a`, `Z306`, `Z311`).
//!
//! Explicit neighbor doubles: `StubQuery` (stands in for `fin.open_items` PG read) and
//! `CountingCommandBus` (asserts 0 writes). All requests run through `build_router(state)`.

use super::*;
use crate::{
    build_router,
    routes::federated_reads::test_support::{
        COMPANY_REF, CONTRACT_A, CountingCommandBus, ORG_A, ORG_B, PARTY_A, StubQuery, TOK_FULL,
        TOK_OWNER, TestResult, make_state, post_json,
    },
    wire::WireSignatureInput,
};
use aifina_ports::{QueryPage, SemanticQuery};
use serde_json::json;
use std::sync::{Arc, atomic::AtomicBool, atomic::Ordering};
use aifina_testkit::license::test_signing_key;

const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
const DOC_EUR: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V200";

fn open_item(
    org: &str,
    id: &str,
    doc: &str,
    ccy: &str,
    date: &str,
    open_minor: &str,
    orig_minor: &str,
) -> Value {
    json!({
        "id": id,
        "orgId": org,
        "bookCode": "RSBU",
        "partyId": PARTY_A,
        "contractId": CONTRACT_A,
        "sourceDocumentId": doc,
        "economicDate": date,
        "currency": ccy,
        "openAmount": { "minor": open_minor, "currency": ccy },
        "origAmount": { "minor": orig_minor, "currency": ccy },
        "status": "OPEN",
    })
}

#[tokio::test]
async fn z306_segregates_rub_and_eur_and_discloses_a_and_b() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(|_ctx, req| {
        assert_eq!(req.view_key, OPEN_ITEMS_VIEW);
        Ok(QueryPage {
            data: Value::Array(vec![
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000001",
                    DOC_A,
                    "RUB",
                    "2026-12-10",
                    "300000",
                    "1000000",
                ),
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000002",
                    DOC_B,
                    "RUB",
                    "2026-12-16",
                    "250000",
                    "250000",
                ),
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000003",
                    DOC_EUR,
                    "EUR",
                    "2026-12-15",
                    "1200",
                    "1200",
                ),
                // Foreign org row MUST be filtered out (anti-oracle).
                open_item(
                    ORG_B,
                    "oit_01J00000000000000000000099",
                    DOC_EUR,
                    "EUR",
                    "2026-12-15",
                    "999999",
                    "999999",
                ),
            ]),
            next_cursor: None,
        })
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);

    let (status, body) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &json!({
            "counterparty_company_ref": COMPANY_REF,
            "as_of_date": "2026-12-16",
            "party_id": PARTY_A,
            "contract_id": CONTRACT_A,
            "currencies": ["RUB", "EUR"],
        }),
    )
    .await?;

    assert_eq!(status, 200, "{body}");
    assert_eq!(body["schema_version"], "2.0");
    assert_eq!(body["placement_code"], PLACEMENT_CODE);
    assert_eq!(body["effectsCreated"], 0);
    assert_eq!(body["data"]["partialCoverage"], false);
    let groups = body["data"]["currencyBalances"].as_array().expect("groups");
    assert_eq!(groups.len(), 2);
    // BTreeMap orders EUR before RUB.
    assert_eq!(groups[0]["currency"], "EUR");
    assert_eq!(
        groups[0]["totalOpen"],
        json!({"minor": "1200", "currency": "EUR"})
    );
    assert_eq!(groups[0]["asOfDate"], "2026-12-15");
    assert_eq!(groups[0]["items"].as_array().expect("eur items").len(), 1);
    assert_eq!(groups[1]["currency"], "RUB");
    assert_eq!(
        groups[1]["totalOpen"],
        json!({"minor": "550000", "currency": "RUB"})
    );
    assert_eq!(groups[1]["asOfDate"], "2026-12-16");
    assert_eq!(groups[1]["items"].as_array().expect("rub items").len(), 2);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z306_hides_unauthorized_basis_marks_partial_and_rejects_missing_link() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let link_missing = Arc::new(AtomicBool::new(false));
    let flag = link_missing.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, _req| {
        if flag.load(Ordering::SeqCst) {
            return Ok(QueryPage {
                data: json!({ "pairLinked": false, "items": [] }),
                next_cursor: None,
            });
        }
        let mut hidden_b = open_item(
            ORG_A,
            "oit_01J00000000000000000000002",
            DOC_B,
            "RUB",
            "2026-12-16",
            "250000",
            "250000",
        );
        hidden_b["hidden"] = json!(true);
        Ok(QueryPage {
            data: Value::Array(vec![
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000001",
                    DOC_A,
                    "RUB",
                    "2026-12-10",
                    "300000",
                    "1000000",
                ),
                hidden_b,
            ]),
            next_cursor: None,
        })
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);
    let req = json!({
        "counterparty_company_ref": COMPANY_REF,
        "party_id": PARTY_A,
        "as_of_date": "2026-12-16",
    });

    // Hidden basis B MUST NOT be summed into totalOpen (prevents subtraction oracle).
    let (s1, b1) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &req,
    )
    .await?;
    assert_eq!(s1, 200, "{b1}");
    assert_eq!(b1["data"]["partialCoverage"], true);
    let rub = &b1["data"]["currencyBalances"][0];
    assert_eq!(rub["partialCoverage"], true);
    assert_eq!(rub["hiddenBasisCount"], 1);
    assert_eq!(
        rub["totalOpen"],
        json!({"minor": "300000", "currency": "RUB"})
    );
    assert_eq!(rub["items"].as_array().expect("items").len(), 1);

    // Missing pair link -> 409 pair_link_missing.
    link_missing.store(true, Ordering::SeqCst);
    let (s2, b2) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &req,
    )
    .await?;
    assert_eq!(s2, 409, "{b2}");
    assert_eq!(b2["code"], "aifina.federated.pair_link_missing");
    assert_eq!(b2["effectsCreated"], 0);
    assert_eq!(b2["returnTarget"], format!("sales.company:{COMPANY_REF}"));
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_timeout_forbidden_role_org_mismatch_and_wire_bypass_denied() -> TestResult {
    struct SlowQuery;
    impl SemanticQuery for SlowQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a aifina_core::TenantCtx,
            _query: QueryRequest,
        ) -> aifina_ports::BoxFuture<'a, Result<QueryPage, aifina_core::ProblemDetails>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(1650)).await;
                Ok(QueryPage {
                    data: json!([]),
                    next_cursor: None,
                })
            })
        }
    }

    let cmds = Arc::new(CountingCommandBus::new());
    let state = make_state(Arc::new(SlowQuery), cmds.clone(), 7, None)?;
    let app = build_router(state);
    let req = json!({
        "counterparty_company_ref": COMPANY_REF,
        "party_id": PARTY_A,
        "as_of_date": "2026-12-16",
    });

    // Timeout > 1500ms -> 504 with staleAllowed: true.
    let (st, bt) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &req,
    )
    .await?;
    assert_eq!(st, 504, "{bt}");
    assert_eq!(bt["code"], "aifina.federated.balance_timeout_exceeded");
    assert_eq!(bt["staleAllowed"], true);
    assert_eq!(bt["effectsCreated"], 0);

    // Owner lacks ledger.entry.read -> 403.
    let (sf, bf) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_OWNER}"),
        &req,
    )
    .await?;
    assert_eq!(sf, 403, "{bf}");
    assert_eq!(bf["code"], "aifina.federated.access_denied");

    // Foreign expected_org_id -> 403.
    let (so, bo) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &json!({ "counterparty_company_ref": COMPANY_REF, "expected_org_id": ORG_B }),
    )
    .await?;
    assert_eq!(so, 403, "{bo}");
    assert_eq!(bo["code"], "aifina.federated.org_scope_mismatch");

    // Raw X-Axioma-Wire-Signature MUST NOT bypass user auth.
    let sk = test_signing_key();
    let sig = WireSignatureInput {
        method: "POST",
        target: PATH,
        timestamp_secs: 1_800_000_000,
        nonce: "c66a-wire-denied",
        jcs_body: b"{}",
    }
    .header_value("fed", &sk);
    let (sw, _bw) = post_json(&app, PATH, "X-Axioma-Wire-Signature", &sig, &req).await?;
    assert_eq!(sw, 401);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_missing_basis_ability_marks_partial_and_midflight_epoch_bump_closes_response()
-> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let bump = Arc::new(AtomicBool::new(false));
    let state_slot: Arc<std::sync::Mutex<Option<Arc<ApiState>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let slot_for_q = state_slot.clone();
    let bump_for_q = bump.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, _req| {
        if bump_for_q.load(Ordering::SeqCst)
            && let Some(st) = slot_for_q.lock().expect("lock").as_ref()
        {
            st.set_policy_epoch(&aifina_core::OrgId::parse(ORG_A).expect("org"), 8);
        }
        Ok(QueryPage {
            data: Value::Array(vec![
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000001",
                    DOC_A,
                    "RUB",
                    "2026-12-10",
                    "300000",
                    "1000000",
                ),
                open_item(
                    ORG_A,
                    "oit_01J00000000000000000000002",
                    DOC_B,
                    "RUB",
                    "2026-12-16",
                    "250000",
                    "250000",
                ),
            ]),
            next_cursor: None,
        })
    })));
    // Custom role with balance read ONLY (no doc.primary.read).
    let state = make_state(query, cmds.clone(), 7, Some(&["ledger.entry.read"]))?;
    *state_slot.lock().expect("lock") = Some(state.clone());
    let app = build_router(state);
    let req = json!({
        "counterparty_company_ref": COMPANY_REF,
        "party_id": PARTY_A,
        "as_of_date": "2026-12-16",
    });
    let tok = crate::routes::federated_reads::test_support::TOK_CUSTOM;

    let (s0, b0) = post_json(&app, PATH, "Authorization", &format!("Bearer {tok}"), &req).await?;
    assert_eq!(s0, 200, "{b0}");
    assert_eq!(b0["data"]["partialCoverage"], true);
    let rub = &b0["data"]["currencyBalances"][0];
    assert_eq!(rub["partialCoverage"], true);
    assert_eq!(rub["hiddenBasisCount"], 2);
    assert_eq!(rub["totalOpen"], json!({"minor": "0", "currency": "RUB"}));
    assert_eq!(rub["items"], json!([]));

    // Mid-flight policy_epoch bump (7 -> 8) MUST discard delayed rows with 409.
    bump.store(true, Ordering::SeqCst);
    let (s1, b1) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &req,
    )
    .await?;
    assert_eq!(s1, 409, "{b1}");
    assert_eq!(b1["code"], "aifina.auth.policy_epoch_stale");
    assert!(b1.get("data").is_none());
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_sibling_token_auth_admitted_on_read_only_federated_post() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(|_ctx, _req| {
        Ok(QueryPage {
            data: Value::Array(vec![open_item(
                ORG_A,
                "oit_01J00000000000000000000001",
                DOC_A,
                "RUB",
                "2026-12-10",
                "300000",
                "1000000",
            )]),
            next_cursor: None,
        })
    })));
    let mut state =
        ApiState::with_inner_cqrs(Default::default(), cmds.clone(), query, Default::default());
    let (_dir, _host) = crate::wire::sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    state.sibling_verifying_keys =
        crate::wire::sibling_test_token(1_800_000_000, 1_800_000_045, |_| {}).1;
    let app = build_router(Arc::new(state));

    let (sib_ok, _) = crate::wire::sibling_test_token(1_800_000_000, 1_800_000_045, |c| {
        c["jti"] = json!("c66a-sib-post-ok");
        c["active_role_id"] = json!("role_chief_accountant");
    });
    let (status, body) = post_json(
        &app,
        PATH,
        "X-Axioma-Sibling-Token",
        &sib_ok,
        &json!({
            "counterparty_company_ref": COMPANY_REF,
            "party_id": PARTY_A,
            "as_of_date": "2026-12-16",
        }),
    )
    .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["schema_version"], "2.0");
    assert_eq!(body["effectsCreated"], 0);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn c66a_b1_requires_bound_party_and_isolates_two_counterparties_in_same_org() -> TestResult {
    const PARTY_B: &str = "pty_01J00000000000000000000002";
    const OTHER_COMPANY_REF: &str = "01940000-0000-7000-8000-0000000000c2";

    let cmds = Arc::new(CountingCommandBus::new());
    let query_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mode = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let qc = query_calls.clone();
    let m = mode.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, req| {
        qc.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req.view_key, OPEN_ITEMS_VIEW);
        assert_eq!(req.filters["partyId"], PARTY_A);
        match m.load(Ordering::SeqCst) {
            // Mode 0: Value::Array containing BOTH PARTY_A and PARTY_B in ORG_A, plus a row lacking partyId.
            0 => {
                let mut party_b_row = open_item(
                    ORG_A,
                    "oit_01J00000000000000000000077",
                    DOC_B,
                    "RUB",
                    "2026-12-16",
                    "900000",
                    "900000",
                );
                party_b_row["partyId"] = json!(PARTY_B);
                let mut missing_party_row = open_item(
                    ORG_A,
                    "oit_01J00000000000000000000078",
                    DOC_B,
                    "RUB",
                    "2026-12-16",
                    "800000",
                    "800000",
                );
                missing_party_row
                    .as_object_mut()
                    .expect("obj")
                    .remove("partyId");
                let mut missing_org_row = open_item(
                    ORG_A,
                    "oit_01J00000000000000000000079",
                    DOC_B,
                    "RUB",
                    "2026-12-16",
                    "700000",
                    "700000",
                );
                missing_org_row
                    .as_object_mut()
                    .expect("obj")
                    .remove("orgId");
                Ok(QueryPage {
                    data: Value::Array(vec![
                        open_item(
                            ORG_A,
                            "oit_01J00000000000000000000001",
                            DOC_A,
                            "RUB",
                            "2026-12-10",
                            "300000",
                            "300000",
                        ),
                        party_b_row,
                        missing_party_row,
                        missing_org_row,
                    ]),
                    next_cursor: None,
                })
            }
            // Mode 1: Value::Object omitting pairLinked -> must fail closed (409).
            1 => Ok(QueryPage {
                data: json!({ "items": [] }),
                next_cursor: None,
            }),
            // Mode 2: Value::Object with mismatched counterpartyCompanyRef -> must fail closed (409).
            _ => Ok(QueryPage {
                data: json!({
                    "pairLinked": true,
                    "counterpartyCompanyRef": OTHER_COMPANY_REF,
                    "items": [],
                }),
                next_cursor: None,
            }),
        }
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);

    // 1) Exact ProxymaSiblingGateway payload (no party_id): unauthorized role still gets 403 (no oracle).
    let unbound_req = json!({
        "counterparty_company_ref": COMPANY_REF,
        "as_of_date": "2026-12-16",
    });
    let (su, bu) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_OWNER}"),
        &unbound_req,
    )
    .await?;
    assert_eq!(su, 403, "{bu}");
    assert_eq!(query_calls.load(Ordering::SeqCst), 0);

    // 2) Authorized role with no party_id -> 409 pair_link_missing without scanning fin.open_items.
    let (s0, b0) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &unbound_req,
    )
    .await?;
    assert_eq!(s0, 409, "{b0}");
    assert_eq!(b0["code"], "aifina.federated.pair_link_missing");
    assert_eq!(b0["effectsCreated"], 0);
    assert_eq!(b0["returnTarget"], format!("sales.company:{COMPANY_REF}"));
    assert_eq!(query_calls.load(Ordering::SeqCst), 0);

    // 3) Bound party_id isolates PARTY_A from PARTY_B and rows missing partyId/orgId in same ORG_A.
    let bound_req = json!({
        "counterparty_company_ref": COMPANY_REF,
        "party_id": PARTY_A,
        "as_of_date": "2026-12-16",
    });
    let (s1, b1) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &bound_req,
    )
    .await?;
    assert_eq!(s1, 200, "{b1}");
    let rub = &b1["data"]["currencyBalances"][0];
    assert_eq!(
        rub["totalOpen"],
        json!({"minor": "300000", "currency": "RUB"})
    );
    assert_eq!(rub["items"].as_array().expect("items").len(), 1);
    assert_eq!(query_calls.load(Ordering::SeqCst), 1);

    // 4) Object response omitting pairLinked -> 409 pair_link_missing.
    mode.store(1, Ordering::SeqCst);
    let (s2, b2) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &bound_req,
    )
    .await?;
    assert_eq!(s2, 409, "{b2}");
    assert_eq!(b2["code"], "aifina.federated.pair_link_missing");

    // 5) Object response with mismatched counterpartyCompanyRef -> 409 pair_link_missing.
    mode.store(2, Ordering::SeqCst);
    let (s3, b3) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &bound_req,
    )
    .await?;
    assert_eq!(s3, 409, "{b3}");
    assert_eq!(b3["code"], "aifina.federated.pair_link_missing");
    assert_eq!(cmds.count(), 0);
    Ok(())
}

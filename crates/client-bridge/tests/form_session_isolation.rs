//! Public bridge integration test for isolated `FormSession` instances (`open_form_session` / `apply_form_edit`).
#![forbid(unsafe_code)]

#[expect(unused_macros, reason = "shared test helper module")]
#[path = "support/journal_host.rs"]
mod journal_host;

use aifina_client_bridge::api::{ProblemDetailsDto, apply_form_edit, open_form_session};
use aifina_core::canonicalize_jcs_string;
use serde_json::{Value, json};

#[tokio::test]
async fn public_bridge_form_sessions_isolate_documents_and_preserve_parity()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _db, _seal, _org, init) = journal_host::initialize().await?;
    let call = |session: &_, payload: Value| -> Result<Value, ProblemDetailsDto> {
        let raw = canonicalize_jcs_string(&payload).expect("jcs");
        let reply = apply_form_edit(session, raw)?;
        Ok(serde_json::from_str(&reply).expect("json"))
    };
    let doc_a = "doc_01J0000000000000000000000A";
    let doc_b = "doc_01J0000000000000000000000B";
    let compat_doc = "doc_01J0000000000000000000000C";
    let a1 = "row_01J000000000000000000000A1";
    let a2 = "row_01J000000000000000000000A2";
    let b1 = "row_01J000000000000000000000B1";
    let b2 = "row_01J000000000000000000000B2";
    let op = |n: u64| format!("cmd_{n:026}");

    // Open two real public handles via `open_form_session`.
    let form_a =
        open_form_session(&init.core, "docs.goods_receipt".into(), Some(doc_a.into())).await?;
    let form_b =
        open_form_session(&init.core, "docs.goods_receipt".into(), Some(doc_b.into())).await?;
    let unbound = open_form_session(&init.core, "docs.goods_receipt".into(), None).await?;

    // Register trusted documents and row ownership through the public bridge.
    call(
        &form_a,
        json!({"kind": "RegisterDocument", "documentId": doc_a, "currency": "RUB", "rows": [a1, a2]}),
    )?;
    call(
        &form_b,
        json!({"kind": "RegisterDocument", "documentId": doc_b, "currency": "RUB", "rows": [b1, b2]}),
    )?;

    // Reverse-order foreign row attempt fails before B edits b2.
    let err = call(
        &form_a,
        json!({
            "rowId": b2, "field": "amount", "clientOpId": op(1),
            "value": {"minor": "99999", "currency": "RUB"},
        }),
    )
    .expect_err("foreign row before B edit must fail");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.foreign_row_key");

    // Interleaved O7 edits: A = 100 + 240 -> 340.50; B = 7 + 8 -> 16.00.
    call(
        &form_a,
        json!({"rowId": a1, "field": "amount", "clientOpId": op(1), "value": {"minor": "10000", "currency": "RUB"}}),
    )?;
    call(
        &form_b,
        json!({"rowId": b1, "field": "amount", "clientOpId": op(1), "value": {"minor": "700", "currency": "RUB"}}),
    )?;
    call(
        &form_a,
        json!({"rowId": a2, "field": "amount", "clientOpId": op(2), "value": {"minor": "24000", "currency": "RUB"}}),
    )?;
    call(
        &form_b,
        json!({"rowId": b2, "field": "amount", "clientOpId": op(2), "value": {"minor": "800", "currency": "RUB"}}),
    )?;
    let r_a = call(
        &form_a,
        json!({"rowId": a2, "field": "amount", "clientOpId": op(3), "value": {"minor": "24050", "currency": "RUB"}}),
    )?;
    assert_eq!(r_a["total"], json!({"minor": "34050", "currency": "RUB"}));
    let r_b = call(
        &form_b,
        json!({"rowId": b2, "field": "amount", "clientOpId": op(3), "value": {"minor": "900", "currency": "RUB"}}),
    )?;
    assert_eq!(r_b["total"], json!({"minor": "1600", "currency": "RUB"}));

    // Independent price/amount cells on a2.
    let p_a = call(
        &form_a,
        json!({"rowId": a2, "field": "price", "clientOpId": op(4), "value": {"minor": "55500", "currency": "RUB"}}),
    )?;
    assert_eq!(p_a["total"], json!({"minor": "34050", "currency": "RUB"}));

    // Updating B to 16.00 never changes selected row a2 or total 340.50 in A.
    let snap_a = call(&form_a, json!({"kind": "ReadInstance"}))?;
    assert_eq!(snap_a["sequence"], 4);
    assert_eq!(snap_a["rows"][a2]["minor"], "24050");
    assert_eq!(snap_a["rowFields"][a2]["price"]["minor"], "55500");
    assert_eq!(
        snap_a["total"],
        json!({"minor": "34050", "currency": "RUB"})
    );

    // Unbound handle pins to doc_a on first valid scoped edit and rejects switching to doc_b.
    call(
        &unbound,
        json!({"documentId": doc_a, "rowId": a1, "field": "amount", "clientOpId": op(1), "value": {"minor": "10000", "currency": "RUB"}}),
    )?;
    let switch_err = call(
        &unbound,
        json!({"kind": "ReadInstance", "documentId": doc_b}),
    )
    .expect_err("switching bound handle to doc_b must fail");
    assert_eq!(switch_err.status, 422);
    assert_eq!(switch_err.code, "aifina.studio.instance_mismatch");

    // Parity check between legacy DraftState call and scoped ledger.manual_memo on same input.
    let compat_row = "row_00000000000000000000000001";
    let legacy = open_form_session(&init.core, "ledger.manual_memo".into(), None).await?;
    let scoped = open_form_session(
        &init.core,
        "ledger.manual_memo".into(),
        Some(compat_doc.into()),
    )
    .await?;
    call(
        &scoped,
        json!({"kind": "RegisterDocument", "documentId": compat_doc, "currency": "USD", "rows": [compat_row]}),
    )?;
    let input = json!({"rowId": compat_row, "field": "amount", "clientOpId": op(1), "value": {"minor": "17", "currency": "USD"}});
    let legacy_ack = call(&legacy, input.clone())?;
    let scoped_ack = call(&scoped, input)?;
    assert_eq!(legacy_ack["sequence"], scoped_ack["sequence"]);
    assert_eq!(
        legacy_ack["patch"][0]["value"],
        scoped_ack["patch"][0]["value"]
    );

    // Re-opening a fresh AifinaLocalCore starts with an isolated empty registry.
    let (_root2, _db2, _seal2, _org2, init2) = journal_host::initialize().await?;
    let reopened =
        open_form_session(&init2.core, "docs.goods_receipt".into(), Some(doc_a.into())).await?;
    let missing = call(&reopened, json!({"kind": "ReadInstance"}))
        .expect_err("reopened core should not carry transient draft state");
    assert_eq!(missing.status, 404);
    Ok(())
}

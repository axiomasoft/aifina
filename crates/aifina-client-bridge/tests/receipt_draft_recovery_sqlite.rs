//! K5/K6 two-line receipt draft creation, idempotency conflict, and crash recovery on SQLite3MC.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");
use aifina_core::CommandReceiptId;
use aifina_ports::{QueryRequest, SemanticQuery};

const R_DOC: &str = "doc_00000000000000000000000041";
const R_LINE_1: &str = "lin_00000000000000000000000041";
const R_LINE_2: &str = "lin_00000000000000000000000042";
const R_DIR: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const CREATE_KEY: &str = "receipt-create-34050-k5";
const POST_KEY: &str = "receipt-post-34050-k6";

fn two_line_resources(second_wh: &str) -> Value {
    json!({
        (R_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        (R_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": second_wh, "itemVariantId": SKU_2}
    })
}

fn two_line_create(second_minor: i64, idempotency: &str) -> Call {
    let first_minor: i64 = 10_000;
    let total = first_minor + second_minor;
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amounts = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": null,
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amounts(m),
            "traces": []
        })
    };
    Call::new(
        "docs.create_primary",
        idempotency,
        json!({
            "directionId": R_DIR,
            "document": {
                "header": {
                    "id": R_DOC,
                    "kind": "UPD_503",
                    "economic_date": "2026-04-15",
                    "doc_signed_on": "2026-04-15",
                    "edo_received_on": null,
                    "accepted_on": null,
                    "buyer_accept_code": null,
                    "minor_exponent": 2,
                    "totals": amounts(total)
                },
                "lines": [line(R_LINE_1, first_minor), line(R_LINE_2, second_minor)],
                "advance_invoices": []
            },
            "renderData": {
                "sellerTitle": {"number": "PT-340"},
                "ocr_bbox_json": [
                    {"field": R_LINE_2, "lineId": R_LINE_2, "label": "Line 2", "bounds": [10, 40, 90, 60]},
                    {"field": R_LINE_1, "lineId": R_LINE_1, "label": "Line 1", "bounds": [10, 10, 90, 30]}
                ],
                "resources": two_line_resources(WH_2)
            }
        }),
    )
}

async fn start_two_line() -> Res<(tempfile::TempDir, Native)> {
    let (root, dir, seal, org, init) = initialize().await?;
    let native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let tx = host.begin_immediate_write().await?;
    organization(tx.conn()?, &native.org, &ctx?.tenant_id)?;
    tx.conn()?.execute_batch(&seed(&native.org))?;
    // Add second warehouse + SKU slot for two-line receipt verification.
    tx.conn()?.execute_batch(&format!(
        "INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{WH_2}','{SKU_2}',0,0);
         INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{WH_1}','{SKU_2}',0,0);",
        native.org, native.org
    ))?;
    tx.commit()?;
    Ok((root, native))
}

async fn assert_empty_doc(h: &Native) -> Res {
    assert!(
        h.rows(&format!(
            "SELECT id FROM doc_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?
        .is_empty()
    );
    assert!(
        h.rows(&format!(
            "SELECT id FROM doc_primary_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?
        .is_empty()
    );
    assert!(
        h.rows(&format!(
            "SELECT id FROM doc_primary_line WHERE org_id=$1 AND document_id='{R_DOC}'"
        ))
        .await?
        .is_empty()
    );
    assert!(
        h.rows("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'")
            .await?
            .is_empty()
    );
    assert!(
        h.rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{R_DOC}'"
        ))
        .await?
        .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn k5_k6_two_line_draft_recovery_and_conflict_on_sqlite3mc() -> Res {
    let (_root, mut h) = start_two_line().await?;

    // 1. Interrupt BEFORE commit on docs.create_primary -> atomic rollback (0 rows everywhere).
    h.batch(
        "CREATE TEMP TRIGGER stop_create_receipt AFTER INSERT ON local_cmd_receipt
         WHEN NEW.command_type='docs.create_primary' BEGIN SELECT RAISE(ABORT,'before_commit'); END;",
    )
    .await?;
    let (status, code, detail) = h
        .send(two_line_create(24_050, CREATE_KEY))
        .await
        .expect_err("interrupted create must fail");
    assert_eq!(
        (status, code.as_str()),
        (500, "aifina.infra.sqlite_write_failed"),
        "{detail}"
    );
    h.reopen().await?;
    assert_empty_doc(&h).await?;

    // 2. Commit succeeds with 100.00 + 240.50 = 340.50 RUB (concurrent duplicate delivery -> 1 receipt, 1 DRAFT).
    let (a, b) = h
        .race(
            two_line_create(24_050, CREATE_KEY),
            two_line_create(24_050, CREATE_KEY),
        )
        .await?;
    let (winner, dup) = if matches!(a, Ok((_, false, _))) {
        (a, b)
    } else {
        (b, a)
    };
    let (create_receipt, replayed_w, created_id) = winner.map_err(|e| format!("{e:?}"))?;
    let (dup_receipt, replayed_d, dup_id) = dup.map_err(|e| format!("{e:?}"))?;
    CommandReceiptId::parse(&create_receipt)?;
    assert!(!replayed_w);
    assert!(replayed_d);
    assert_eq!(dup_receipt, create_receipt);
    assert_eq!((created_id.as_str(), dup_id.as_str()), (R_DOC, R_DOC));

    // 3. Reopen (simulating dropped response), find by number, verify 1 DRAFT at 34050, 2 lines, 2 warehouses, 0 movements.
    h.reopen().await?;
    let (_, _, reads, ctx) = h.handle().settlement_ports();
    let owner = ctx?;
    let search = reads
        .execute(
            &owner,
            QueryRequest {
                view_key: "docs.workbench.search".into(),
                filters: json!({"id": "PT-340"}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    assert_eq!(search["items"], json!([{"id": R_DOC, "label": "PT-340"}]));

    let page = reads
        .execute(
            &owner,
            QueryRequest {
                view_key: "docs.workbench.drafts".into(),
                filters: json!({"id": format!("={R_DOC}")}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    let draft = &page["items"][0];
    assert_eq!(draft["id"], R_DOC);
    assert_eq!(draft["number"], "PT-340");
    assert_eq!(draft["revision"], 1);
    assert_eq!(
        draft["lines"],
        json!([
            {"id": R_LINE_1, "amount": {"minor": "10000", "currency": "RUB"}},
            {"id": R_LINE_2, "amount": {"minor": "24050", "currency": "RUB"}}
        ])
    );
    assert_eq!(draft["resources"], two_line_resources(WH_2));

    // Peer org cannot see PT-340.
    let mut peer = owner.clone();
    peer.org_id = OrgId::generate();
    peer.tenant_id = TenantId::generate();
    let peer_tx = h
        .handle()
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    organization(peer_tx.conn()?, &peer.org_id, &peer.tenant_id)?;
    peer_tx.commit()?;
    let peer_search = reads
        .execute(
            &peer,
            QueryRequest {
                view_key: "docs.workbench.search".into(),
                filters: json!({"id": "PT-340"}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    assert_eq!(peer_search["items"], json!([]));
    drop(reads);

    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?,
        ["DRAFT|1|34050"]
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT line_no||'|'||id||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1 AND document_id='{R_DOC}' ORDER BY line_no"
        ))
        .await?,
        [
            format!("1|{R_LINE_1}|10000"),
            format!("2|{R_LINE_2}|24050"),
        ]
    );
    assert_eq!(
        h.rows("SELECT cmd_receipt_id||'|'||idempotency_key FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'")
            .await?,
        [format!("{create_receipt}|metadata-contract-{CREATE_KEY}")]
    );
    assert!(
        h.rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{R_DOC}'"
        ))
        .await?
        .is_empty()
    );

    // 4. K6 part 1: Replay same CREATE key with valid changed amount (235.50 -> total 335.50) -> 409 conflict.
    let (conflict_status, conflict_code, _) = h
        .send(two_line_create(23_550, CREATE_KEY))
        .await
        .expect_err("changed body on same create key must conflict");
    assert_eq!(
        (conflict_status, conflict_code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    // Original 340.50 remains unchanged and still only 1 create receipt, 0 movements.
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?,
        ["DRAFT|1|34050"]
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT id||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1 AND document_id='{R_DOC}' ORDER BY line_no"
        ))
        .await?,
        [
            format!("{R_LINE_1}|10000"),
            format!("{R_LINE_2}|24050"),
        ]
    );
    assert_eq!(
        h.rows("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'")
            .await?
            .len(),
        1
    );

    // 5. K6 part 2: Posting rejects direct amount field (deny_unknown_fields) and conflicts on changed resources map.
    let amount_injected = Call::new(
        "docs.post_primary",
        POST_KEY,
        json!({
            "docId": R_DOC,
            "expectedDraftRevision": 1,
            "amount": {"minor": "33550", "currency": "RUB"},
            "resources": two_line_resources(WH_2)
        }),
    );
    let (bad_status, bad_code, _) = h
        .send(amount_injected)
        .await
        .expect_err("posting must not accept direct amount");
    assert_eq!(
        (bad_status, bad_code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );

    let post_call = Call::new(
        "docs.post_primary",
        POST_KEY,
        json!({
            "docId": R_DOC,
            "expectedDraftRevision": 1,
            "resources": two_line_resources(WH_2)
        }),
    );
    let (post_receipt, post_replayed, posted_id) =
        h.send(post_call).await.map_err(|e| format!("{e:?}"))?;
    assert!(!post_replayed);
    assert_eq!(posted_id, R_DOC);

    let changed_resources = Call::new(
        "docs.post_primary",
        POST_KEY,
        json!({
            "docId": R_DOC,
            "expectedDraftRevision": 1,
            "resources": two_line_resources(WH_1)
        }),
    );
    let (post_c_status, post_c_code, _) = h
        .send(changed_resources)
        .await
        .expect_err("changed resources on same post key must conflict");
    assert_eq!(
        (post_c_status, post_c_code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    assert_eq!(
        h.rows(&format!(
            "SELECT warehouse_id||'|'||item_variant_id||'|'||amount_minor FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{R_DOC}' ORDER BY warehouse_id"
        ))
        .await?,
        [format!("{WH_1}|{SKU_1}|10000"), format!("{WH_2}|{SKU_2}|24050")]
    );
    assert_eq!(
        h.rows("SELECT cmd_receipt_id||'|'||command_type FROM local_cmd_receipt WHERE org_id=$1 AND command_type LIKE 'docs.%' ORDER BY command_type")
            .await?,
        [
            format!("{create_receipt}|docs.create_primary"),
            format!("{post_receipt}|docs.post_primary"),
        ]
    );
    h.close().await?;
    Ok(())
}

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
use aifina_docs::workbench::{IntentScope, PendingPosts};
use aifina_ports::{CommandReceipt, QueryRequest, SemanticQuery};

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

fn two_line_create_body(second_minor: i64) -> Value {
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
    })
}

fn two_line_create(second_minor: i64, idempotency: &str) -> Call {
    Call::new(
        "docs.create_primary",
        idempotency,
        two_line_create_body(second_minor),
    )
}

fn copy_store_dir(src: &str, dst: &std::path::Path) -> Res {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

async fn count_doc_effects(h: &Native) -> Res<(usize, usize, usize, usize, usize)> {
    let hdr = h
        .rows(&format!(
            "SELECT id FROM doc_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?
        .len();
    let phdr = h
        .rows(&format!(
            "SELECT id FROM doc_primary_header WHERE org_id=$1 AND id='{R_DOC}'"
        ))
        .await?
        .len();
    let lines = h
        .rows(&format!(
            "SELECT id FROM doc_primary_line WHERE org_id=$1 AND document_id='{R_DOC}'"
        ))
        .await?
        .len();
    let receipts = h
        .rows("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'")
        .await?
        .len();
    let moves = h
        .rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{R_DOC}'"
        ))
        .await?
        .len();
    Ok((hdr, phdr, lines, receipts, moves))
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
    let (root, mut h) = start_two_line().await?;
    let doc_id = DocumentId::parse(R_DOC)?;
    let scope = IntentScope::new("desktop-sqlite", &h.dir, h.org.clone(), "accountant-1")?;
    let foreign_scope = IntentScope::new("desktop-sqlite", &h.dir, h.org.clone(), "accountant-2")?;

    // 0. Freeze F04 create intent and persist checkpoint BEFORE transmission.
    let mut recovery = PendingPosts::new_scoped(scope.clone())?;
    assert!(recovery.submit_create(CREATE_KEY, &two_line_create_body(24_050), Some(0), [0, 0])?);
    let checkpoint = recovery.checkpoint()?;
    let frozen_cmd = recovery.create_command(&doc_id)?;
    assert_eq!(frozen_cmd.idempotency_key, CREATE_KEY);
    // Foreign actor cannot resume the scoped checkpoint.
    let foreign_err = PendingPosts::resume_scoped(&foreign_scope, &checkpoint)
        .err()
        .ok_or("foreign scope must be rejected")?;
    assert_eq!(foreign_err.status, 403);
    // Unscoped resume is also refused for a scoped checkpoint.
    let unscoped_err = PendingPosts::resume(&h.org, &checkpoint)
        .err()
        .ok_or("unscoped resume must be rejected")?;
    assert_eq!(unscoped_err.status, 403);

    // 1. Interrupt BEFORE commit on docs.create_primary -> atomic rollback (0 rows everywhere).
    h.batch(
        "CREATE TEMP TRIGGER stop_create_receipt AFTER INSERT ON local_cmd_receipt
         WHEN NEW.command_type='docs.create_primary' BEGIN SELECT RAISE(ABORT,'before_commit'); END;",
    )
    .await?;
    assert_eq!(frozen_cmd.command_key, "docs.create_primary");
    let (status, code, detail) = h
        .send(Call::new(
            "docs.create_primary",
            &frozen_cmd.idempotency_key,
            frozen_cmd.payload.clone(),
        ))
        .await
        .err()
        .ok_or("interrupted create must fail")?;
    assert_eq!(
        (status, code.as_str()),
        (500, "aifina.infra.sqlite_write_failed"),
        "{detail}"
    );
    h.reopen().await?;
    assert_empty_doc(&h).await?;
    assert_eq!(count_doc_effects(&h).await?, (0, 0, 0, 0, 0));

    // Rollback boundary A (before commit): snapshot copy stays completely clean with 0 effects.
    let pre_commit_dir = root.path().join("rollback_pre_commit");
    h.close().await?;
    copy_store_dir(&h.dir, &pre_commit_dir)?;
    h.core = Some(
        open_local_core(
            h.dir.clone(),
            h.org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
            h.seal.clone(),
        )
        .await?,
    );
    let mut pre_copy = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                pre_commit_dir.to_string_lossy().into_owned(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                h.seal.clone(),
            )
            .await?,
        ),
        dir: pre_commit_dir.to_string_lossy().into_owned(),
        seal: h.seal.clone(),
    };
    assert_eq!(count_doc_effects(&pre_copy).await?, (0, 0, 0, 0, 0));
    pre_copy.close().await?;

    // 2. K5: Dispatch frozen F04 intent, DROP the response after commit, CLOSE host, then REOPEN.
    let resumed_before_drop = PendingPosts::resume_scoped(&scope, &checkpoint)?;
    let attempt_cmd = resumed_before_drop.create_command(&doc_id)?;
    assert_eq!(attempt_cmd.command_key, "docs.create_primary");
    let (dropped_receipt, dropped_replayed, dropped_id) = h
        .send(Call::new(
            "docs.create_primary",
            &attempt_cmd.idempotency_key,
            attempt_cmd.payload.clone(),
        ))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!dropped_replayed);
    assert_eq!(dropped_id, R_DOC);
    // Simulate client losing the response before acknowledging and closing the process/host.
    let lost_receipt_id = dropped_receipt;
    h.close().await?;

    // Rollback boundary B (after commit): capture a writable copy after commit before any posting.
    let post_commit_dir = root.path().join("rollback_post_commit");
    copy_store_dir(&h.dir, &post_commit_dir)?;

    // Reopen host and resume F04 checkpoint WITHOUT knowing the lost receipt.
    h.core = Some(
        open_local_core(
            h.dir.clone(),
            h.org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
            h.seal.clone(),
        )
        .await?,
    );
    let mut resumed_after_restart = PendingPosts::resume_scoped(&scope, &checkpoint)?;
    let replay_cmd = resumed_after_restart.create_command(&doc_id)?;
    assert_eq!(replay_cmd.idempotency_key, CREATE_KEY);
    assert_eq!(replay_cmd.payload, attempt_cmd.payload);

    // Replay recovered F04 command after restart -> exact same receipt, replayed=true, 1 DRAFT.
    assert_eq!(replay_cmd.command_key, "docs.create_primary");
    let (create_receipt, replayed_after_close, created_id) = h
        .send(Call::new(
            "docs.create_primary",
            &replay_cmd.idempotency_key,
            replay_cmd.payload.clone(),
        ))
        .await
        .map_err(|e| format!("{e:?}"))?;
    CommandReceiptId::parse(&create_receipt)?;
    assert!(replayed_after_close);
    assert_eq!(create_receipt, lost_receipt_id);
    assert_eq!(created_id, R_DOC);
    assert!(resumed_after_restart.acknowledge_create(
        &doc_id,
        &CommandReceipt {
            cmd_receipt_id: CommandReceiptId::parse(&create_receipt)?,
            status_code: 200,
            data: json!({"aggregateId": created_id, "orgId": h.org}),
            idempotency_replayed: replayed_after_close,
        },
    ));
    assert_eq!(
        resumed_after_restart
            .created(&doc_id)
            .map(CommandReceiptId::as_str),
        Some(create_receipt.as_str())
    );

    // Verify concurrent duplicate delivery with same key still yields only 1 receipt & 1 DRAFT.
    let (a, b) = h
        .race(
            two_line_create(24_050, CREATE_KEY),
            two_line_create(24_050, CREATE_KEY),
        )
        .await?;
    let (ra, fa, ida) = a.map_err(|e| format!("{e:?}"))?;
    let (rb, fb, idb) = b.map_err(|e| format!("{e:?}"))?;
    assert!(fa && fb);
    assert_eq!(
        (ra.as_str(), rb.as_str()),
        (create_receipt.as_str(), create_receipt.as_str())
    );
    assert_eq!((ida.as_str(), idb.as_str()), (R_DOC, R_DOC));

    // Verify rollback copy B preserves accepted DRAFT|1|34050, 2 lines, 1 receipt, 0 movements under query_only fence.
    let mut post_copy = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                post_commit_dir.to_string_lossy().into_owned(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                h.seal.clone(),
            )
            .await?,
        ),
        dir: post_commit_dir.to_string_lossy().into_owned(),
        seal: h.seal.clone(),
    };
    assert_eq!(count_doc_effects(&post_copy).await?, (1, 1, 2, 1, 0));
    {
        let (copy_host, _, copy_reads, copy_ctx) = post_copy.handle().settlement_ports();
        let copy_owner = copy_ctx?;
        let tx = copy_host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        let blocked = conn.execute(
            "UPDATE doc_header SET draft_revision = 99 WHERE org_id = ?1 AND id = ?2",
            [h.org.as_str(), R_DOC],
        );
        assert!(
            blocked.is_err(),
            "query_only rollback copy must block writes"
        );
        let state: String = conn.query_row(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), R_DOC],
            |r| r.get(0),
        )?;
        assert_eq!(state, "DRAFT|1|34050");
        conn.execute_batch("PRAGMA query_only = OFF;")?;
        drop(tx);
        // Predecessor single-document reader still reads the accepted DRAFT cleanly.
        let doc_json = copy_reads
            .execute(
                &copy_owner,
                QueryRequest {
                    view_key: "docs.primary".into(),
                    filters: json!({"id": R_DOC}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data;
        assert_eq!(doc_json["header"]["totals"]["gross"]["minor"], "34050");
        assert_eq!(doc_json["lines"].as_array().map(Vec::len), Some(2));
    }
    post_copy.close().await?;

    // 3. Find by number, verify 1 DRAFT at 34050, 2 lines, 2 warehouses, 0 movements.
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
        .err()
        .ok_or("changed body on same create key must conflict")?;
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
        .err()
        .ok_or("posting must not accept direct amount")?;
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
        .err()
        .ok_or("changed resources on same post key must conflict")?;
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

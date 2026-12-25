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
use aifina_ports::{CommandEnvelope, QueryRequest, SemanticQuery};
use std::io::Write;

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

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> Res {
    if !src.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn copy_store_pair(
    src_dir: &str,
    src_seal: &str,
    dst_root: &std::path::Path,
) -> Res<(String, String)> {
    let dst_store = dst_root.join("store");
    let dst_seal = dst_root.join("seal");
    copy_dir_all(std::path::Path::new(src_dir), &dst_store)?;
    copy_dir_all(std::path::Path::new(src_seal), &dst_seal)?;
    Ok((
        dst_store.to_string_lossy().into_owned(),
        dst_seal.to_string_lossy().into_owned(),
    ))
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

fn write_durable_file(path: &std::path::Path, bytes: &[u8]) -> Res {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Separate OS process recovery helper for K5 (invoked by the parent test with zero shared memory).
#[tokio::test]
async fn k5_child_process_recovery_helper() -> Res {
    let Ok(state_dir) = std::env::var("AIFINA_K5_RECOVERY_DIR") else {
        return Ok(());
    };
    let state_path = std::path::Path::new(&state_dir);
    let meta: Value =
        serde_json::from_slice(&std::fs::read(state_path.join("recovery_meta.json"))?)?;
    let dir = meta["dir"].as_str().ok_or("missing dir")?.to_owned();
    let org_str = meta["org"].as_str().ok_or("missing org")?.to_owned();
    let seal = meta["seal"].as_str().ok_or("missing seal")?.to_owned();
    let org = OrgId::parse(&org_str)?;
    let doc_id = DocumentId::parse(R_DOC)?;
    let disk_checkpoint = std::fs::read_to_string(state_path.join("intent.checkpoint.json"))?;

    let scope = IntentScope::new("desktop-sqlite", &dir, org.clone(), "accountant-1")?;
    let foreign_scope = IntentScope::new("desktop-sqlite", &dir, org.clone(), "accountant-2")?;
    assert_eq!(
        PendingPosts::resume_scoped(&foreign_scope, &disk_checkpoint)
            .err()
            .ok_or("foreign scope must be rejected in child process")?
            .status,
        403
    );
    assert_eq!(
        PendingPosts::resume(&org, &disk_checkpoint)
            .err()
            .ok_or("unscoped resume must be rejected in child process")?
            .status,
        403
    );

    let mut resumed = PendingPosts::resume_scoped(&scope, &disk_checkpoint)?;
    let replay_cmd = resumed.create_command(&doc_id)?;
    let expected_wire_key = format!("metadata-contract-{CREATE_KEY}");
    assert_eq!(replay_cmd.command_key, "docs.create_primary");
    assert_eq!(replay_cmd.idempotency_key, expected_wire_key);

    let mut h = Native {
        org: org.clone(),
        core: Some(
            open_local_core(
                dir,
                org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                seal,
            )
            .await?,
        ),
        dir: meta["dir"].as_str().unwrap_or_default().to_owned(),
        seal: meta["seal"].as_str().unwrap_or_default().to_owned(),
    };
    let (_, commands, reads, ctx) = h.handle().settlement_ports();
    let owner = ctx?;
    // Replay directly through CommandBus so acknowledge_create validates the real CommandReceipt.
    let real_receipt = commands
        .dispatch(
            &owner,
            CommandEnvelope {
                command_key: replay_cmd.command_key,
                idempotency_key: replay_cmd.idempotency_key,
                payload: replay_cmd.payload,
            },
        )
        .await
        .map_err(|e| format!("child replay failed: {e:?}"))?;
    assert!(real_receipt.idempotency_replayed);
    assert_eq!(real_receipt.data["aggregateId"].as_str(), Some(R_DOC));
    assert!(
        resumed.acknowledge_create(&doc_id, &real_receipt),
        "real CommandReceipt from CommandBus must satisfy acknowledge_create"
    );
    assert_eq!(
        resumed.created(&doc_id).map(CommandReceiptId::as_str),
        Some(real_receipt.cmd_receipt_id.as_str())
    );

    let draft_page = reads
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
    assert_eq!(draft_page["items"][0]["id"], R_DOC);
    assert_eq!(draft_page["items"][0]["revision"], 1);
    assert_eq!(
        draft_page["items"][0]["resources"],
        two_line_resources(WH_2)
    );
    assert_eq!(
        draft_page["items"][0]["lines"],
        json!([
            {"id": R_LINE_1, "amount": {"minor": "10000", "currency": "RUB"}},
            {"id": R_LINE_2, "amount": {"minor": "24050", "currency": "RUB"}}
        ])
    );
    let doc_data = reads
        .execute(
            &owner,
            QueryRequest {
                view_key: "docs.primary".into(),
                filters: json!({"id": R_DOC}),
                cursor: None,
                limit: 1,
            },
        )
        .await?
        .data;
    assert_eq!(doc_data["header"]["totals"]["gross"]["minor"], "34050");
    assert_eq!(doc_data["lines"].as_array().map(Vec::len), Some(2));
    drop(reads);

    assert_eq!(count_doc_effects(&h).await?, (1, 1, 2, 1, 0));
    write_durable_file(
        &state_path.join("recovered_receipt.txt"),
        real_receipt.cmd_receipt_id.as_str().as_bytes(),
    )?;
    h.close().await?;
    Ok(())
}

#[tokio::test]
async fn k5_k6_two_line_draft_recovery_and_conflict_on_sqlite3mc() -> Res {
    let (root, mut h) = start_two_line().await?;
    let doc_id = DocumentId::parse(R_DOC)?;
    let scope = IntentScope::new("desktop-sqlite", &h.dir, h.org.clone(), "accountant-1")?;
    let foreign_scope = IntentScope::new("desktop-sqlite", &h.dir, h.org.clone(), "accountant-2")?;

    // 0. Freeze F04 create intent using the exact wire idempotency key sent by Call::new and persist checkpoint BEFORE transmission.
    let wire_create_key = format!("metadata-contract-{CREATE_KEY}");
    let mut recovery = PendingPosts::new_scoped(scope.clone())?;
    assert!(recovery.submit_create(
        &wire_create_key,
        &two_line_create_body(24_050),
        Some(0),
        [0, 0]
    )?);
    let checkpoint = recovery.checkpoint()?;
    let checkpoint_path = root.path().join("intent.checkpoint.json");
    write_durable_file(&checkpoint_path, checkpoint.as_bytes())?;
    let meta_path = root.path().join("recovery_meta.json");
    write_durable_file(
        &meta_path,
        serde_json::to_vec(&json!({"dir": h.dir, "org": h.org, "seal": h.seal}))?.as_slice(),
    )?;
    let frozen_cmd = recovery.create_command(&doc_id)?;
    assert_eq!(frozen_cmd.idempotency_key, wire_create_key);
    // Drop in-memory recovery object so subsequent recovery MUST read from disk.
    drop(recovery);
    let disk_checkpoint = std::fs::read_to_string(&checkpoint_path)?;
    // Foreign actor cannot resume the scoped checkpoint.
    let foreign_err = PendingPosts::resume_scoped(&foreign_scope, &disk_checkpoint)
        .err()
        .ok_or("foreign scope must be rejected")?;
    assert_eq!(foreign_err.status, 403);
    // Unscoped resume is also refused for a scoped checkpoint.
    let unscoped_err = PendingPosts::resume(&h.org, &disk_checkpoint)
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
        .send(two_line_create(24_050, CREATE_KEY))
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

    // Rollback boundary A (before commit): snapshot copy (store + seal) stays completely clean under query_only fence.
    let pre_commit_root = root.path().join("rollback_pre_commit");
    h.close().await?;
    let (pre_commit_dir, pre_commit_seal) = copy_store_pair(&h.dir, &h.seal, &pre_commit_root)?;
    let pre_copy = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                pre_commit_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                pre_commit_seal.clone(),
            )
            .await?,
        ),
        dir: pre_commit_dir.clone(),
        seal: pre_commit_seal.clone(),
    };
    {
        let (pre_host, _, _, _) = pre_copy.handle().settlement_ports();
        let tx = pre_host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        assert!(
            conn.execute(
                "INSERT INTO doc_header(org_id,id) VALUES (?1,?2)",
                [h.org.as_str(), R_DOC],
            )
            .is_err(),
            "query_only pre-commit rollback copy must reject writes"
        );
        let cnt: i64 = conn.query_row(
            "SELECT count(*) FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), R_DOC],
            |r| r.get(0),
        )?;
        assert_eq!(cnt, 0);
    }
    // Drop read-only handle without toggling query_only OFF (WAL checkpoint is a write).
    drop(pre_copy);

    // Reopen primary store for step 2.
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

    // 2. K5: Dispatch frozen F04 intent read from disk using exact wire key, DROP the response after commit, CLOSE host.
    let resumed_before_drop = PendingPosts::resume_scoped(&scope, &disk_checkpoint)?;
    let attempt_cmd = resumed_before_drop.create_command(&doc_id)?;
    assert_eq!(attempt_cmd.command_key, "docs.create_primary");
    assert_eq!(attempt_cmd.idempotency_key, wire_create_key);
    let (dropped_receipt, dropped_replayed, dropped_id) = h
        .send(two_line_create(24_050, CREATE_KEY))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!dropped_replayed);
    assert_eq!(dropped_id, R_DOC);
    // Simulate client losing the response before acknowledging and terminating the OS process.
    let lost_receipt_id = dropped_receipt;
    h.close().await?;

    // Rollback boundary B (after commit): capture an isolated copy (store + seal) after commit before any posting.
    let post_commit_root = root.path().join("rollback_post_commit");
    let (post_commit_dir, post_commit_seal) = copy_store_pair(&h.dir, &h.seal, &post_commit_root)?;

    // Spawn a brand-new OS process with zero prior memory to recover strictly from disk checkpoint.
    let child_out = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "k5_child_process_recovery_helper", "--nocapture"])
        .env("AIFINA_K5_RECOVERY_DIR", root.path())
        .output()?;
    assert!(
        child_out.status.success(),
        "child process recovery failed: stdout={} stderr={}",
        String::from_utf8_lossy(&child_out.stdout),
        String::from_utf8_lossy(&child_out.stderr)
    );
    let create_receipt = std::fs::read_to_string(root.path().join("recovered_receipt.txt"))?;
    CommandReceiptId::parse(&create_receipt)?;
    assert_eq!(create_receipt, lost_receipt_id);

    // Reopen primary host after child process finished for concurrency, rollback transfer, and K6 checks.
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

    // Verify rollback copy B with query_only kept ON throughout ALL reconciliation reads (never turned OFF),
    // then transfer accepted state into a reconciled rollback copy and re-read via docs.primary + workbench.
    let post_copy = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                post_commit_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                post_commit_seal.clone(),
            )
            .await?,
        ),
        dir: post_commit_dir.clone(),
        seal: post_commit_seal.clone(),
    };
    {
        let (copy_host, _, _, _) = post_copy.handle().settlement_ports();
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
        let ext_raw: String = conn.query_row(
            "SELECT CAST(ext AS TEXT) FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), R_DOC],
            |r| r.get(0),
        )?;
        let ext_val: Value = serde_json::from_str(&ext_raw)?;
        assert_eq!(ext_val["resources"], two_line_resources(WH_2));
        let receipt_row: String = conn.query_row(
            "SELECT cmd_receipt_id||'|'||idempotency_key FROM local_cmd_receipt WHERE org_id=?1 AND command_type='docs.create_primary'",
            [h.org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            receipt_row,
            format!("{create_receipt}|metadata-contract-{CREATE_KEY}")
        );
        let line_rows: Vec<String> = conn
            .prepare(&format!(
                "SELECT line_no||'|'||id||'|'||gross_minor FROM doc_primary_line WHERE org_id=?1 AND document_id='{R_DOC}' ORDER BY line_no"
            ))?
            .query_map([h.org.as_str()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            line_rows,
            [format!("1|{R_LINE_1}|10000"), format!("2|{R_LINE_2}|24050"),]
        );
        let moves_cnt: i64 = conn.query_row(
            &format!("SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{R_DOC}'"),
            [h.org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(moves_cnt, 0);
        // NOTE: PRAGMA query_only stays ON; tx is dropped without committing or flipping query_only OFF.
    }
    // Drop read-only handle without toggling query_only OFF (WAL checkpoint is a write).
    drop(post_copy);

    // Reconciled rollback target: copy frozen state (store + seal) after halting new ops and verify via standard readers.
    let reconciled_root = root.path().join("rollback_reconciled");
    let (reconciled_dir, reconciled_seal) =
        copy_store_pair(&post_commit_dir, &post_commit_seal, &reconciled_root)?;
    let mut reconciled = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                reconciled_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                reconciled_seal.clone(),
            )
            .await?,
        ),
        dir: reconciled_dir.clone(),
        seal: reconciled_seal.clone(),
    };
    assert_eq!(count_doc_effects(&reconciled).await?, (1, 1, 2, 1, 0));
    {
        let (_, _, rec_reads, rec_ctx) = reconciled.handle().settlement_ports();
        let rec_owner = rec_ctx?;
        let doc_json = rec_reads
            .execute(
                &rec_owner,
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
        let wb_json = rec_reads
            .execute(
                &rec_owner,
                QueryRequest {
                    view_key: "docs.workbench.drafts".into(),
                    filters: json!({"id": format!("={R_DOC}")}),
                    cursor: None,
                    limit: 3,
                },
            )
            .await?
            .data;
        assert_eq!(wb_json["items"][0]["resources"], two_line_resources(WH_2));
    }
    reconciled.close().await?;

    // Optional export for external rollback verification against the previous handler binary (89bd5628).
    if let Ok(export_root) = std::env::var("AIFINA_F05_ROLLBACK_EXPORT_DIR") {
        let export_path = std::path::Path::new(&export_root);
        let _ = copy_store_pair(
            &pre_commit_dir,
            &pre_commit_seal,
            &export_path.join("rollback_pre_commit"),
        )?;
        let _ = copy_store_pair(
            &post_commit_dir,
            &post_commit_seal,
            &export_path.join("rollback_post_commit"),
        )?;
        let _ = copy_store_pair(
            &reconciled_dir,
            &reconciled_seal,
            &export_path.join("rollback_reconciled"),
        )?;
        write_durable_file(
            &export_path.join("rollback_manifest.json"),
            serde_json::to_vec_pretty(&json!({
                "key": "F05",
                "orgId": h.org.to_string(),
                "docId": R_DOC,
                "number": "PT-340",
                "expectedPreCommit": {"exists": false, "draftCount": 0, "lineCount": 0, "createReceipts": 0, "movements": 0},
                "expectedPostCommit": {
                    "exists": true,
                    "status": "DRAFT",
                    "revision": 1,
                    "totalMinor": "34050",
                    "lines": [
                        {"id": R_LINE_1, "grossMinor": "10000", "warehouseId": WH_1, "itemVariantId": SKU_1},
                        {"id": R_LINE_2, "grossMinor": "24050", "warehouseId": WH_2, "itemVariantId": SKU_2}
                    ],
                    "createReceiptId": create_receipt,
                    "createIdempotencyKey": format!("metadata-contract-{CREATE_KEY}"),
                    "createReceipts": 1,
                    "saveReceipts": 0,
                    "movements": 0
                }
            }))?
            .as_slice(),
        )?;
    }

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

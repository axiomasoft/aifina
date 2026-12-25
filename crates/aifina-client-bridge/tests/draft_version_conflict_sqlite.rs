//! K7 optimistic version guard, full conflict diff, resource-map sync, typed path, and rollback on SQLite3MC.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");
use aifina_core::{ActorId, CommandReceiptId};
use aifina_docs::commands::PrimaryDocHandlers;
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_testkit::license::{signed_license, test_signing_key};

const V_DOC: &str = "doc_00000000000000000000000051";
const V_LINE_1: &str = "lin_00000000000000000000000051";
const V_LINE_2: &str = "lin_00000000000000000000000052";
const V_LINE_2B: &str = "lin_00000000000000000000000053";
const V_LINE_3: &str = "lin_00000000000000000000000054";
const V_DIR: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";

fn money(m: i64) -> Value {
    json!({"minor": m.to_string(), "currency": "RUB"})
}

fn amounts(m: i64) -> Value {
    json!({"net": money(m), "vat": money(0), "gross": money(m)})
}

fn line_with(id: &str, qty_units: i64, price_minor: i64, gross_minor: i64) -> Value {
    json!({
        "id": id,
        "qty_scaled_11": (qty_units * 100_000_000_000_i64).to_string(),
        "price_scaled_11": (price_minor * 1_000_000_000_i64).to_string(),
        "accepted_qty_scaled_11": null,
        "vat_rate": {"num": 0, "den": 1},
        "rounding": "HALF_UP",
        "totals": amounts(gross_minor),
        "traces": []
    })
}

fn doc_with_lines(signed_on: &str, lines: Vec<Value>, total_minor: i64) -> Value {
    json!({
        "header": {
            "id": V_DOC,
            "kind": "UPD_503",
            "economic_date": "2026-04-15",
            "doc_signed_on": signed_on,
            "edo_received_on": null,
            "accepted_on": null,
            "buyer_accept_code": null,
            "minor_exponent": 2,
            "totals": amounts(total_minor)
        },
        "lines": lines,
        "advance_invoices": []
    })
}

fn two_line_doc(second_minor: i64) -> Value {
    doc_with_lines(
        "2026-04-15",
        vec![
            line_with(V_LINE_1, 1, 10_000, 10_000),
            line_with(V_LINE_2, 1, second_minor, second_minor),
        ],
        10_000 + second_minor,
    )
}

fn res_entry(wh: &str, sku: &str) -> Value {
    json!({"scopeKind": "STOCK_SKU", "warehouseId": wh, "itemVariantId": sku})
}

fn create_call() -> Call {
    Call::new(
        "docs.create_primary",
        "v-create-34050",
        json!({
            "directionId": V_DIR,
            "document": two_line_doc(24_050),
            "renderData": {
                "sellerTitle": {"number": "PT-V340"},
                "resources": {
                    (V_LINE_1): res_entry(WH_1, SKU_1),
                    (V_LINE_2): res_entry(WH_2, SKU_2)
                }
            }
        }),
    )
}

fn save_call(key: &str, expected_rev: i64, doc: Value) -> Call {
    Call::new(
        "docs.save_primary",
        key,
        json!({
            "expectedDraftRevision": expected_rev,
            "document": doc
        }),
    )
}

fn save_call_with_resources(key: &str, expected_rev: i64, doc: Value, resources: Value) -> Call {
    Call::new(
        "docs.save_primary",
        key,
        json!({
            "expectedDraftRevision": expected_rev,
            "document": doc,
            "resources": resources
        }),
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

async fn start_v() -> Res<(tempfile::TempDir, Native)> {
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
    tx.conn()?.execute_batch(&format!(
        "INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{WH_2}','{SKU_2}',0,0);",
        native.org
    ))?;
    tx.commit()?;
    Ok((root, native))
}

#[tokio::test]
async fn k7_version_cas_race_conflict_diff_and_recovery_on_sqlite3mc() -> Res {
    let (root, mut h) = start_v().await?;

    // Create base DRAFT at revision 1, total 340.50 RUB (100.00 + 240.50).
    let created = h
        .send_dto(create_call())
        .await
        .map_err(|e| format!("{e:?}"))?;
    CommandReceiptId::parse(&created.cmd_receipt_id)?;
    assert!(!created.idempotency_replayed);
    assert_eq!(created.aggregate_id, V_DOC);
    assert_eq!(created.new_version, 1);

    // 1. Interrupt BEFORE commit on versioned update -> atomic rollback leaves r1 and 340.50 intact.
    h.batch(
        "CREATE TEMP TRIGGER stop_save_receipt AFTER INSERT ON local_cmd_receipt
         WHEN NEW.command_type='docs.save_primary' BEGIN SELECT RAISE(ABORT,'before_commit'); END;",
    )
    .await?;
    let (s, c, _) = h
        .send(save_call("save-interrupt-r1", 1, two_line_doc(23_550)))
        .await
        .err()
        .ok_or("interrupted save must fail")?;
    assert_eq!((s, c.as_str()), (500, "aifina.infra.sqlite_write_failed"));
    h.reopen().await?;
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        ["DRAFT|1|34050"]
    );
    assert!(
        h.rows("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.save_primary'")
            .await?
            .is_empty()
    );

    // 2. Reject invalid non-positive expectedDraftRevision (0 and -1) and mismatched envelope version.
    for bad_rev in [0, -1] {
        let (st, cd, _) = h
            .send(save_call(
                &format!("save-bad-rev-{bad_rev}"),
                bad_rev,
                two_line_doc(23_550),
            ))
            .await
            .err()
            .ok_or("non-positive revision must fail")?;
        assert_eq!(
            (st, cd.as_str()),
            (400, "aifina.validation.invalid_payload")
        );
    }
    let mut mismatched_env = envelope(
        &h.org,
        save_call("save-env-mismatch-1", 1, two_line_doc(23_550)),
    )?;
    mismatched_env.expected_version = Some(2);
    let env_err = dispatch_command(h.handle(), mismatched_env)
        .await
        .err()
        .ok_or("mismatched expectedVersion vs expectedDraftRevision must fail")?;
    assert_eq!(
        (env_err.status, env_err.code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );

    // Rollback boundary A (before r1 -> r2): isolate copy (store + seal) and keep query_only ON throughout verification.
    let pre_r2_root = root.path().join("rollback_before_r2");
    h.close().await?;
    let (pre_r2_dir, pre_r2_seal) = copy_store_pair(&h.dir, &h.seal, &pre_r2_root)?;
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
    let pre_r2 = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                pre_r2_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                pre_r2_seal.clone(),
            )
            .await?,
        ),
        dir: pre_r2_dir.clone(),
        seal: pre_r2_seal.clone(),
    };
    {
        let (pre_host, _, _, _) = pre_r2.handle().settlement_ports();
        let tx = pre_host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        assert!(
            conn.execute(
                "UPDATE doc_header SET draft_revision = 99 WHERE org_id = ?1 AND id = ?2",
                [h.org.as_str(), V_DOC],
            )
            .is_err()
        );
        let state: String = conn.query_row(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), V_DOC],
            |r| r.get(0),
        )?;
        assert_eq!(state, "DRAFT|1|34050");
        let ext_raw: String = conn.query_row(
            "SELECT CAST(ext AS TEXT) FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), V_DOC],
            |r| r.get(0),
        )?;
        let ext_val: Value = serde_json::from_str(&ext_raw)?;
        assert_eq!(ext_val["resources"][V_LINE_2]["warehouseId"], WH_2);
    }
    // Drop read-only handle without toggling query_only OFF (WAL checkpoint is a write).
    drop(pre_r2);

    // 3. F06-04: Race TWO independent author contexts via typed PrimaryDocHandlers (CommandBus),
    // retaining the actual losing author's TenantCtx for confirmation on r2.
    let (res_a, res_b, authors, win_key_base, lose_doc_pair) = {
        let (host, bus, queries, base_ctx) = h.handle().settlement_ports();
        let owner = base_ctx?;
        let mut author_a = owner.clone();
        author_a.actor_id = ActorId::generate();
        author_a.correlation_id = CommandReceiptId::generate();
        let mut author_b = owner.clone();
        author_b.actor_id = ActorId::generate();
        author_b.correlation_id = CommandReceiptId::generate();

        let doc_a = two_line_doc(23_550);
        let doc_b = two_line_doc(25_000);
        let handler = PrimaryDocHandlers(CqrsRepository {
            commands: bus,
            queries: &queries,
        });
        let barrier_tx = host.begin_immediate_write().await?;
        let barrier = tokio::sync::Barrier::new(3);
        let env_a = CommandEnvelope {
            command_key: "docs.save_primary".into(),
            idempotency_key: "metadata-contract-save-dev-a-typed-1".into(),
            payload: json!({"expectedDraftRevision": 1, "document": &doc_a}),
        };
        let env_b = CommandEnvelope {
            command_key: "docs.save_primary".into(),
            idempotency_key: "metadata-contract-save-dev-b-typed-1".into(),
            payload: json!({"expectedDraftRevision": 1, "document": &doc_b}),
        };
        let (res_a, res_b, ()) = tokio::join!(
            async {
                barrier.wait().await;
                handler.dispatch(&author_a, env_a).await
            },
            async {
                barrier.wait().await;
                handler.dispatch(&author_b, env_b).await
            },
            async {
                barrier.wait().await;
                tokio::task::yield_now().await;
                drop(barrier_tx);
            }
        );
        (
            res_a,
            res_b,
            (author_a, author_b),
            (doc_a, doc_b),
            (23_550_i64, 25_000_i64),
        )
    };
    let (author_a, author_b) = authors;
    let (doc_a, doc_b) = win_key_base;
    let (sec_a, sec_b) = lose_doc_pair;

    let (
        win_key,
        win_doc,
        win_second,
        lose_doc,
        lose_second,
        win_res,
        lose_res,
        win_actor,
        lose_actor,
    ) = match (res_a, res_b) {
        (Ok(w), Err(l)) => (
            "save-dev-a-typed-1",
            doc_a,
            sec_a,
            doc_b,
            sec_b,
            w,
            l,
            author_a,
            author_b,
        ),
        (Err(l), Ok(w)) => (
            "save-dev-b-typed-1",
            doc_b,
            sec_b,
            doc_a,
            sec_a,
            w,
            l,
            author_b,
            author_a,
        ),
        other => {
            return Err(format!("expected exactly one winner and one conflict: {other:?}").into());
        }
    };
    assert!(!win_res.idempotency_replayed);
    assert_eq!(win_res.data["draftRevision"], 2);
    assert_eq!(win_res.data["newVersion"], 2);
    assert_eq!(
        (lose_res.status, lose_res.code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );

    // Winner's version 2 is intact, zero movements.
    let win_total = 10_000 + win_second;
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        [format!("DRAFT|2|{win_total}")]
    );
    assert!(
        h.rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{V_DOC}'"
        ))
        .await?
        .is_empty()
    );

    // F06-01: Verify replay from a different actor is refused (403 actor binding),
    // while winner's replay after close/reopen returns the original receipt with newVersion == 2.
    h.reopen().await?;
    let wrong_actor_err = h
        .send_dto(save_call(win_key, 1, win_doc.clone()))
        .await
        .err()
        .ok_or("replay from different actor must be rejected")?;
    assert_eq!(
        (wrong_actor_err.status, wrong_actor_err.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    let replay_res = {
        let (_, bus, queries, _) = h.handle().settlement_ports();
        let handler = PrimaryDocHandlers(CqrsRepository {
            commands: bus,
            queries: &queries,
        });
        let mut win_replay_ctx = win_actor.clone();
        win_replay_ctx.correlation_id = CommandReceiptId::generate();
        handler
            .dispatch(
                &win_replay_ctx,
                CommandEnvelope {
                    command_key: "docs.save_primary".into(),
                    idempotency_key: format!("metadata-contract-{win_key}"),
                    payload: json!({"expectedDraftRevision": 1, "document": &win_doc}),
                },
            )
            .await
            .map_err(|e| format!("{e:?}"))?
    };
    assert!(replay_res.idempotency_replayed);
    assert_eq!(
        replay_res.cmd_receipt_id.as_str(),
        win_res.cmd_receipt_id.as_str()
    );
    assert_eq!(replay_res.data["newVersion"], 2);

    // F06-06: Prior revision r1 (34050) remains recoverable from local_cmd_receipt history.
    let prior_history = h
        .rows("SELECT new_version||'|'||payload_jcs FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'")
        .await?;
    assert_eq!(prior_history.len(), 1);
    let (prior_ver, prior_json) = prior_history[0]
        .split_once('|')
        .ok_or("malformed receipt row")?;
    assert_eq!(prior_ver, "1");
    let prior_val: Value = serde_json::from_str(prior_json)?;
    assert_eq!(
        prior_val["document"]["header"]["totals"]["gross"]["minor"],
        "34050"
    );
    assert_eq!(
        prior_val["renderData"]["resources"][V_LINE_2]["warehouseId"],
        WH_2
    );

    // F06-06: Rollback copy after r1 -> r2 (isolated store + seal) preserves r2, history, and serves legacy reader under query_only.
    let rollback_root = root.path().join("rollback_after_r2");
    h.close().await?;
    let (rollback_dir, rollback_seal) = copy_store_pair(&h.dir, &h.seal, &rollback_root)?;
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
    let rb = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                rollback_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                rollback_seal.clone(),
            )
            .await?,
        ),
        dir: rollback_dir.clone(),
        seal: rollback_seal.clone(),
    };
    assert_eq!(
        rb.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        [format!("DRAFT|2|{win_total}")]
    );
    assert_eq!(
        rb.rows("SELECT CAST(count(*) AS TEXT) FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.create_primary'").await?,
        ["1"]
    );
    assert_eq!(
        rb.rows("SELECT CAST(count(*) AS TEXT) FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.save_primary'").await?,
        ["1"]
    );
    assert!(
        rb.rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{V_DOC}'"
        ))
        .await?
        .is_empty()
    );
    {
        let (rb_host, _, _, _) = rb.handle().settlement_ports();
        let tx = rb_host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        assert!(
            conn.execute(
                "UPDATE doc_header SET draft_revision = 99 WHERE org_id = ?1 AND id = ?2",
                [h.org.as_str(), V_DOC],
            )
            .is_err(),
            "query_only r2 rollback copy must block writes"
        );
        let state: String = conn.query_row(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), V_DOC],
            |r| r.get(0),
        )?;
        assert_eq!(state, format!("DRAFT|2|{win_total}"));
        let ext_raw: String = conn.query_row(
            "SELECT CAST(ext AS TEXT) FROM doc_header WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), V_DOC],
            |r| r.get(0),
        )?;
        let ext_val: Value = serde_json::from_str(&ext_raw)?;
        assert_eq!(ext_val["resources"][V_LINE_1]["warehouseId"], WH_1);
        assert_eq!(ext_val["resources"][V_LINE_2]["warehouseId"], WH_2);
        let lines: Vec<String> = conn
            .prepare(&format!(
                "SELECT line_no||'|'||id||'|'||gross_minor FROM doc_primary_line WHERE org_id=?1 AND document_id='{V_DOC}' ORDER BY line_no"
            ))?
            .query_map([h.org.as_str()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            lines,
            [
                format!("1|{V_LINE_1}|10000"),
                format!("2|{V_LINE_2}|{win_second}"),
            ]
        );
        let receipts_cnt: i64 = conn.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type IN ('docs.create_primary','docs.save_primary')",
            [h.org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(receipts_cnt, 2);
        // NOTE: PRAGMA query_only remains ON; never toggled OFF on the frozen rollback copy.
    }
    // Drop read-only handle without toggling query_only OFF (WAL checkpoint is a write).
    drop(rb);

    // Reconciled rollback target after halting new ops (isolated store + seal): preserves r2, history, both lines, and resources.
    let reconciled_r2_root = root.path().join("rollback_reconciled_r2");
    let (reconciled_r2_dir, reconciled_r2_seal) =
        copy_store_pair(&rollback_dir, &rollback_seal, &reconciled_r2_root)?;
    let mut reconciled_r2 = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                reconciled_r2_dir.clone(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                reconciled_r2_seal.clone(),
            )
            .await?,
        ),
        dir: reconciled_r2_dir.clone(),
        seal: reconciled_r2_seal.clone(),
    };
    {
        let (_, _, rec_reads, rec_ctx) = reconciled_r2.handle().settlement_ports();
        let rec_owner = rec_ctx?;
        let read_r2 = rec_reads
            .execute(
                &rec_owner,
                QueryRequest {
                    view_key: "docs.primary".into(),
                    filters: json!({"id": V_DOC}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data;
        assert_eq!(
            read_r2["header"]["totals"]["gross"]["minor"],
            win_total.to_string()
        );
        assert_eq!(read_r2["lines"].as_array().map(Vec::len), Some(2));
        let wb_r2 = rec_reads
            .execute(
                &rec_owner,
                QueryRequest {
                    view_key: "docs.workbench.drafts".into(),
                    filters: json!({"id": format!("={V_DOC}")}),
                    cursor: None,
                    limit: 3,
                },
            )
            .await?
            .data;
        assert_eq!(wb_r2["items"][0]["revision"], 2);
        assert_eq!(
            wb_r2["items"][0]["resources"][V_LINE_1]["warehouseId"],
            WH_1
        );
        assert_eq!(
            wb_r2["items"][0]["resources"][V_LINE_2]["warehouseId"],
            WH_2
        );
    }
    reconciled_r2.close().await?;

    // Optional export for external rollback verification against the previous handler binary (89bd5628).
    if let Ok(export_root) = std::env::var("AIFINA_F06_ROLLBACK_EXPORT_DIR") {
        let export_path = std::path::Path::new(&export_root);
        let _ = copy_store_pair(
            &pre_r2_dir,
            &pre_r2_seal,
            &export_path.join("rollback_before_r2"),
        )?;
        let _ = copy_store_pair(
            &rollback_dir,
            &rollback_seal,
            &export_path.join("rollback_after_r2"),
        )?;
        let _ = copy_store_pair(
            &reconciled_r2_dir,
            &reconciled_r2_seal,
            &export_path.join("rollback_reconciled_r2"),
        )?;
        std::fs::write(
            export_path.join("rollback_manifest.json"),
            serde_json::to_vec_pretty(&json!({
                "key": "F06",
                "orgId": h.org.to_string(),
                "docId": V_DOC,
                "number": "PT-V340",
                "expectedBeforeR2": {
                    "exists": true,
                    "status": "DRAFT",
                    "revision": 1,
                    "totalMinor": "34050",
                    "lines": [
                        {"id": V_LINE_1, "grossMinor": "10000", "warehouseId": WH_1, "itemVariantId": SKU_1},
                        {"id": V_LINE_2, "grossMinor": "24050", "warehouseId": WH_2, "itemVariantId": SKU_2}
                    ],
                    "createReceipts": 1,
                    "saveReceipts": 0,
                    "movements": 0
                },
                "expectedAfterR2": {
                    "exists": true,
                    "status": "DRAFT",
                    "revision": 2,
                    "totalMinor": win_total.to_string(),
                    "lines": [
                        {"id": V_LINE_1, "grossMinor": "10000", "warehouseId": WH_1, "itemVariantId": SKU_1},
                        {"id": V_LINE_2, "grossMinor": win_second.to_string(), "warehouseId": WH_2, "itemVariantId": SKU_2}
                    ],
                    "priorCreateReceiptVersion": 1,
                    "priorCreateTotalMinor": "34050",
                    "createReceiptId": created.cmd_receipt_id,
                    "saveReceiptId": win_res.cmd_receipt_id.as_str(),
                    "createReceipts": 1,
                    "saveReceipts": 1,
                    "movements": 0
                }
            }))?,
        )?;
    }

    // F06-02: Conflict diff when document is IDENTICAL and ONLY resources differ (line 2 warehouse).
    let res_only_err = dispatch_command(
        h.handle(),
        envelope(
            &h.org,
            save_call_with_resources(
                "save-resource-only-conflict-1",
                1,
                win_doc.clone(),
                json!({
                    (V_LINE_1): res_entry(WH_1, SKU_1),
                    (V_LINE_2): res_entry(WH_1, SKU_2)
                }),
            ),
        )?,
    )
    .await
    .err()
    .ok_or("stale revision with differing resource map must conflict with resource diff")?;
    assert_eq!(
        (res_only_err.status, res_only_err.code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    assert!(
        res_only_err
            .field_errors
            .iter()
            .any(|v| v.field_pointer == format!("/resources/{V_LINE_2}")
                && v.message.contains(WH_2)
                && v.message.contains(WH_1)),
        "missing /resources/{V_LINE_2} diff: {:?}",
        res_only_err.field_errors
    );

    // F06-02: Conflict diff with SAME gross (qty 2 * price/2) and changed header doc_signed_on!
    let half_win = win_second / 2;
    let same_gross_doc = doc_with_lines(
        "2026-04-16",
        vec![
            line_with(V_LINE_1, 1, 10_000, 10_000),
            line_with(V_LINE_2, 2, half_win, win_second),
        ],
        win_total,
    );
    let sg_err = dispatch_command(
        h.handle(),
        envelope(
            &h.org,
            save_call("save-same-gross-diff-1", 1, same_gross_doc),
        )?,
    )
    .await
    .err()
    .ok_or("stale revision with same gross must return detailed conflict")?;
    assert_eq!(
        (sg_err.status, sg_err.code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    assert!(
        sg_err
            .field_errors
            .iter()
            .any(|v| v.field_pointer == "/header/doc_signed_on"
                && v.message
                    .contains("current=2026-04-15 submitted=2026-04-16")),
        "missing doc_signed_on diff: {:?}",
        sg_err.field_errors
    );
    assert!(
        sg_err
            .field_errors
            .iter()
            .any(|v| v.field_pointer == format!("/lines/{V_LINE_2}/qty_scaled_11")),
        "missing qty diff: {:?}",
        sg_err.field_errors
    );
    assert!(
        sg_err
            .field_errors
            .iter()
            .any(|v| v.field_pointer == format!("/lines/{V_LINE_2}/price_scaled_11")),
        "missing price diff: {:?}",
        sg_err.field_errors
    );

    // Foreign org gets plain 409 without leaked line diffs.
    let peer_org = OrgId::generate();
    let peer_tenant = TenantId::generate();
    let peer_tx = h
        .handle()
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    organization(peer_tx.conn()?, &peer_org, &peer_tenant)?;
    peer_tx.commit()?;
    let (_, bus, _, ctx) = h.handle().settlement_ports();
    {
        let mut peer_ctx = ctx?;
        peer_ctx.org_id = peer_org;
        peer_ctx.tenant_id = peer_tenant;
        peer_ctx.correlation_id = CommandReceiptId::generate();
        bus.dispatch(
            &peer_ctx,
            CommandEnvelope {
                command_key: "lic.envelope.override".into(),
                idempotency_key: format!("license-{}", peer_ctx.org_id),
                payload: serde_json::from_str(&signed_license(&test_signing_key())?)?,
            },
        )
        .await?;
        peer_ctx.correlation_id = CommandReceiptId::generate();
        let peer_err = bus
            .dispatch(
                &peer_ctx,
                CommandEnvelope {
                    command_key: "docs.save_primary".into(),
                    idempotency_key: "peer-save-attempt-1".into(),
                    payload: save_call("peer-save", 1, two_line_doc(20_000)).body,
                },
            )
            .await
            .err()
            .ok_or("peer must be denied")?;
        assert_eq!(peer_err.status, 409);
        assert!(peer_err.violations.is_empty());
    }

    // F06-04: Losing author confirms their ACTUAL saved document on r2 strictly in lose_actor context -> r3!
    let mut lose_confirm_ctx = lose_actor.clone();
    lose_confirm_ctx.correlation_id = CommandReceiptId::generate();
    let confirm_receipt = {
        let (_, bus, queries, _) = h.handle().settlement_ports();
        let handler = PrimaryDocHandlers(CqrsRepository {
            commands: bus,
            queries: &queries,
        });
        handler
            .dispatch(
                &lose_confirm_ctx,
                CommandEnvelope {
                    command_key: "docs.save_primary".into(),
                    idempotency_key: "metadata-contract-save-confirm-r2".into(),
                    payload: json!({
                        "expectedDraftRevision": 2,
                        "document": &lose_doc
                    }),
                },
            )
            .await
            .map_err(|e| format!("losing author confirm failed: {e:?}"))?
    };
    assert!(!confirm_receipt.idempotency_replayed);
    assert_eq!(confirm_receipt.data["draftRevision"], 3);
    assert_eq!(confirm_receipt.data["newVersion"], 3);
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        [format!("DRAFT|3|{}", 10_000 + lose_second)]
    );

    // F06-03: Empty resources map `{}` on a non-empty 2-line receipt MUST be rejected (422),
    // leaving r3, both lines, and original warehouses untouched.
    let (empty_res_st, empty_res_cd, _) = h
        .send(save_call_with_resources(
            "save-empty-res-rejected-1",
            3,
            lose_doc.clone(),
            json!({}),
        ))
        .await
        .err()
        .ok_or("empty resources map on non-empty draft must be rejected")?;
    assert_eq!(
        (empty_res_st, empty_res_cd.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT CAST(draft_revision AS TEXT) FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        ["3"]
    );
    {
        let (_, _, reads, ctx) = h.handle().settlement_ports();
        let owner = ctx?;
        let wb = reads
            .execute(
                &owner,
                QueryRequest {
                    view_key: "docs.workbench.drafts".into(),
                    filters: json!({"id": format!("={V_DOC}")}),
                    cursor: None,
                    limit: 3,
                },
            )
            .await?
            .data;
        assert_eq!(wb["items"][0]["resources"][V_LINE_1]["warehouseId"], WH_1);
        assert_eq!(wb["items"][0]["resources"][V_LINE_2]["warehouseId"], WH_2);
    }

    // F06-03: If stored ext.resources is already empty `{}`, omitting `resources` on update is ALSO rejected (422).
    let saved_ext = h
        .rows(&format!(
            "SELECT CAST(ext AS TEXT) FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?
        .into_iter()
        .next()
        .ok_or("missing ext")?;
    let mut cleared_ext: Value = serde_json::from_str(&saved_ext)?;
    cleared_ext["resources"] = json!({});
    let cleared_sql = format!(
        "UPDATE doc_header SET ext='{}' WHERE org_id='{}' AND id='{V_DOC}'",
        serde_json::to_string(&cleared_ext)?.replace('\'', "''"),
        h.org
    );
    h.batch(&cleared_sql).await?;
    let (omitted_st, omitted_cd, _) = h
        .send(save_call(
            "save-omitted-on-empty-ext-1",
            3,
            lose_doc.clone(),
        ))
        .await
        .err()
        .ok_or("omitted resources against stored empty map must be rejected")?;
    assert_eq!(
        (omitted_st, omitted_cd.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    let restore_sql = format!(
        "UPDATE doc_header SET ext='{}' WHERE org_id='{}' AND id='{V_DOC}'",
        saved_ext.replace('\'', "''"),
        h.org
    );
    h.batch(&restore_sql).await?;

    // F06-03: Replacing line 2 ID WITHOUT updated resources is rejected (422) BEFORE write.
    let renamed_doc = doc_with_lines(
        "2026-04-15",
        vec![
            line_with(V_LINE_1, 1, 10_000, 10_000),
            line_with(V_LINE_2B, 1, lose_second, lose_second),
        ],
        10_000 + lose_second,
    );
    let (orphan_st, orphan_cd, _) = h
        .send(save_call("save-rename-no-res-1", 3, renamed_doc.clone()))
        .await
        .err()
        .ok_or("orphan resource map must be rejected")?;
    assert_eq!(
        (orphan_st, orphan_cd.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT CAST(draft_revision AS TEXT) FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        ["3"]
    );

    // F06-03: Add line 3 WITH updated resources -> r4.
    let three_line_doc = doc_with_lines(
        "2026-04-15",
        vec![
            line_with(V_LINE_1, 1, 10_000, 10_000),
            line_with(V_LINE_2, 1, lose_second, lose_second),
            line_with(V_LINE_3, 1, 5_000, 5_000),
        ],
        15_000 + lose_second,
    );
    let r4 = h
        .send_dto(save_call_with_resources(
            "save-add-line-3-res",
            3,
            three_line_doc,
            json!({
                (V_LINE_1): res_entry(WH_1, SKU_1),
                (V_LINE_2): res_entry(WH_2, SKU_2),
                (V_LINE_3): res_entry(WH_1, SKU_1)
            }),
        ))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(r4.new_version, 4);

    // F06-03: Remove line 3 and rename line 2 -> V_LINE_2B WITH updated resources -> r5.
    let r5 = h
        .send_dto(save_call_with_resources(
            "save-rename-with-res-5",
            4,
            renamed_doc,
            json!({
                (V_LINE_1): res_entry(WH_1, SKU_1),
                (V_LINE_2B): res_entry(WH_2, SKU_2)
            }),
        ))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(r5.new_version, 5);

    // Re-read confirms V_LINE_2B and WH_2 stay aligned, then posting succeeds!
    let (_, _, reads, ctx) = h.handle().settlement_ports();
    {
        let owner = ctx?;
        let page = reads
            .execute(
                &owner,
                QueryRequest {
                    view_key: "docs.workbench.drafts".into(),
                    filters: json!({"id": format!("={V_DOC}")}),
                    cursor: None,
                    limit: 3,
                },
            )
            .await?
            .data;
        assert_eq!(page["items"][0]["revision"], 5);
        assert_eq!(
            page["items"][0]["resources"][V_LINE_2B]["warehouseId"],
            WH_2
        );
        assert!(page["items"][0]["resources"].get(V_LINE_2).is_none());
    }

    let post_dto = h
        .send_dto(Call::new(
            "docs.post_primary",
            "post-after-rename-r5",
            json!({
                "docId": V_DOC,
                "expectedDraftRevision": 5,
                "resources": {
                    (V_LINE_1): res_entry(WH_1, SKU_1),
                    (V_LINE_2B): res_entry(WH_2, SKU_2)
                }
            }),
        ))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!post_dto.idempotency_replayed);
    assert_eq!(
        h.rows(&format!(
            "SELECT warehouse_id||'|'||amount_minor FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{V_DOC}' ORDER BY warehouse_id"
        ))
        .await?,
        [format!("{WH_1}|10000"), format!("{WH_2}|{lose_second}")]
    );

    // Legacy bare PrimaryDocument save against existing document fails with 409.
    let (leg_st, leg_cd, _) = h
        .send(Call::new(
            "docs.save_primary",
            "legacy-bare-save",
            two_line_doc(24_050),
        ))
        .await
        .err()
        .ok_or("legacy bare save must not overwrite existing document")?;
    assert_eq!(
        (leg_st, leg_cd.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    h.close().await?;
    Ok(())
}

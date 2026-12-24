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

    // 3. F06-04: Race TWO independent author contexts via typed PrimaryDocHandlers (CommandBus).
    let (res_a, res_b, win_key_base, lose_doc_pair) = {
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
        (res_a, res_b, (doc_a, doc_b), (23_550_i64, 25_000_i64))
    };
    let (doc_a, doc_b) = win_key_base;
    let (sec_a, sec_b) = lose_doc_pair;

    let (win_key, win_doc, win_second, lose_doc, lose_second, win_res, lose_res) =
        match (res_a, res_b) {
            (Ok(w), Err(l)) => ("save-dev-a-typed-1", doc_a, sec_a, doc_b, sec_b, w, l),
            (Err(l), Ok(w)) => ("save-dev-b-typed-1", doc_b, sec_b, doc_a, sec_a, w, l),
            other => {
                return Err(
                    format!("expected exactly one winner and one conflict: {other:?}").into(),
                );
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

    // F06-01: Verify winner's DTO new_version == 2 directly on replay after close/reopen.
    h.reopen().await?;
    let replay_dto = h
        .send_dto(save_call(win_key, 1, win_doc))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(replay_dto.idempotency_replayed);
    assert_eq!(replay_dto.cmd_receipt_id, win_res.cmd_receipt_id.as_str());
    assert_eq!(replay_dto.new_version, 2);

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

    // F06-06: Rollback copy after r1 -> r2 preserves r2, history, and serves legacy reader under query_only.
    let rollback_dir = root.path().join("rollback_after_r2");
    h.close().await?;
    copy_store_dir(&h.dir, &rollback_dir)?;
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
    let mut rb = Native {
        org: h.org.clone(),
        core: Some(
            open_local_core(
                rollback_dir.to_string_lossy().into_owned(),
                h.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                h.seal.clone(),
            )
            .await?,
        ),
        dir: rollback_dir.to_string_lossy().into_owned(),
        seal: h.seal.clone(),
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
        let (rb_host, _, rb_reads, rb_ctx) = rb.handle().settlement_ports();
        let rb_owner = rb_ctx?;
        let tx = rb_host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch("PRAGMA query_only = ON;")?;
        assert!(
            conn.execute(
                "UPDATE doc_header SET draft_revision = 99 WHERE org_id = ?1 AND id = ?2",
                [h.org.as_str(), V_DOC],
            )
            .is_err()
        );
        conn.execute_batch("PRAGMA query_only = OFF;")?;
        drop(tx);
        let read_r2 = rb_reads
            .execute(
                &rb_owner,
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
    }
    rb.close().await?;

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

    // F06-01: Losing author confirms their ACTUAL saved document on r2 -> DTO new_version == 3!
    let confirm_dto = h
        .send_dto(save_call("save-confirm-r2", 2, lose_doc))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!confirm_dto.idempotency_replayed);
    assert_eq!(confirm_dto.new_version, 3);
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        [format!("DRAFT|3|{}", 10_000 + lose_second)]
    );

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

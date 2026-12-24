//! K7 optimistic version guard and conflict comparison for primary draft updates on SQLite3MC.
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
use aifina_testkit::license::{signed_license, test_signing_key};

const V_DOC: &str = "doc_00000000000000000000000051";
const V_LINE_1: &str = "lin_00000000000000000000000051";
const V_LINE_2: &str = "lin_00000000000000000000000052";
const V_DIR: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";

fn two_line_doc(second_minor: i64) -> Value {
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
        "header": {
            "id": V_DOC,
            "kind": "UPD_503",
            "economic_date": "2026-04-15",
            "doc_signed_on": "2026-04-15",
            "edo_received_on": null,
            "accepted_on": null,
            "buyer_accept_code": null,
            "minor_exponent": 2,
            "totals": amounts(total)
        },
        "lines": [line(V_LINE_1, first_minor), line(V_LINE_2, second_minor)],
        "advance_invoices": []
    })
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
                    (V_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                    (V_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
                }
            }
        }),
    )
}

fn save_call(key: &str, expected_rev: i64, second_minor: i64) -> Call {
    Call::new(
        "docs.save_primary",
        key,
        json!({
            "expectedDraftRevision": expected_rev,
            "document": two_line_doc(second_minor)
        }),
    )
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
    let (_root, mut h) = start_v().await?;

    // Create base DRAFT at revision 1, total 340.50 RUB (100.00 + 240.50).
    let (create_id, replayed, doc_id) =
        h.send(create_call()).await.map_err(|e| format!("{e:?}"))?;
    CommandReceiptId::parse(&create_id)?;
    assert!(!replayed);
    assert_eq!(doc_id, V_DOC);

    // 1. Interrupt BEFORE commit on versioned update -> atomic rollback leaves r1 and 340.50 intact.
    h.batch(
        "CREATE TEMP TRIGGER stop_save_receipt AFTER INSERT ON local_cmd_receipt
         WHEN NEW.command_type='docs.save_primary' BEGIN SELECT RAISE(ABORT,'before_commit'); END;",
    )
    .await?;
    let (s, c, _) = h
        .send(save_call("save-interrupt", 1, 23_550))
        .await
        .expect_err("interrupted save must fail");
    assert_eq!((s, c.as_str()), (500, "aifina.infra.sqlite_write_failed"));
    h.reopen().await?;
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        ["DRAFT|1|34050"]
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT id||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1 AND document_id='{V_DOC}' ORDER BY line_no"
        ))
        .await?,
        [format!("{V_LINE_1}|10000"), format!("{V_LINE_2}|24050")]
    );
    assert!(
        h.rows("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.save_primary'")
            .await?
            .is_empty()
    );

    // 2. Reject invalid non-positive expectedDraftRevision (0 and -1).
    for bad_rev in [0, -1] {
        let (st, cd, _) = h
            .send(save_call(
                &format!("save-bad-rev-{bad_rev}"),
                bad_rev,
                23_550,
            ))
            .await
            .expect_err("non-positive revision must fail");
        assert_eq!(
            (st, cd.as_str()),
            (400, "aifina.validation.invalid_payload")
        );
    }

    // 3. K7: Race two devices saving line 2 with the same expectedDraftRevision=1.
    let dev_a = save_call("save-dev-a", 1, 23_550);
    let dev_b = save_call("save-dev-b", 1, 25_000);
    let (res_a, res_b) = h.race(dev_a, dev_b).await?;
    let (win_call, win_second, lose_call, lose_second, win_res, lose_res) = match (&res_a, &res_b) {
        (Ok(_), Err(_)) => (
            save_call("save-dev-a", 1, 23_550),
            23_550_i64,
            save_call("save-dev-b", 1, 25_000),
            25_000_i64,
            res_a,
            res_b,
        ),
        (Err(_), Ok(_)) => (
            save_call("save-dev-b", 1, 25_000),
            25_000_i64,
            save_call("save-dev-a", 1, 23_550),
            23_550_i64,
            res_b,
            res_a,
        ),
        other => {
            return Err(format!("expected exactly one winner and one conflict: {other:?}").into());
        }
    };
    let (win_receipt, win_replayed, _) = win_res.map_err(|e| format!("{e:?}"))?;
    assert!(!win_replayed);
    let (lose_status, lose_code, _) = lose_res.expect_err("loser must fail");
    assert_eq!(
        (lose_status, lose_code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );

    // Winner's version 2 is intact, ext/resources preserved, zero movements.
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

    // Inspect losing author's conflict payload directly via dispatch_command for field_errors comparison.
    let conflict_wire = dispatch_command(h.handle(), envelope(&h.org, lose_call)?)
        .await
        .err()
        .ok_or("stale revision must return structured conflict")?;
    assert_eq!(
        (conflict_wire.status, conflict_wire.code.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    assert!(
        conflict_wire.detail.contains("expected 1, actual 2"),
        "detail={}",
        conflict_wire.detail
    );
    let header_diff = conflict_wire
        .field_errors
        .iter()
        .find(|v| v.field_pointer == "/header/totals/gross/minor")
        .ok_or("missing header diff")?;
    assert!(
        header_diff
            .message
            .contains(&format!("current={win_total} RUB"))
    );
    assert!(
        header_diff
            .message
            .contains(&format!("submitted={} RUB", 10_000 + lose_second))
    );
    let line_diff = conflict_wire
        .field_errors
        .iter()
        .find(|v| v.field_pointer == format!("/lines/{V_LINE_2}/totals/gross/minor"))
        .ok_or("missing line 2 diff")?;
    assert!(
        line_diff
            .message
            .contains(&format!("current={win_second} RUB"))
    );
    assert!(
        line_diff
            .message
            .contains(&format!("submitted={lose_second} RUB"))
    );

    // 4. Reopen and replay winner's save key -> same receipt, idempotency_replayed=true, rev stays 2.
    h.reopen().await?;
    let (replay_receipt, replay_flag, _) = h.send(win_call).await.map_err(|e| format!("{e:?}"))?;
    assert!(replay_flag);
    assert_eq!(replay_receipt, win_receipt);

    // Resources/warehouses in doc_header.ext remain intact across update.
    let (_, _, reads, ctx) = h.handle().settlement_ports();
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
    assert_eq!(page["items"][0]["revision"], 2);
    assert_eq!(page["items"][0]["resources"][V_LINE_1]["warehouseId"], WH_1);
    assert_eq!(page["items"][0]["resources"][V_LINE_2]["warehouseId"], WH_2);
    drop(reads);

    // 5. Foreign org gets plain 409 without leaked line diffs.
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
    // License the peer org before probing document scope (otherwise 402 license gate triggers first).
    let (_, bus, _, _) = h.handle().settlement_ports();
    let mut peer_ctx = owner.clone();
    peer_ctx.org_id = peer_org;
    peer_ctx.tenant_id = peer_tenant;
    peer_ctx.correlation_id = CommandReceiptId::generate();
    let admitted = bus
        .dispatch(
            &peer_ctx,
            aifina_ports::CommandEnvelope {
                command_key: "lic.envelope.override".into(),
                idempotency_key: format!("license-{}", peer_ctx.org_id),
                payload: serde_json::from_str(&signed_license(&test_signing_key())?)?,
            },
        )
        .await?;
    assert!(!admitted.idempotency_replayed);
    peer_ctx.correlation_id = CommandReceiptId::generate();
    let peer_err = bus
        .dispatch(
            &peer_ctx,
            aifina_ports::CommandEnvelope {
                command_key: "docs.save_primary".into(),
                idempotency_key: "peer-save-attempt-1".into(),
                payload: save_call("peer-save", 1, 20_000).body,
            },
        )
        .await
        .err()
        .ok_or("peer must be denied")?;
    assert_eq!(peer_err.status, 409);
    assert!(
        peer_err.violations.is_empty(),
        "peer must not see diff violations: {:?}",
        peer_err.violations
    );

    // 6. Losing author confirms on new base (expectedDraftRevision=2) -> transitions cleanly 2 -> 3.
    let (confirm_receipt, confirm_replayed, _) = h
        .send(save_call("save-confirm-r2", 2, lose_second))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!confirm_replayed);
    CommandReceiptId::parse(&confirm_receipt)?;
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{V_DOC}'"
        ))
        .await?,
        [format!("DRAFT|3|{}", 10_000 + lose_second)]
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT id||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1 AND document_id='{V_DOC}' ORDER BY line_no"
        ))
        .await?,
        [
            format!("{V_LINE_1}|10000"),
            format!("{V_LINE_2}|{lose_second}"),
        ]
    );
    assert!(
        h.rows(&format!(
            "SELECT recorder_doc_id FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{V_DOC}'"
        ))
        .await?
        .is_empty()
    );

    // 7. Legacy bare PrimaryDocument save against existing revision 3 fails with 409 (backward compat).
    let (leg_st, leg_cd, _) = h
        .send(Call::new(
            "docs.save_primary",
            "legacy-bare-save",
            two_line_doc(24_050),
        ))
        .await
        .expect_err("legacy bare save must not overwrite existing draft");
    assert_eq!(
        (leg_st, leg_cd.as_str()),
        (409, "aifina.ledger.draft_revision_conflict")
    );
    h.close().await?;
    Ok(())
}

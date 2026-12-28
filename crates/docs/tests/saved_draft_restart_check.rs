//! Diagnostic SQLite3MC verification for finding a saved two-line receipt draft after restart (K5/K8).
#![forbid(unsafe_code)]

use aifina_docs::workbench::{IntentScope, PendingPosts};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, SessionId, TenantCtx, TenantId,
};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use zeroize::Zeroizing;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DOC_TARGET: &str = "doc_00000000000000000000000041";
const DOC_EXTRA_1: &str = "doc_00000000000000000000000001";
const DOC_EXTRA_2: &str = "doc_00000000000000000000000002";
const DOC_EXTRA_3: &str = "doc_00000000000000000000000003";
const LINE_1: &str = "lin_00000000000000000000000041";
const LINE_2: &str = "lin_00000000000000000000000042";
const LINE_2_NEW: &str = "lin_00000000000000000000000099";
const DIR_ALLOWED: &str = "dir_00000000000000000000000006";
const DIR_OTHER: &str = "dir_00000000000000000000000009";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const NOW_MS: i64 = 1_776_211_200_000;

fn role_ctx(org: OrgId, tenant: TenantId, role: &str, directions: &str) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.into(),
        visible_direction_ids: directions.into(),
        read_sensitive: true,
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn seed_org(conn: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'DiagCo','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
        [org.as_str(), tenant.as_str()],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_ALLOWED}',0,'Main','main',TRUE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_OTHER}',0,'Other','other',TRUE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO inv_availability_slot VALUES('{org}','STOCK_SKU','{WH_1}','{SKU_1}',0,0) ON CONFLICT DO NOTHING;
         INSERT INTO inv_availability_slot VALUES('{org}','STOCK_SKU','{WH_2}','{SKU_2}',0,0) ON CONFLICT DO NOTHING;
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES('{org}','REGISTER','2026-04','OPEN',1,'fixture',0) ON CONFLICT DO NOTHING;
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;"
    ))?;
    Ok(())
}

fn primary_doc(doc_id: &str, line1: &str, line2: &str, second_minor: i64) -> Value {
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
            "id": doc_id,
            "kind": "UPD_503",
            "economic_date": "2026-04-15",
            "doc_signed_on": "2026-04-15",
            "edo_received_on": null,
            "accepted_on": null,
            "buyer_accept_code": null,
            "minor_exponent": 2,
            "totals": amounts(total)
        },
        "lines": [line(line1, first_minor), line(line2, second_minor)],
        "advance_invoices": []
    })
}

fn create_payload(
    doc_id: &str,
    number: &str,
    line1: &str,
    line2: &str,
    second_minor: i64,
) -> Value {
    json!({
        "directionId": DIR_ALLOWED,
        "document": primary_doc(doc_id, line1, line2, second_minor),
        "renderData": {
            "sellerTitle": {"number": number},
            "resources": {
                (line1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (line2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        }
    })
}

fn open_db(path: &std::path::Path) -> Res<SqliteLifecycleHost> {
    let key = Zeroizing::new([42u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn count_i64(conn: &Connection, sql: &str, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(sql, [org.as_str()], |r| r.get(0))?)
}

fn query_str(conn: &Connection, sql: &str, org: &OrgId) -> Res<String> {
    Ok(conn.query_row(sql, [org.as_str()], |r| r.get(0))?)
}

#[tokio::test]
async fn diagnose_saved_draft_restart_k5_k8_and_f06_recheck() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("diag_f07.db");
    let k8_copy_path = dir.path().join("diag_f07_k8_reopen.db");
    let checkpoint_path = dir.path().join("diag_f07.checkpoint.json");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let peer_org = OrgId::generate();
    let peer_tenant = TenantId::generate();
    let doc_id = DocumentId::parse(DOC_TARGET)?;
    let create_key = "diag-create-pt340";
    let create_body = create_payload(DOC_TARGET, "PT-340", LINE_1, LINE_2, 24_050);

    // Phase 1: freeze K5 create intent to disk BEFORE send, commit DB, discard response, drop host.
    let scope = IntentScope::new(
        "desktop-sqlite",
        db_path.to_string_lossy().as_ref(),
        org.clone(),
        "chief_accountant",
    )?;
    let foreign_scope = IntentScope::new(
        "desktop-sqlite",
        db_path.to_string_lossy().as_ref(),
        org.clone(),
        "external_auditor",
    )?;
    let mut pending = PendingPosts::new_scoped(scope.clone())?;
    assert!(pending.submit_create(create_key, &create_body, Some(0), [0, 0])?);
    std::fs::write(&checkpoint_path, pending.checkpoint()?)?;
    drop(pending);

    {
        let host = open_db(&db_path)?;
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_org(tx.conn()?, &org, &tenant)?;
        seed_org(tx.conn()?, &peer_org, &peer_tenant)?;
        let ctx = role_ctx(org.clone(), tenant.clone(), "chief_accountant", "*");
        let res = tax::command(
            tx.conn()?,
            &ctx,
            "docs.create_primary",
            &create_body,
            create_key,
            NOW_MS,
        )?;
        let parsed: Value = serde_json::from_str(&res)?;
        assert_eq!(parsed["aggregateId"], DOC_TARGET);
        // Commit succeeds; response is discarded to simulate transport drop after acceptance (K5).
        tx.commit()?;
    } // host dropped => full process/DB close (simulated restart)

    // Snapshot DB right after K5 commit for isolated K8 reopen-without-review diagnostic probe.
    std::fs::copy(&db_path, &k8_copy_path)?;

    // Phase 2: reopen from disk (K5). Resume frozen intent, verify outbox record, search by number.
    let raw_checkpoint = std::fs::read_to_string(&checkpoint_path)?;
    assert_eq!(
        PendingPosts::resume_scoped(&foreign_scope, &raw_checkpoint)
            .err()
            .map(|e| e.status),
        Some(403)
    );
    assert_eq!(
        PendingPosts::resume(&org, &raw_checkpoint)
            .err()
            .map(|e| e.status),
        Some(403)
    );
    let resumed = PendingPosts::resume_scoped(&scope, &raw_checkpoint)?;
    let frozen_cmd = resumed.create_command(&doc_id)?;
    assert_eq!(frozen_cmd.command_key, "docs.create_primary");
    assert_eq!(frozen_cmd.idempotency_key, create_key);

    {
        let host = open_db(&db_path)?;
        let tx = host.begin_immediate_write().await?;
        let ctx = role_ctx(org.clone(), tenant.clone(), "chief_accountant", "*");

        // Verify tax::command enqueued exactly one creation record in sync_outbox (no duplicate).
        // Full local_cmd_receipt idempotency replay is verified on CommandBus in receipt_draft_recovery_sqlite.
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM sync_outbox WHERE org_id=?1 AND item_type='docs.create_primary' AND idempotency_key='{create_key}' AND aggregate_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            1
        );
        // Re-reading the frozen intent after restart keeps command and key identical.
        let frozen_again = resumed.create_command(&doc_id)?;
        assert_eq!(frozen_again.command_key, frozen_cmd.command_key);
        assert_eq!(frozen_again.idempotency_key, frozen_cmd.idempotency_key);

        let search = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.search",
            &json!({"id": "PT-340"}),
            NOW_MS,
        )?
        .data;
        assert_eq!(
            search["items"],
            json!([{"id": DOC_TARGET, "label": "PT-340"}])
        );

        let d1 = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.drafts",
            &json!({"id": format!("={DOC_TARGET}")}),
            NOW_MS,
        )?
        .data;
        let d2 = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.drafts",
            &json!({"id": format!("={DOC_TARGET}")}),
            NOW_MS,
        )?
        .data;
        let item1 = &d1["items"][0];
        let item2 = &d2["items"][0];
        assert_eq!(item1["id"], DOC_TARGET);
        assert_eq!(item1["number"], "PT-340");
        assert_eq!(item1["revision"], 1);
        assert_eq!(
            item1["lines"][0],
            json!({"id": LINE_1, "amount": {"minor": "10000", "currency": "RUB"}})
        );
        assert_eq!(
            item1["lines"][1],
            json!({"id": LINE_2, "amount": {"minor": "24050", "currency": "RUB"}})
        );
        assert_eq!(item1["resources"][LINE_1]["warehouseId"], WH_1);
        assert_eq!(item1["resources"][LINE_2]["warehouseId"], WH_2);
        // Observation: drafts view mints fresh cmdId / idempotencyKey on every reload!
        assert_ne!(item1["cmdId"], item2["cmdId"]);
        assert_ne!(item1["idempotencyKey"], item2["idempotencyKey"]);
        // Observation: drafts view omits document total, directionId, qty_scaled_11, price_scaled_11.
        assert!(item1.get("totals").is_none() && item1.get("total_minor").is_none());
        assert!(item1.get("directionId").is_none());
        assert!(item1["lines"][0].get("qty_scaled_11").is_none());

        // Full read via docs.primary has qty, price, and header total 34050, but omits status/revision/resources/number.
        let full = tax::query(
            tx.conn()?,
            &ctx,
            "docs.primary",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        assert_eq!(
            full["header"]["totals"]["gross"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(full["lines"][0]["qty_scaled_11"], "100000000000");
        assert_eq!(full["lines"][1]["qty_scaled_11"], "100000000000");
        assert!(full.get("status").is_none() && full.get("draft_revision").is_none());
        assert!(full.get("resources").is_none() && full.get("number").is_none());

        // Preliminary movements preview for DRAFT returns empty items (only reads fin_journal_corr_pair).
        let rsbu_pre = tax::query(
            tx.conn()?,
            &ctx,
            "studio.posting_preview.rsbu",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        let mgmt_pre = tax::query(
            tx.conn()?,
            &ctx,
            "studio.posting_preview.mgmt",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        assert_eq!(rsbu_pre["items"], json!([]));
        assert_eq!(mgmt_pre["items"], json!([]));
        assert_eq!(rsbu_pre["documentStatus"], "DRAFT");
        assert_eq!(
            rsbu_pre["totals"]["gross"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(
            rsbu_pre["preliminaryMovements"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(rsbu_pre["previewToken"].as_str().map(str::len), Some(64));
        assert_eq!(rsbu_pre["previewToken"], mgmt_pre["previewToken"]);

        // Foreign org and hidden direction isolation.
        let peer_ctx = role_ctx(
            peer_org.clone(),
            peer_tenant.clone(),
            "chief_accountant",
            "*",
        );
        assert_eq!(
            tax::query(
                tx.conn()?,
                &peer_ctx,
                "docs.workbench.search",
                &json!({"id": "PT-340"}),
                NOW_MS
            )?
            .data["items"],
            json!([])
        );
        let peer_get = tax::query(
            tx.conn()?,
            &peer_ctx,
            "docs.primary",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        );
        assert_eq!(peer_get.err().map(|e| e.status), Some(404));

        let restricted_ctx = role_ctx(org.clone(), tenant.clone(), "chief_accountant", DIR_OTHER);
        assert_eq!(
            tax::query(
                tx.conn()?,
                &restricted_ctx,
                "docs.workbench.search",
                &json!({"id": "PT-340"}),
                NOW_MS
            )?
            .data["items"],
            json!([])
        );
        assert_eq!(
            tax::query(
                tx.conn()?,
                &restricted_ctx,
                "docs.primary",
                &json!({"id": DOC_TARGET}),
                NOW_MS
            )
            .err()
            .map(|e| e.status),
            Some(404)
        );

        // Exact DB invariants before posting: 1 DRAFT at 34050, 0 movements, 0 journal entries.
        assert_eq!(
            query_str(
                tx.conn()?,
                &format!(
                    "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id='{DOC_TARGET}'"
                ),
                &org
            )?,
            "DRAFT|1|34050"
        );
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            0
        );
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM fin_journal_entry WHERE org_id=?1 AND document_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            0
        );

        // Verify silent LIMIT 3 truncation on queue and search when 4 drafts exist.
        for (idx, doc_id, num) in [
            (1, DOC_EXTRA_1, "PT-001"),
            (2, DOC_EXTRA_2, "PT-002"),
            (3, DOC_EXTRA_3, "PT-003"),
        ] {
            let l1 = format!("lin_00000000000000000000000{idx}01");
            let l2 = format!("lin_00000000000000000000000{idx}02");
            let c = role_ctx(org.clone(), tenant.clone(), "chief_accountant", "*");
            tax::command(
                tx.conn()?,
                &c,
                "docs.create_primary",
                &create_payload(doc_id, num, &l1, &l2, 24_050),
                &format!("diag-extra-{idx}"),
                NOW_MS,
            )?;
        }
        let search_all = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.search",
            &json!({"id": "PT-"}),
            NOW_MS,
        )?;
        assert_eq!(search_all.data["items"].as_array().map(Vec::len), Some(3));
        assert!(search_all.next_cursor.is_none());
        let found_ids: Vec<&str> = search_all.data["items"]
            .as_array()
            .ok_or("items")?
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert!(
            !found_ids.contains(&DOC_TARGET),
            "DOC_TARGET truncated beyond LIMIT 3"
        );
        // Specific filter still finds DOC_TARGET.
        let search_exact = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.search",
            &json!({"id": "PT-340"}),
            NOW_MS,
        )?;
        assert_eq!(
            search_exact.data["items"],
            json!([{"id": DOC_TARGET, "label": "PT-340"}])
        );

        // Phase 3: K8 — revoke doc.primary.post permission (external_auditor) -> 403, 0 movements.
        let no_post_ctx = role_ctx(org.clone(), tenant.clone(), "external_auditor", "*");
        let post_body = json!({
            "docId": DOC_TARGET,
            "expectedDraftRevision": 1,
            "resources": {
                (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        });
        let revoked_err = tax::command(
            tx.conn()?,
            &no_post_ctx,
            "docs.post_primary",
            &post_body,
            "diag-post-revoked",
            NOW_MS,
        )
        .expect_err("missing doc.primary.post must deny");
        assert_eq!(revoked_err.status, 403);
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            0
        );

        // Phase 4: K8 — close period with doc.primary.post granted -> 409 period_locked, 0 movements.
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=2 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        let period_err = tax::command(
            tx.conn()?,
            &ctx,
            "docs.post_primary",
            &post_body,
            "diag-post-closed-period",
            NOW_MS,
        )
        .expect_err("closed period must deny");
        assert_eq!(
            (period_err.status, period_err.code.as_str()),
            (409, "aifina.ledger.period_locked")
        );
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            0
        );

        // Reopen period and check F06 re-check condition: edit saved draft r1->r2 (240.50 -> 235.50, total 335.50).
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='OPEN', lock_epoch=3 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        let save_r2 = json!({
            "expectedDraftRevision": 1,
            "document": primary_doc(DOC_TARGET, LINE_1, LINE_2, 23_550)
        });
        let mut ctx_r2 = ctx.clone();
        ctx_r2.correlation_id = CommandReceiptId::generate();
        let r2_res: Value = serde_json::from_str(&tax::command(
            tx.conn()?,
            &ctx_r2,
            "docs.save_primary",
            &save_r2,
            "diag-save-r2",
            NOW_MS,
        )?)?;
        assert_eq!(
            r2_res,
            json!({"aggregateId": DOC_TARGET, "draftRevision": 2})
        );

        // Confirm F06-03 defect live: replacing line key LINE_2 -> LINE_2_NEW leaves stale ext.resources.
        // F06-03 fix verification: replacing LINE_2 -> LINE_2_NEW without updated resources
        // is rejected with 422 before writing, so ext.resources can never drift from doc lines.
        let save_r3_stale_res = json!({
            "expectedDraftRevision": 2,
            "document": primary_doc(DOC_TARGET, LINE_1, LINE_2_NEW, 23_550)
        });
        let mut ctx_r3_reject = ctx.clone();
        ctx_r3_reject.correlation_id = CommandReceiptId::generate();
        let reject_err = tax::command(
            tx.conn()?,
            &ctx_r3_reject,
            "docs.save_primary",
            &save_r3_stale_res,
            "diag-save-r3-reject-orphan",
            NOW_MS,
        )
        .expect_err("line key replacement without updated resources must fail with 422");
        assert_eq!(reject_err.status, 422);

        // Supplying the matching resources map updates doc lines and ext.resources atomically.
        let save_r3_new_key = json!({
            "expectedDraftRevision": 2,
            "document": primary_doc(DOC_TARGET, LINE_1, LINE_2_NEW, 23_550),
            "resources": {
                (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (LINE_2_NEW): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        });
        let mut ctx_r3 = ctx.clone();
        ctx_r3.correlation_id = CommandReceiptId::generate();
        let r3_res: Value = serde_json::from_str(&tax::command(
            tx.conn()?,
            &ctx_r3,
            "docs.save_primary",
            &save_r3_new_key,
            "diag-save-r3-new-key",
            NOW_MS,
        )?)?;
        assert_eq!(
            r3_res,
            json!({"aggregateId": DOC_TARGET, "draftRevision": 3})
        );
        let d3 = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.drafts",
            &json!({"id": format!("={DOC_TARGET}")}),
            NOW_MS,
        )?
        .data;
        let line_ids: Vec<&str> = d3["items"][0]["lines"]
            .as_array()
            .ok_or("lines")?
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        assert_eq!(line_ids, vec![LINE_1, LINE_2_NEW]);
        assert!(d3["items"][0]["resources"].get(LINE_2).is_none());
        assert!(d3["items"][0]["resources"].get(LINE_2_NEW).is_some());

        // Posting DOC_TARGET with the aligned resources returned by workbench.drafts succeeds.
        let fixed_post = json!({
            "docId": DOC_TARGET,
            "expectedDraftRevision": 3,
            "resources": d3["items"][0]["resources"]
        });
        let mut ctx_ok = ctx.clone();
        ctx_ok.correlation_id = CommandReceiptId::generate();
        tax::command(
            tx.conn()?,
            &ctx_ok,
            "docs.post_primary",
            &fixed_post,
            "diag-post-ok",
            NOW_MS,
        )?;
        assert_eq!(
            query_str(
                tx.conn()?,
                &format!(
                    "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id='{DOC_TARGET}'"
                ),
                &org
            )?,
            "POSTED|3|33550"
        );
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            2
        );
        // Once POSTED, docs.workbench.search and docs.workbench.drafts no longer find DOC_TARGET.
        let after_search = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.search",
            &json!({"id": "PT-340"}),
            NOW_MS,
        )?
        .data;
        assert_eq!(after_search["items"], json!([]));
        let after_drafts = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.drafts",
            &json!({"id": format!("={DOC_TARGET}")}),
            NOW_MS,
        )?
        .data;
        assert!(
            after_drafts["items"]
                .as_array()
                .ok_or("items")?
                .iter()
                .all(|v| v["id"] != DOC_TARGET)
        );
        // Confirm docs.primary still reads the POSTED document with 33550.
        let after_primary = tax::query(
            tx.conn()?,
            &ctx,
            "docs.primary",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        assert_eq!(
            after_primary["header"]["totals"]["gross"],
            json!({"minor": "33550", "currency": "RUB"})
        );
        // Confirm F03b-05 docs.workbench.posted_snapshot preserves revision, resources and number.
        let posted_snap = tax::query(
            tx.conn()?,
            &ctx,
            "docs.workbench.posted_snapshot",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        assert_eq!(posted_snap["revision"], 3);
        assert_eq!(posted_snap["ext"]["sellerTitle"]["number"], "PT-340");
        assert!(posted_snap["ext"]["resources"].get(LINE_2_NEW).is_some());
        assert_eq!(
            tax::query(
                tx.conn()?,
                &peer_ctx,
                "docs.workbench.posted_snapshot",
                &json!({"id": DOC_TARGET}),
                NOW_MS,
            )
            .err()
            .map(|e| e.status),
            Some(404)
        );
        tx.commit()?;
    }

    // Phase 5: K8 isolated snapshot — restore permission & reopen period, check whether fresh review is enforced.
    {
        let host = open_db(&k8_copy_path)?;
        let tx = host.begin_immediate_write().await?;
        let ctx = role_ctx(org.clone(), tenant.clone(), "chief_accountant", "*");
        let no_post_ctx = role_ctx(org.clone(), tenant.clone(), "external_auditor", "*");
        let post_body = json!({
            "docId": DOC_TARGET,
            "expectedDraftRevision": 1,
            "resources": {
                (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        });
        assert_eq!(
            tax::command(
                tx.conn()?,
                &no_post_ctx,
                "docs.post_primary",
                &post_body,
                "diag-k8-revoked",
                NOW_MS
            )
            .expect_err("no post permission")
            .status,
            403
        );
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=2 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        assert_eq!(
            tax::command(
                tx.conn()?,
                &ctx,
                "docs.post_primary",
                &post_body,
                "diag-k8-closed",
                NOW_MS
            )
            .expect_err("closed period")
            .status,
            409
        );
        // Reopen period (lock_epoch=3) and restore chief_accountant context.
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='OPEN', lock_epoch=3 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        // Draft posting preview refreshes with the reopened period epoch (3) and a valid token.
        let reopened_pre = tax::query(
            tx.conn()?,
            &ctx,
            "studio.posting_preview.rsbu",
            &json!({"id": DOC_TARGET}),
            NOW_MS,
        )?
        .data;
        assert_eq!(reopened_pre["items"], json!([]));
        assert_eq!(
            reopened_pre["periodLock"],
            json!({"status": "OPEN", "epoch": 3})
        );
        assert_eq!(reopened_pre["postAllowed"], true);
        assert_eq!(
            reopened_pre["previewToken"].as_str().map(str::len),
            Some(64)
        );
        // Wire contract denies unknown review acknowledgement fields (deny_unknown_fields on Post).
        let mut with_review = post_body.clone();
        with_review["reviewedLockEpoch"] = json!(3);
        let mut ctx_unknown = ctx.clone();
        ctx_unknown.correlation_id = CommandReceiptId::generate();
        assert_eq!(
            tax::command(
                tx.conn()?,
                &ctx_unknown,
                "docs.post_primary",
                &with_review,
                "diag-k8-review-field",
                NOW_MS
            )
            .expect_err("Post rejects unknown reviewedLockEpoch field")
            .status,
            400
        );
        // Diagnostic observation: old post_body succeeds immediately with NO server-side fresh review gate.
        let mut ctx_reopen = ctx.clone();
        ctx_reopen.correlation_id = CommandReceiptId::generate();
        tax::command(
            tx.conn()?,
            &ctx_reopen,
            "docs.post_primary",
            &post_body,
            "diag-k8-reopen-no-review",
            NOW_MS,
        )?;
        assert_eq!(
            query_str(
                tx.conn()?,
                &format!(
                    "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=?1 AND id='{DOC_TARGET}'"
                ),
                &org
            )?,
            "POSTED|1|34050"
        );
        assert_eq!(
            count_i64(
                tx.conn()?,
                &format!(
                    "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_TARGET}'"
                ),
                &org
            )?,
            2
        );
        tx.commit()?;
    }

    eprintln!(
        "DIAG_OK: K5_restart_found=true k5_intent_frozen_and_outbox_1=true fresh_cmd_id_on_reload=true \
         limit3_truncation_reproduced=true k8_revoked_post=403 k8_closed_period=409 \
         k8_review_field_rejected_400=true k8_reopen_posts_without_server_review_gate=true \
         f06_orphan_resources_rejected_422=true f06_resources_synced_on_replace=true \
         posted_absent_from_search=true posted_snapshot_restored=true"
    );
    Ok(())
}

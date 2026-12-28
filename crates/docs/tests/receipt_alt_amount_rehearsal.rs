//! Real SQLite 3.54+ end-to-end rehearsal for an alternate receipt amount
//! (120,00 + 240,51 = 360,51 RUB): baseline snapshot, pre-write editor shutdown
//! and scoped intent recovery, normal posting, post-confirmation shutdown with
//! compatible reader & idempotent replay, full F16 storno + F17c compensation +
//! F17a replacement on 360,51 RUB, 4-reader K19 verification, and baseline restore.
#![forbid(unsafe_code)]

use aifina_docs::{
    storage::{
        APPROVED_COMPENSATION_METHOD, COMPENSATE_STOCK, COMPLETE_REPLACEMENT, REPLACEMENT_RESUME,
        ReceiptReplacementReceipt, ReplacementResumeState, StockCompensationReceipt,
    },
    workbench::{Edit, IntentScope, PendingPosts},
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, JournalEntryId,
    Money, OrgId, ProblemDetails, QtyMicro, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ledger::{
    adapters::{
        journal::{FullStornoDispatchPayload, RED_STORNO_ONCE},
        queries::query as parse_query,
    },
    application::red_storno_service::{
        FullStornoReceipt, FullStornoRequest, StockCompensationCheck, StockPositionCheck,
        StornoSourceExpectation,
    },
    domain::journal::storno::StornoMode,
};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, journal, metadata::query_metadata, tax},
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use zeroize::Zeroizing;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DOC_ORIG: &str = "doc_00000000000000000000000091";
const DOC_REPL: &str = "doc_00000000000000000000000092";
const DOC_COMPETING: &str = "doc_00000000000000000000000093";
const LINE_1: &str = "lin_00000000000000000000000091";
const LINE_2: &str = "lin_00000000000000000000000092";
const RLINE_1: &str = "lin_00000000000000000000000093";
const RLINE_2: &str = "lin_00000000000000000000000094";
const DIR_MAIN: &str = "dir_00000000000000000000000006";
const DIR_OTHER: &str = "dir_00000000000000000000000099";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const ACC_STOCK: &str = "acc_01J00000000000000000000041";
const ACC_PAYABLE: &str = "acc_01J00000000000000000000060";
const ACV_STOCK: &str = "acv_01J00000000000000000000041";
const ACV_PAYABLE: &str = "acv_01J00000000000000000000060";
const NOW_MS: i64 = 1_776_297_600_000;
const FIRST_MINOR: i64 = 12_000;
const SECOND_MINOR: i64 = 24_051;
const TOTAL_MINOR: i64 = 36_051;

fn make_ctx(
    org: &OrgId,
    tenant: &TenantId,
    role: &str,
    visible_dirs: &str,
    actor_kind: ActorKind,
) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        actor_id: ActorId::generate(),
        actor_kind,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.into(),
        visible_direction_ids: visible_dirs.into(),
        read_sensitive: true,
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_sqlite(path: &std::path::Path) -> Res<SqliteLifecycleHost> {
    let key = Zeroizing::new([0x91u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn seed_sqlite(conn: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    let settings = canonicalize_jcs_string(&json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU", "MGMT"],
            "rules": {
                "stockDebitAccountId": ACC_STOCK,
                "payableCreditAccountId": ACC_PAYABLE
            },
            "allowedAccountIds": [ACC_STOCK, ACC_PAYABLE],
            "requirePostingPreview": false
        }
    }))?;
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'AltAmountOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
        [org.as_str(), tenant.as_str(), settings.as_str()],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES
         ('{org}','{DIR_MAIN}',0,'Main','main',TRUE,'/'),
         ('{org}','{DIR_OTHER}',0,'Other','other',TRUE,'/');
         INSERT INTO inv_availability_slot VALUES
         ('{org}','STOCK_SKU','{WH_1}','{SKU_1}',0,0),
         ('{org}','STOCK_SKU','{WH_2}','{SKU_2}',0,0);
         INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{org}','{ACC_STOCK}',1000,'STK','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_PAYABLE}',1000,'PAY','SHARED','active_passive','RUB','2026-01-01');
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{org}','{ACV_STOCK}',1000,'{ACC_STOCK}','STK','balance','active',TRUE,'{{\"en\":\"Stock\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_PAYABLE}',1000,'{ACC_PAYABLE}','PAY','balance','active_passive',TRUE,'{{\"en\":\"Payable\"}}','/','2026-01-01',1000);
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES
         ('{org}','REGISTER','2026-04','OPEN',1,'fixture',0),
         ('{org}','RSBU','2026-04','OPEN',1,'fixture',0),
         ('{org}','MGMT','2026-04','OPEN',1,'fixture',0);
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;"
    ))?;
    Ok(())
}

fn receipt_doc_json(doc_id: &str, l1: &str, l2: &str, m1: i64, m2: i64) -> Value {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amt = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": "100000000000",
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amt(m),
            "traces": []
        })
    };
    json!({
        "header": {
            "id": doc_id,
            "kind": "UPD_503",
            "economic_date": "2026-04-16",
            "doc_signed_on": "2026-04-16",
            "edo_received_on": null,
            "accepted_on": "2026-04-16",
            "buyer_accept_code": "1",
            "minor_exponent": 2,
            "totals": amt(m1 + m2)
        },
        "lines": [line(l1, m1), line(l2, m2)],
        "advance_invoices": []
    })
}

fn resources_for(l1: &str, l2: &str) -> Value {
    json!({
        l1: {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        l2: {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
    })
}

async fn run_cmd(
    host: &mut SqliteLifecycleHost,
    ctx: &TenantCtx,
    cmd: &str,
    idem: &str,
    payload: &Value,
) -> Result<String, ProblemDetails> {
    let tx = host
        .begin_immediate_write()
        .await
        .map_err(|e| ProblemDetails::from_code("test.tx", e.to_string()))?;
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    let out = tax::command(
        tx.conn()
            .map_err(|e| ProblemDetails::from_code("test.conn", e.to_string()))?,
        &call_ctx,
        cmd,
        payload,
        idem,
        NOW_MS,
    )?;
    tx.commit()
        .map_err(|e| ProblemDetails::from_code("test.commit", e.to_string()))?;
    Ok(out)
}

fn available_for(conn: &Connection, org: &OrgId, wh: &str, sku: &str) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(available_qty_micro),0) FROM inv_availability_slot
         WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3",
        params![org.as_str(), wh, sku],
        |r| r.get(0),
    )?)
}

fn net_stock_valuation(conn: &Connection, org: &OrgId, wh: &str, sku: &str) -> Res<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(movement_sign * qty_micro), 0), COALESCE(SUM(amount_minor), 0)
         FROM accum_generic_movement
         WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3",
        params![org.as_str(), wh, sku],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn table_count(conn: &Connection, table: &str, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE org_id=?1"),
        [org.as_str()],
        |r| r.get(0),
    )?)
}

fn trial_balance_totals(conn: &Connection, ctx: &TenantCtx, book: &str) -> Res<(i64, i64)> {
    let sel = parse_query("fin.trial_balance", r#"{"currency":"RUB"}"#)?
        .ok_or("missing trial_balance selector")?;
    let data = query_metadata(conn, ctx, false, sel)?.data;
    let rows = data.as_array().ok_or("expected trial balance array")?;
    let (mut dr, mut cr) = (0_i64, 0_i64);
    for row in rows {
        if row["bookCode"].as_str() != Some(book)
            || !row["period"]
                .as_str()
                .is_some_and(|p| p.starts_with("2026-04"))
        {
            continue;
        }
        let parse_minor = |v: &Value| -> i64 {
            v.get("minor")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
                .or_else(|| v.as_i64())
                .unwrap_or(0)
        };
        dr += parse_minor(&row["turnoverDr"]);
        cr += parse_minor(&row["turnoverCr"]);
    }
    Ok((dr, cr))
}

#[tokio::test]
async fn sqlite_alt_amount_36051_editor_shutdown_replacement_and_rollback() -> Res {
    let dir = tempfile::tempdir()?;
    let active_db = dir.path().join("alt_amount_active.sqlite");
    let baseline_copy = dir.path().join("alt_amount_baseline.sqlite");
    let audit_copy = dir.path().join("alt_amount_audit.sqlite");

    let org = OrgId::generate();
    let foreign_org = OrgId::generate();
    let tenant = TenantId::generate();
    let orig_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);
    let storno_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);
    let repl_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);
    let other_dir_ctx = make_ctx(
        &org,
        &tenant,
        "chief_accountant",
        DIR_OTHER,
        ActorKind::Human,
    );
    let cfo_ctx = make_ctx(&org, &tenant, "cfo", "*", ActorKind::Human);

    // 0. Seed baseline DB and persist an untouched baseline copy for rollback proof.
    let host = open_sqlite(&active_db)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        assert_eq!(trial_balance_totals(tx.conn()?, &orig_ctx, "RSBU")?, (0, 0));
        assert_eq!(trial_balance_totals(tx.conn()?, &orig_ctx, "MGMT")?, (0, 0));
        assert_eq!(table_count(tx.conn()?, "doc_header", &org)?, 0);
        tx.commit()?;
    }
    drop(host);
    std::fs::copy(&active_db, &baseline_copy)?;

    // 1. K26 pre-write editor shutdown: create DRAFT 120,00 + 240,51 = 360,51 RUB,
    // freeze scoped PendingPosts checkpoint, close editor & DB, then resume.
    let mut host = open_sqlite(&active_db)?;
    let create_payload = json!({
        "directionId": DIR_MAIN,
        "renderData": {"sellerTitle": {"number": "UPD-ALT-36051"}},
        "document": receipt_doc_json(DOC_ORIG, LINE_1, LINE_2, FIRST_MINOR, SECOND_MINOR)
    });
    run_cmd(
        &mut host,
        &orig_ctx,
        "docs.create_primary",
        "k-alt-create-36051",
        &create_payload,
    )
    .await?;

    let scope = IntentScope::new(
        "desktop-sqlite",
        "alt_amount_active.sqlite",
        org.clone(),
        orig_ctx.actor_id.as_str(),
    )?;
    let post_cmd_id = CommandReceiptId::generate();
    let post_key = format!("post-{post_cmd_id}");
    let draft_item = json!({
        "id": DOC_ORIG,
        "orgId": org,
        "revision": 1,
        "cmdId": post_cmd_id,
        "idempotencyKey": post_key,
        "resources": resources_for(LINE_1, LINE_2)
    });
    let mut queue = PendingPosts::new_scoped(scope.clone())?;
    assert!(queue.submit(Edit::capture(draft_item, Some(1), [0, 5]))?);
    let checkpoint_jcs = queue.checkpoint()?;
    drop(queue);
    drop(host); // Editor shut down BEFORE write.

    // Reopen: zero side effects persisted; scoped checkpoint restores exact allowed input;
    // foreign org scope is rejected with 403.
    let foreign_scope = IntentScope::new(
        "desktop-sqlite",
        "alt_amount_active.sqlite",
        foreign_org,
        orig_ctx.actor_id.as_str(),
    )?;
    assert_eq!(
        PendingPosts::resume_scoped(&foreign_scope, &checkpoint_jcs)
            .unwrap_err()
            .status,
        403
    );
    let resumed_queue = PendingPosts::resume_scoped(&scope, &checkpoint_jcs)?;
    let orig_doc_id = DocumentId::parse(DOC_ORIG)?;
    let frozen_post_cmd = resumed_queue.command(&orig_doc_id)?;
    assert_eq!(frozen_post_cmd.idempotency_key, post_key);

    let mut host = open_sqlite(&active_db)?;
    {
        let tx = host.begin_immediate_write().await?;
        let draft_doc = tax::query(
            tx.conn()?,
            &orig_ctx,
            "docs.primary",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 1,
        )?
        .data;
        assert_eq!(draft_doc["lines"][0]["totals"]["gross"]["minor"], "12000");
        assert_eq!(draft_doc["lines"][1]["totals"]["gross"]["minor"], "24051");
        assert_eq!(draft_doc["header"]["totals"]["gross"]["minor"], "36051");
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 0);
        assert_eq!(table_count(tx.conn()?, "accum_generic_movement", &org)?, 0);
        assert_eq!(trial_balance_totals(tx.conn()?, &orig_ctx, "RSBU")?, (0, 0));
        assert_eq!(trial_balance_totals(tx.conn()?, &orig_ctx, "MGMT")?, (0, 0));
    }

    // 2. Normal posting of 360,51 RUB using the resumed frozen command.
    let post_receipt_raw = run_cmd(
        &mut host,
        &orig_ctx,
        &frozen_post_cmd.command_key,
        &frozen_post_cmd.idempotency_key,
        &frozen_post_cmd.payload,
    )
    .await?;
    let post_receipt_data: Value = serde_json::from_str(&post_receipt_raw)?;
    let post_payload_jcs = canonicalize_jcs_string(&frozen_post_cmd.payload)?;
    let post_receipt = aifina_ports::CommandReceipt {
        cmd_receipt_id: post_cmd_id.clone(),
        status_code: 200,
        data: post_receipt_data,
        idempotency_replayed: false,
    };

    // Post-confirmation shutdown: close editor & DB, reopen on fresh compatible reader.
    drop(host);
    let mut host = open_sqlite(&active_db)?;

    // Compatible reader verifies the exact post receipt binding and rejects tampered replay.
    aifina_docs::workbench::verify_post_replay(
        &org,
        &frozen_post_cmd.idempotency_key,
        &post_payload_jcs,
        &post_receipt,
    )?;
    let mut tampered_receipt = post_receipt.clone();
    tampered_receipt.data["revision"] = json!(99);
    assert_eq!(
        aifina_docs::workbench::verify_post_replay(
            &org,
            &frozen_post_cmd.idempotency_key,
            &post_payload_jcs,
            &tampered_receipt,
        )
        .unwrap_err()
        .status,
        409
    );
    let mut ack_queue = PendingPosts::resume_scoped(&scope, &checkpoint_jcs)?;
    assert!(ack_queue.acknowledge(&orig_doc_id, &post_receipt));
    assert_eq!(ack_queue.posted(&orig_doc_id), Some(&post_cmd_id));

    let (orig_entry_id, orig_group_id) = {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let snap = tax::query(
            conn,
            &orig_ctx,
            "docs.workbench.posted_snapshot",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 2,
        )?
        .data;
        assert_eq!(snap["header"]["totals"]["gross"]["minor"], "36051");

        let jgrp = tax::query(
            conn,
            &orig_ctx,
            "docs.workbench.journal_group",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 3,
        )?
        .data;
        let entries = jgrp["entries"].as_array().ok_or("missing entries array")?;
        assert_eq!(entries.len(), 2); // RSBU + MGMT linked together.

        assert_eq!(available_for(conn, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(conn, &org, WH_2, SKU_2)?, 1_000_000);
        assert_eq!(
            trial_balance_totals(conn, &orig_ctx, "RSBU")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
        assert_eq!(
            trial_balance_totals(conn, &orig_ctx, "MGMT")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
        assert_eq!(table_count(conn, "accum_generic_movement", &org)?, 2);

        let (eid, gid): (String, String) = conn.query_row(
            "SELECT id, posting_group_id FROM fin_journal_entry
             WHERE org_id=?1 AND document_id=?2 AND book_code='RSBU'",
            params![org.as_str(), DOC_ORIG],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        (JournalEntryId::parse(&eid)?, JournalEntryId::parse(&gid)?)
    };

    // Direct re-entry after POSTED fails closed (409) with zero duplicate lines, movements, or entries.
    let reenter_err = run_cmd(
        &mut host,
        &orig_ctx,
        &frozen_post_cmd.command_key,
        &frozen_post_cmd.idempotency_key,
        &frozen_post_cmd.payload,
    )
    .await
    .unwrap_err();
    assert_eq!(reenter_err.status, 409);
    assert_eq!(reenter_err.code, "aifina.ledger.draft_revision_conflict");
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(table_count(conn, "doc_primary_line", &org)?, 2);
        assert_eq!(table_count(conn, "accum_generic_movement", &org)?, 2);
        assert_eq!(table_count(conn, "fin_journal_entry", &org)?, 2);
        assert_eq!(
            trial_balance_totals(conn, &orig_ctx, "RSBU")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
    }

    // Wrong role & hidden direction cannot read/post protected data.
    assert_eq!(
        run_cmd(
            &mut host,
            &cfo_ctx,
            COMPENSATE_STOCK,
            "k-alt-cfo-denied",
            &json!({}),
        )
        .await
        .unwrap_err()
        .status,
        403
    );
    assert_eq!(
        run_cmd(
            &mut host,
            &other_dir_ctx,
            "docs.create_primary",
            "k-alt-dir-denied",
            &create_payload,
        )
        .await
        .unwrap_err()
        .status,
        404
    );

    // 3. K19 on 360,51 RUB: real F16 full red storno + F17c stock compensation + F17a replacement.
    let date = BusinessDate::parse("2026-04-16")?;
    let cur = CurrencyCode::RUB;
    let storno_key = "k-alt-f16-storno-36051";
    let comp_key = "k-alt-f17c-comp-36051";
    let repl_key = "k-alt-f17a-repl-36051";
    let reason = "Alternate amount rehearsal 120.00 + 240.51 = 360.51 RUB";

    let storno_rec: FullStornoReceipt = {
        let tx = host.begin_immediate_write().await?;
        let req = FullStornoDispatchPayload {
            request: FullStornoRequest {
                idempotency_key: storno_key.to_owned(),
                source: StornoSourceExpectation {
                    org_id: org.clone(),
                    entry_id: orig_entry_id.clone(),
                    posting_group_id: orig_group_id.clone(),
                    source_document_id: Some(DocumentId::parse(DOC_ORIG)?),
                    expected_version: 1,
                },
                occurred_on: date,
                reason: reason.to_owned(),
                mode: StornoMode::RedNegative,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
            },
            stock_compensation: Some(StockCompensationCheck::Approved {
                compensation_method: APPROVED_COMPENSATION_METHOD.to_owned(),
                lot_check_passed: true,
                verified_positions: vec![
                    StockPositionCheck {
                        line_key: LINE_1.to_owned(),
                        warehouse_id: WH_1.to_owned(),
                        lot_id: SKU_1.to_owned(),
                        qty_micro: QtyMicro(1_000_000),
                        amount: Money::new(FIRST_MINOR, cur)?,
                        lot_available: true,
                    },
                    StockPositionCheck {
                        line_key: LINE_2.to_owned(),
                        warehouse_id: WH_2.to_owned(),
                        lot_id: SKU_2.to_owned(),
                        qty_micro: QtyMicro(1_000_000),
                        amount: Money::new(SECOND_MINOR, cur)?,
                        lot_available: true,
                    },
                ],
            }),
            current_source_version: Some(1),
        };
        let raw = journal::dispatch(
            tx.conn()?,
            &storno_ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&req)?,
            storno_key,
            NOW_MS + 4,
        )?
        .ok_or("expected F16 storno receipt")?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };

    let comp_rec: StockCompensationReceipt = serde_json::from_str(
        &run_cmd(
            &mut host,
            &storno_ctx,
            COMPENSATE_STOCK,
            comp_key,
            &json!({
                "docId": DOC_ORIG,
                "expectedDraftRevision": 1,
                "occurredOn": "2026-04-16",
                "reason": reason,
                "compensationMethod": APPROVED_COMPENSATION_METHOD,
                "resources": resources_for(LINE_1, LINE_2),
                "ledgerStorno": {
                    "originalEntryId": orig_entry_id,
                    "originalPostingGroupId": orig_group_id,
                    "stornoEntryId": storno_rec.storno_entry_id,
                    "stornoPostingGroupId": storno_rec.storno_posting_group_id,
                    "netDebit": {"minor": "0", "currency": "RUB"},
                    "netCredit": {"minor": "0", "currency": "RUB"},
                    "localBookFixture": false
                }
            }),
        )
        .await?,
    )?;
    assert_eq!(comp_rec.total_reversal_amount.minor, -TOTAL_MINOR);
    assert_eq!(comp_rec.net_amount.minor, 0);
    assert_eq!(comp_rec.net_qty_micro.0, 0);

    let repl_payload = |doc_id: &str, m2: i64| {
        json!({
            "stornoIdempotencyKey": storno_key,
            "compensationIdempotencyKey": comp_key,
            "originalDocId": DOC_ORIG,
            "expectedSourceDraftRevision": 1,
            "reason": reason,
            "replacementDocument": receipt_doc_json(doc_id, RLINE_1, RLINE_2, FIRST_MINOR, m2),
            "resources": resources_for(RLINE_1, RLINE_2)
        })
    };
    let repl_rec: ReceiptReplacementReceipt = serde_json::from_str(
        &run_cmd(
            &mut host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            repl_key,
            &repl_payload(DOC_REPL, SECOND_MINOR),
        )
        .await?,
    )?;
    assert_eq!(repl_rec.total_amount.minor, TOTAL_MINOR);
    assert!(!repl_rec.replayed);

    // Close and reopen after replacement confirmation; verify replay + conflict guards.
    drop(host);
    let mut host = open_sqlite(&active_db)?;
    let replayed: ReceiptReplacementReceipt = serde_json::from_str(
        &run_cmd(
            &mut host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            repl_key,
            &repl_payload(DOC_REPL, SECOND_MINOR),
        )
        .await?,
    )?;
    assert!(replayed.replayed);
    assert_eq!(replayed.replacement_doc_id, repl_rec.replacement_doc_id);
    assert_eq!(replayed.total_amount.minor, TOTAL_MINOR);

    let mismatch_err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload(DOC_REPL, SECOND_MINOR - 1),
    )
    .await
    .unwrap_err();
    assert_eq!(mismatch_err.code, "aifina.idempotency.payload_mismatch");
    assert_eq!(mismatch_err.status, 409);

    let competing_err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        "k-alt-competing-second",
        &repl_payload(DOC_COMPETING, SECOND_MINOR),
    )
    .await
    .unwrap_err();
    assert_eq!(
        competing_err.code,
        "aifina.docs.replacement_already_committed"
    );
    assert_eq!(competing_err.status, 409);

    // 4. Independent 4-reader K19 verification on fresh reader handle.
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;

        let resumed: ReplacementResumeState = serde_json::from_value(
            tax::query(
                conn,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 10,
            )?
            .data,
        )?;
        assert_eq!(resumed.status, "replacement_committed");
        let opened = resumed.replacement.as_ref().ok_or("missing replacement")?;
        assert_eq!(opened.replacement_doc_id.as_str(), DOC_REPL);
        assert_eq!(opened.original_author, orig_ctx.actor_id.as_str());
        assert_eq!(opened.storno_author, storno_ctx.actor_id.as_str());
        assert_eq!(opened.replacement_author, repl_ctx.actor_id.as_str());
        assert_eq!(opened.original_economic_date, date);
        assert_eq!(opened.storno_occurred_on, date);
        assert_eq!(opened.replacement_occurred_on, date);
        assert_eq!(opened.reason, reason);

        // Reader 1: Document.
        let orig_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 11,
        )?
        .data;
        let repl_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_REPL}),
            NOW_MS + 12,
        )?
        .data;
        assert_eq!(orig_doc["header"]["totals"]["gross"]["minor"], "36051");
        assert_eq!(repl_doc["header"]["totals"]["gross"]["minor"], "36051");

        // Reader 2: Stock (1 unit per position = 2 total, NOT 4; valuation 12000 + 24051 = 36051).
        assert_eq!(available_for(conn, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(conn, &org, WH_2, SKU_2)?, 1_000_000);
        assert_eq!(
            net_stock_valuation(conn, &org, WH_1, SKU_1)?,
            (1_000_000, FIRST_MINOR)
        );
        assert_eq!(
            net_stock_valuation(conn, &org, WH_2, SKU_2)?,
            (1_000_000, SECOND_MINOR)
        );

        // Reader 3: Journal (2 books x 3 groups = 6 entries; 2 storno entries total).
        assert_eq!(table_count(conn, "fin_journal_entry", &org)?, 6);
        let storno_cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND reversal_of_id IS NOT NULL",
            [org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(storno_cnt, 2);
        for eid in [
            orig_entry_id.as_str(),
            storno_rec.storno_entry_id.as_str(),
            repl_rec.replacement_entry_ids[0].as_str(),
        ] {
            let sel = parse_query("fin.journal_entry", &json!({"entryId": eid}).to_string())?
                .ok_or("missing journal_entry selector")?;
            assert!(!query_metadata(conn, &repl_ctx, false, sel)?.data.is_null());
        }

        // Reader 4: OSV (`fin.trial_balance`): RSBU & MGMT = 36051 / 36051.
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "RSBU")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "MGMT")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
    }

    // 5. Rollback check: archive post-scenario audit DB, restore baseline copy, verify clean state.
    drop(host);
    std::fs::copy(&active_db, &audit_copy)?;
    std::fs::copy(&baseline_copy, &active_db)?;

    let restored = open_sqlite(&active_db)?;
    {
        let tx = restored.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(table_count(conn, "doc_header", &org)?, 0);
        assert_eq!(table_count(conn, "fin_journal_entry", &org)?, 0);
        assert_eq!(table_count(conn, "accum_generic_movement", &org)?, 0);
        assert_eq!(available_for(conn, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(conn, &org, WH_2, SKU_2)?, 0);
        assert_eq!(trial_balance_totals(conn, &orig_ctx, "RSBU")?, (0, 0));
        assert_eq!(trial_balance_totals(conn, &orig_ctx, "MGMT")?, (0, 0));
    }
    drop(restored);

    // Archived audit copy still preserves the complete committed 360,51 RUB chain.
    let audit = open_sqlite(&audit_copy)?;
    {
        let tx = audit.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(table_count(conn, "doc_header", &org)?, 3);
        assert_eq!(table_count(conn, "doc_primary_header", &org)?, 2);
        let orig_status: String = conn.query_row(
            "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
            params![org.as_str(), DOC_ORIG],
            |r| r.get(0),
        )?;
        let repl_status: String = conn.query_row(
            "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
            params![org.as_str(), DOC_REPL],
            |r| r.get(0),
        )?;
        assert_eq!(orig_status, "REVERSED");
        assert_eq!(repl_status, "POSTED");
        assert_eq!(table_count(conn, "fin_journal_entry", &org)?, 6);
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "RSBU")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "MGMT")?,
            (TOTAL_MINOR, TOTAL_MINOR)
        );
    }

    Ok(())
}

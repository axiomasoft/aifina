//! Real SQLite 3.54+ STRICT integration tests for F17a (K18/K19 interrupted receipt replacement):
//! F16 storno + F17c stock compensation -> crash/reopen -> K18 resume & admission gates
//! (missing F17c, closed period on copy, revoked role/non-human, hidden direction, stale revision)
//! -> mid-write abort rollback -> atomic 335,50 RUB replacement -> post-commit drop replay,
//! payload mismatch, competing key, K19 independent re-read (docs, stock, journal, OSV) matching
//! `turnover.tsv`, and post-write freeze/rollback verification.
#![forbid(unsafe_code)]

use aifina_docs::storage::{
    APPROVED_COMPENSATION_METHOD, COMPENSATE_STOCK, COMPLETE_REPLACEMENT, REPLACEMENT_RESUME,
    ReceiptReplacementReceipt, ReplacementResumeState, StockCompensationReceipt,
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

const DOC_ORIG: &str = "doc_00000000000000000000000081";
const DOC_REPL: &str = "doc_00000000000000000000000082";
const DOC_COMPETING: &str = "doc_00000000000000000000000083";
const LINE_1: &str = "lin_00000000000000000000000081";
const LINE_2: &str = "lin_00000000000000000000000082";
const RLINE_1: &str = "lin_00000000000000000000000083";
const RLINE_2: &str = "lin_00000000000000000000000084";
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
const NOW_MS: i64 = 1_776_211_200_000;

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
    let key = Zeroizing::new([0x88u8; 32]);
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
         VALUES(?1,1,'ReplaceOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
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
            "economic_date": "2026-04-15",
            "doc_signed_on": "2026-04-15",
            "edo_received_on": null,
            "accepted_on": "2026-04-15",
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

fn storno_entry_count(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND reversal_of_id IS NOT NULL",
        [org.as_str()],
        |r| r.get(0),
    )?)
}

fn sync_outbox_count(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?)
}

fn trial_balance_totals(conn: &Connection, ctx: &TenantCtx, book: &str) -> Res<(i64, i64)> {
    let sel = parse_query("fin.trial_balance", r#"{"currency":"RUB"}"#)?
        .ok_or("missing trial_balance selector")?;
    let data = query_metadata(conn, ctx, false, sel)?.data;
    let rows = data.as_array().ok_or("expected trial balance array")?;
    let mut dr = 0_i64;
    let mut cr = 0_i64;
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
async fn sqlite_k18_k19_interrupted_replacement_end_to_end_and_turnover_parity() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("f17a_k18_k19.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let orig_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);
    let storno_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);
    let repl_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Human);

    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        tx.commit()?;
    }

    // 1. turnover.tsv `draft`: 340,50 RUB (100,00 + 240,50), 0 units, 0 OSV.
    run_cmd(
        &mut host,
        &orig_ctx,
        "docs.create_primary",
        "k-create-orig-34050",
        &json!({
            "directionId": DIR_MAIN,
            "renderData": {},
            "document": receipt_doc_json(DOC_ORIG, LINE_1, LINE_2, 10_000, 24_050)
        }),
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 0);
        assert_eq!(trial_balance_totals(tx.conn()?, &orig_ctx, "RSBU")?, (0, 0));
    }

    // 2. turnover.tsv `post`: 340,50 RUB, 2 units (1+1), 34050/34050 on RSBU & MGMT.
    run_cmd(
        &mut host,
        &orig_ctx,
        "docs.post_primary",
        "k-post-orig-34050",
        &json!({
            "docId": DOC_ORIG,
            "expectedDraftRevision": 1,
            "resources": resources_for(LINE_1, LINE_2)
        }),
    )
    .await?;

    let (orig_entry_id, orig_group_id) = {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 1_000_000);
        assert_eq!(
            trial_balance_totals(tx.conn()?, &orig_ctx, "RSBU")?,
            (34_050, 34_050)
        );
        assert_eq!(
            trial_balance_totals(tx.conn()?, &orig_ctx, "MGMT")?,
            (34_050, 34_050)
        );
        let (eid, gid): (String, String) = tx.conn()?.query_row(
            "SELECT id, posting_group_id FROM fin_journal_entry
             WHERE org_id=?1 AND document_id=?2 AND book_code='RSBU'",
            params![org.as_str(), DOC_ORIG],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        (JournalEntryId::parse(&eid)?, JournalEntryId::parse(&gid)?)
    };

    // 3. Real F16 full red storno by `storno_ctx`.
    let date = BusinessDate::parse("2026-04-15")?;
    let cur = CurrencyCode::RUB;
    let storno_key = "k-f16-storno-34050";
    let storno_rec: FullStornoReceipt = {
        let tx = host.begin_immediate_write().await?;
        let storno_req = FullStornoDispatchPayload {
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
                reason: "Correction 340.50 -> 335.50 RUB (line 2 price fix)".to_owned(),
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
                        amount: Money::new(10_000, cur)?,
                        lot_available: true,
                    },
                    StockPositionCheck {
                        line_key: LINE_2.to_owned(),
                        warehouse_id: WH_2.to_owned(),
                        lot_id: SKU_2.to_owned(),
                        qty_micro: QtyMicro(1_000_000),
                        amount: Money::new(24_050, cur)?,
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
            &serde_json::to_value(&storno_req)?,
            storno_key,
            NOW_MS + 1,
        )?
        .ok_or("expected F16 storno receipt")?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };

    // 3a. Before F17c stock compensation: `resume` MUST show accepted F16 and BLOCK replacement!
    let repl_payload_33550 = |doc_id: &str, m2: i64, expected_rev: i64| {
        json!({
            "stornoIdempotencyKey": storno_key,
            "compensationIdempotencyKey": "k-f17c-comp-34050",
            "originalDocId": DOC_ORIG,
            "expectedSourceDraftRevision": expected_rev,
            "reason": "Correction 340.50 -> 335.50 RUB (line 2 price fix)",
            "replacementDocument": receipt_doc_json(doc_id, RLINE_1, RLINE_2, 10_000, m2),
            "resources": resources_for(RLINE_1, RLINE_2)
        })
    };
    {
        let tx = host.begin_immediate_write().await?;
        let state: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 2,
            )?
            .data,
        )?;
        assert_eq!(state.status, "blocked");
        assert!(state.ledger_reconciled);
        assert!(!state.register_reconciled);
        assert!(!state.can_complete_replacement);
        assert_eq!(state.escalate_to.as_deref(), Some("methodologist"));
        assert!(state.storno.is_some());
    }
    let err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-before-comp",
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.replacement_precondition_failed");
    assert_eq!(err.status, 409);

    // 4. Real F17c stock compensation (`localBookFixture: false`).
    let comp_raw = run_cmd(
        &mut host,
        &storno_ctx,
        COMPENSATE_STOCK,
        "k-f17c-comp-34050",
        &json!({
            "docId": DOC_ORIG,
            "expectedDraftRevision": 1,
            "occurredOn": "2026-04-15",
            "reason": "Correction 340.50 -> 335.50 RUB (line 2 price fix)",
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
    .await?;
    let comp_rec: StockCompensationReceipt = serde_json::from_str(&comp_raw)?;
    assert_eq!(comp_rec.total_reversal_amount.minor, -34_050);

    // 5. Simulate client drop right after F16 + F17c (close DB).
    drop(host);

    // 5a. K18 closed-period branch on a physical copy of the DB.
    let closed_copy_path = dir.path().join("f17a_closed_period_copy.sqlite");
    std::fs::copy(&db_path, &closed_copy_path)?;
    {
        let mut copy_host = open_sqlite(&closed_copy_path)?;
        {
            let tx = copy_host.begin_immediate_write().await?;
            tx.conn()?.execute(
                "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1
                 WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-04'",
                [org.as_str()],
            )?;
            tx.conn()?.execute(
                "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1
                 WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-04'",
                [org.as_str()],
            )?;
            let state: ReplacementResumeState = serde_json::from_value(
                tax::query(
                    tx.conn()?,
                    &repl_ctx,
                    REPLACEMENT_RESUME,
                    &json!({"id": storno_key}),
                    NOW_MS + 3,
                )?
                .data,
            )?;
            assert_eq!(state.status, "blocked");
            assert!(state.ledger_reconciled);
            assert!(state.register_reconciled);
            assert!(state.register_period_open);
            assert!(!state.ledger_periods_open);
            assert!(!state.can_complete_replacement);
            assert_eq!(state.escalate_to.as_deref(), Some("methodologist"));
            tx.commit()?;
        }
        let err = run_cmd(
            &mut copy_host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            "k-f17a-closed-period",
            &repl_payload_33550(DOC_REPL, 23_550, 1),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "aifina.ledger.period_closed");
        assert_eq!(err.status, 409);

        // Both original and storno groups preserved; 0 new stornos; 0 replacement docs.
        let tx = copy_host.begin_immediate_write().await?;
        assert_eq!(storno_entry_count(tx.conn()?, &org)?, 2); // RSBU + MGMT
        assert_eq!(trial_balance_totals(tx.conn()?, &repl_ctx, "RSBU")?, (0, 0));
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 0);
    }

    // 6. Reopen main DB (K18 `resume` + authz/direction/version/key guards).
    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        // 6a. Read-only role (`cfo`) and AI actor cannot complete replacement.
        for bad_ctx in [
            make_ctx(&org, &tenant, "cfo", "*", ActorKind::Human),
            make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Ai),
        ] {
            let state: ReplacementResumeState = serde_json::from_value(
                tax::query(
                    tx.conn()?,
                    &bad_ctx,
                    REPLACEMENT_RESUME,
                    &json!({"id": storno_key}),
                    NOW_MS + 4,
                )?
                .data,
            )?;
            assert_eq!(state.status, "blocked");
            assert!(!state.write_authorized);
            assert!(!state.can_complete_replacement);
            assert_eq!(state.escalate_to.as_deref(), Some("owner"));
        }

        // 6b. Hidden direction AND foreign organization get `not_found` with 0 leaked IDs.
        let other_dir_ctx = make_ctx(
            &org,
            &tenant,
            "chief_accountant",
            DIR_OTHER,
            ActorKind::Human,
        );
        let hidden_state: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &other_dir_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 5,
            )?
            .data,
        )?;
        assert_eq!(hidden_state.status, "not_found");
        assert!(hidden_state.storno.is_none());
        assert!(hidden_state.compensation.is_none());
        assert!(hidden_state.replacement.is_none());

        let foreign_org = OrgId::generate();
        let foreign_tenant = TenantId::generate();
        seed_sqlite(tx.conn()?, &foreign_org, &foreign_tenant)?;
        let foreign_ctx = make_ctx(
            &foreign_org,
            &foreign_tenant,
            "chief_accountant",
            "*",
            ActorKind::Human,
        );
        let foreign_state: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &foreign_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 5,
            )?
            .data,
        )?;
        assert_eq!(foreign_state.status, "not_found");
        assert!(foreign_state.storno.is_none());
        assert!(foreign_state.compensation.is_none());
        assert!(foreign_state.replacement.is_none());

        // 6c. Authorized human resumes and sees full reconciled state (`turnover.tsv`: resume = 0/0/0).
        let ready: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 6,
            )?
            .data,
        )?;
        assert_eq!(ready.status, "ready_for_replacement");
        assert!(ready.ledger_reconciled);
        assert!(ready.register_reconciled);
        assert!(ready.register_period_open);
        assert!(ready.ledger_periods_open);
        assert!(ready.write_authorized);
        assert!(ready.can_complete_replacement);
        let st = ready.storno.as_ref().ok_or("missing storno")?;
        assert_eq!(st.net_debit, Money::zero(cur));
        assert_eq!(st.net_credit, Money::zero(cur));
        assert_eq!(st.original_doc_id.as_str(), DOC_ORIG);
        assert_eq!(st.source_draft_revision, 1);
        assert_eq!(ready.compensation.as_ref().map(|c| c.lines.len()), Some(2));
    }

    // 6d. Negative write guards before commit: hidden direction (404), stale revision (409),
    // non-separate key (400/422), non-human actor (403).
    let other_dir_ctx = make_ctx(
        &org,
        &tenant,
        "chief_accountant",
        DIR_OTHER,
        ActorKind::Human,
    );
    let err = run_cmd(
        &mut host,
        &other_dir_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-hidden-dir",
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 404);

    let err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-stale-rev",
        &repl_payload_33550(DOC_REPL, 23_550, 99),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.draft_revision_conflict");
    assert_eq!(err.status, 409);

    let err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        storno_key,
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.validation.invalid_payload");

    let ai_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Ai);
    let err = run_cmd(
        &mut host,
        &ai_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-ai-actor",
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 403);

    // 7. Mid-write abort BEFORE commit (rollback verification): fail on 2nd movement insert.
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            "CREATE TEMP TRIGGER abort_second_repl_move
             BEFORE INSERT ON accum_generic_movement
             WHEN NEW.recorder_doc_id = 'doc_00000000000000000000000082'
               AND (SELECT COUNT(*) FROM accum_generic_movement
                    WHERE recorder_doc_id = 'doc_00000000000000000000000082') >= 1
             BEGIN
                 SELECT RAISE(ABORT, 'simulated crash before replacement commit');
             END;",
        )?;
        tx.commit()?;
    }
    let abort_err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-repl-33550",
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert!(abort_err.detail.contains("simulated crash") || abort_err.status >= 400);
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch("DROP TRIGGER IF EXISTS temp.abort_second_repl_move;")?;
        let repl_exists: i64 = tx.conn()?.query_row(
            "SELECT COUNT(*) FROM doc_header WHERE org_id=?1 AND id=?2",
            params![org.as_str(), DOC_REPL],
            |r| r.get(0),
        )?;
        assert_eq!(repl_exists, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 0);
        assert_eq!(trial_balance_totals(tx.conn()?, &repl_ctx, "RSBU")?, (0, 0));
        assert_eq!(storno_entry_count(tx.conn()?, &org)?, 2);
        tx.commit()?;
    }

    // 8. turnover.tsv `replace`: commit 335,50 RUB (100,00 + 235,50) under separate key.
    let repl_key = "k-f17a-repl-33550";
    let repl_raw = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await?;
    assert!(repl_raw.contains(r#""totalAmount":{"currency":"RUB","minor":"33550"}"#));
    assert!(repl_raw.contains(r#""totalQtyMicro":"2000000""#));
    let repl_rec: ReceiptReplacementReceipt = serde_json::from_str(&repl_raw)?;
    assert!(!repl_rec.replayed);
    assert_eq!(repl_rec.replacement_doc_id.as_str(), DOC_REPL);
    assert_eq!(repl_rec.original_doc_id.as_str(), DOC_ORIG);
    assert_eq!(repl_rec.reversal_doc_id, comp_rec.reversal_doc_id);
    assert_eq!(repl_rec.total_amount, Money::new(33_550, cur)?);
    assert_eq!(repl_rec.total_qty_micro, QtyMicro(2_000_000));
    assert_eq!(repl_rec.lines.len(), 2);
    assert!(repl_rec.replacement_posting_group_id.is_some());
    assert_eq!(repl_rec.replacement_entry_ids.len(), 2); // RSBU + MGMT

    // 9. Simulate drop AFTER commit: reopen DB, test replay, mismatch, hidden key collision,
    // competing key, and `resume` opening existing replacement without creating a new one.
    drop(host);
    let mut host = open_sqlite(&db_path)?;

    let replayed_raw = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await?;
    let replayed: ReceiptReplacementReceipt = serde_json::from_str(&replayed_raw)?;
    assert!(replayed.replayed);
    assert_eq!(replayed.replacement_doc_id, repl_rec.replacement_doc_id);
    assert_eq!(
        replayed.replacement_doc_number,
        repl_rec.replacement_doc_number
    );
    assert_eq!(
        replayed.replacement_posting_group_id,
        repl_rec.replacement_posting_group_id
    );

    // Payload mismatch under same key -> 409.
    let err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload_33550(DOC_REPL, 23_450, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    assert_eq!(err.status, 409);

    // Cross-direction collision on same replacement key -> 409 without ID leak.
    let err = run_cmd(
        &mut host,
        &other_dir_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    assert_eq!(err.status, 409);
    assert!(!err.detail.contains(DOC_REPL));

    // Competing second key for same original document -> 409 replacement_already_committed.
    let err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        "k-f17a-competing-second",
        &repl_payload_33550(DOC_COMPETING, 23_550, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.replacement_already_committed");
    assert_eq!(err.status, 409);

    // 9a. F17A-B1 regression: post-commit ActorKind::Ai (chief_accountant) and read-only `cfo`
    // MUST get 403 before any lookup/replay, without leaking DOC_REPL or writing to sync_outbox.
    let outbox_before = {
        let tx = host.begin_immediate_write().await?;
        sync_outbox_count(tx.conn()?, &org)?
    };
    let ai_post_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Ai);
    let cfo_post_ctx = make_ctx(&org, &tenant, "cfo", "*", ActorKind::Human);
    for (label, ctx_bad, k, doc_id, m2) in [
        (
            "ai-same-key-same-body",
            &ai_post_ctx,
            repl_key,
            DOC_REPL,
            23_550,
        ),
        (
            "ai-same-key-mutated",
            &ai_post_ctx,
            repl_key,
            DOC_REPL,
            23_450,
        ),
        (
            "ai-new-key",
            &ai_post_ctx,
            "k-f17a-ai-after-commit",
            DOC_COMPETING,
            23_550,
        ),
        ("cfo-same-key", &cfo_post_ctx, repl_key, DOC_REPL, 23_550),
    ] {
        let err = run_cmd(
            &mut host,
            ctx_bad,
            COMPLETE_REPLACEMENT,
            k,
            &repl_payload_33550(doc_id, m2, 1),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, 403, "expected 403 for {label}");
        assert!(!err.detail.contains(DOC_REPL), "leaked DOC_REPL on {label}");
    }
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(sync_outbox_count(tx.conn()?, &org)?, outbox_before);
    }

    // 9b. F17A-B2 regression (on a physical copy): after DOC_REPL itself is reversed via real
    // F16 storno + F17c stock compensation (status='REVERSED'), `resume(storno_key)` still opens
    // DOC_REPL (`replacement_committed`), replay of `repl_key` with a new doc_id returns 409
    // `payload_mismatch`, and a new key for DOC_ORIG returns 409 `replacement_already_committed`.
    drop(host);
    let reversed_repl_copy = dir.path().join("f17a_reversed_repl_copy.sqlite");
    std::fs::copy(&db_path, &reversed_repl_copy)?;
    {
        let mut rev_host = open_sqlite(&reversed_repl_copy)?;
        let (repl_rsbu_entry_id, repl_group_id) = {
            let tx = rev_host.begin_immediate_write().await?;
            let (eid, gid): (String, String) = tx.conn()?.query_row(
                "SELECT id, posting_group_id FROM fin_journal_entry
                 WHERE org_id=?1 AND document_id=?2 AND book_code='RSBU'",
                params![org.as_str(), DOC_REPL],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            (JournalEntryId::parse(&eid)?, JournalEntryId::parse(&gid)?)
        };
        let repl_storno_key = "k-f16-storno-repl-33550";
        let repl_storno_rec: FullStornoReceipt = {
            let tx = rev_host.begin_immediate_write().await?;
            let req = FullStornoDispatchPayload {
                request: FullStornoRequest {
                    idempotency_key: repl_storno_key.to_owned(),
                    source: StornoSourceExpectation {
                        org_id: org.clone(),
                        entry_id: repl_rsbu_entry_id.clone(),
                        posting_group_id: repl_group_id.clone(),
                        source_document_id: Some(DocumentId::parse(DOC_REPL)?),
                        expected_version: 1,
                    },
                    occurred_on: date,
                    reason: "Subsequent reversal of replacement document".to_owned(),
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
                            line_key: RLINE_1.to_owned(),
                            warehouse_id: WH_1.to_owned(),
                            lot_id: SKU_1.to_owned(),
                            qty_micro: QtyMicro(1_000_000),
                            amount: Money::new(10_000, cur)?,
                            lot_available: true,
                        },
                        StockPositionCheck {
                            line_key: RLINE_2.to_owned(),
                            warehouse_id: WH_2.to_owned(),
                            lot_id: SKU_2.to_owned(),
                            qty_micro: QtyMicro(1_000_000),
                            amount: Money::new(23_550, cur)?,
                            lot_available: true,
                        },
                    ],
                }),
                current_source_version: Some(1),
            };
            let mut repl_storno_ctx = storno_ctx.clone();
            repl_storno_ctx.correlation_id = CommandReceiptId::generate();
            let raw = journal::dispatch(
                tx.conn()?,
                &repl_storno_ctx,
                RED_STORNO_ONCE,
                &serde_json::to_value(&req)?,
                repl_storno_key,
                NOW_MS + 7,
            )?
            .ok_or("expected F16 storno receipt for DOC_REPL")?;
            tx.commit()?;
            serde_json::from_str(&raw)?
        };
        run_cmd(
            &mut rev_host,
            &storno_ctx,
            COMPENSATE_STOCK,
            "k-f17c-comp-repl-33550",
            &json!({
                "docId": DOC_REPL,
                "expectedDraftRevision": 1,
                "occurredOn": "2026-04-15",
                "reason": "Subsequent stock compensation of replacement document",
                "compensationMethod": APPROVED_COMPENSATION_METHOD,
                "resources": resources_for(RLINE_1, RLINE_2),
                "ledgerStorno": {
                    "originalEntryId": repl_rsbu_entry_id,
                    "originalPostingGroupId": repl_group_id,
                    "stornoEntryId": repl_storno_rec.storno_entry_id,
                    "stornoPostingGroupId": repl_storno_rec.storno_posting_group_id,
                    "netDebit": {"minor": "0", "currency": "RUB"},
                    "netCredit": {"minor": "0", "currency": "RUB"},
                    "localBookFixture": false
                }
            }),
        )
        .await?;

        {
            let tx = rev_host.begin_immediate_write().await?;
            let repl_status: String = tx.conn()?.query_row(
                "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
                params![org.as_str(), DOC_REPL],
                |r| r.get(0),
            )?;
            assert_eq!(repl_status, "REVERSED");

            let resumed_after_rev: ReplacementResumeState = serde_json::from_value(
                tax::query(
                    tx.conn()?,
                    &repl_ctx,
                    REPLACEMENT_RESUME,
                    &json!({"id": storno_key}),
                    NOW_MS + 8,
                )?
                .data,
            )?;
            assert_eq!(resumed_after_rev.status, "replacement_committed");
            assert!(!resumed_after_rev.can_complete_replacement);
            assert_eq!(
                resumed_after_rev
                    .replacement
                    .as_ref()
                    .map(|r| r.replacement_doc_id.as_str()),
                Some(DOC_REPL)
            );
        }

        // Same key with same payload -> idempotent replay even after DOC_REPL is REVERSED.
        let replayed_after_rev: ReceiptReplacementReceipt = serde_json::from_str(
            &run_cmd(
                &mut rev_host,
                &repl_ctx,
                COMPLETE_REPLACEMENT,
                repl_key,
                &repl_payload_33550(DOC_REPL, 23_550, 1),
            )
            .await?,
        )?;
        assert!(replayed_after_rev.replayed);
        assert_eq!(replayed_after_rev.replacement_doc_id.as_str(), DOC_REPL);

        // Same key with new doc_id -> 409 payload_mismatch.
        let err = run_cmd(
            &mut rev_host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            repl_key,
            &repl_payload_33550(DOC_COMPETING, 23_550, 1),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
        assert_eq!(err.status, 409);

        // New key for DOC_ORIG -> 409 replacement_already_committed (no second replacement).
        let err = run_cmd(
            &mut rev_host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            "k-f17a-after-repl-reversed",
            &repl_payload_33550(DOC_COMPETING, 23_550, 1),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "aifina.docs.replacement_already_committed");
        assert_eq!(err.status, 409);
    }

    // 10. K19 independent re-read after restart: `resume` opens existing replacement,
    // docs, stock (2 units NOT 4, 10000 + 23550), journal entries, OSV (33550/33550),
    // and all authors/dates/reasons/links available.
    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;

        // `resume` by F16 storno key opens existing replacement without allowing a second one.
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
        assert!(!resumed.can_complete_replacement);
        let opened = resumed.replacement.as_ref().ok_or("missing replacement")?;
        assert!(opened.replayed);
        assert_eq!(opened.replacement_doc_id.as_str(), DOC_REPL);
        assert_eq!(opened.original_author, orig_ctx.actor_id.as_str());
        assert_eq!(opened.storno_author, storno_ctx.actor_id.as_str());
        assert_eq!(opened.replacement_author, repl_ctx.actor_id.as_str());
        assert_eq!(opened.original_economic_date, date);
        assert_eq!(opened.storno_occurred_on, date);
        assert_eq!(opened.replacement_occurred_on, date);
        assert_eq!(
            opened.reason,
            "Correction 340.50 -> 335.50 RUB (line 2 price fix)"
        );

        // `resume` by F17a replacement key also opens the same committed chain.
        let resumed_by_repl: ReplacementResumeState = serde_json::from_value(
            tax::query(
                conn,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": repl_key}),
                NOW_MS + 11,
            )?
            .data,
        )?;
        assert_eq!(resumed_by_repl.status, "replacement_committed");
        assert_eq!(
            resumed_by_repl
                .replacement
                .as_ref()
                .map(|r| r.replacement_doc_id.as_str()),
            Some(DOC_REPL)
        );

        // Legacy compatible document reader `docs.primary` reads BOTH original and replacement.
        let orig_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 12,
        )?
        .data;
        assert_eq!(orig_doc["header"]["totals"]["gross"]["minor"], "34050");
        let repl_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_REPL}),
            NOW_MS + 13,
        )?
        .data;
        assert_eq!(repl_doc["header"]["totals"]["gross"]["minor"], "33550");

        // Stock: 1 unit per position (2 total, NOT 4), valuation 10000 and 23550 (33550 total).
        assert_eq!(available_for(conn, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(conn, &org, WH_2, SKU_2)?, 1_000_000);
        assert_eq!(
            net_stock_valuation(conn, &org, WH_1, SKU_1)?,
            (1_000_000, 10_000)
        );
        assert_eq!(
            net_stock_valuation(conn, &org, WH_2, SKU_2)?,
            (1_000_000, 23_550)
        );

        // Journal: original (1), storno (1), replacement (1) per book = 3 groups, still 1 storno per book.
        assert_eq!(storno_entry_count(conn, &org)?, 2); // RSBU + MGMT only
        for eid in [
            orig_entry_id.as_str(),
            storno_rec.storno_entry_id.as_str(),
            repl_rec.replacement_entry_ids[0].as_str(),
        ] {
            let sel = parse_query("fin.journal_entry", &json!({"entryId": eid}).to_string())?
                .ok_or("missing journal_entry selector")?;
            let view = query_metadata(conn, &repl_ctx, false, sel)?.data;
            assert!(!view.is_null());
        }

        // OSV (`fin.trial_balance`): RSBU & MGMT both 33550 debit / 33550 credit (`turnover.tsv` `read`).
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "RSBU")?,
            (33_550, 33_550)
        );
        assert_eq!(
            trial_balance_totals(conn, &repl_ctx, "MGMT")?,
            (33_550, 33_550)
        );

        // 11. Post-write rollback/freeze check: lock period -> new writes stopped,
        // same-key replay and legacy readers still return the committed 335,50 RUB chain.
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1
             WHERE org_id=?1 AND period_id='2026-04'",
            [org.as_str()],
        )?;
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1
             WHERE org_id=?1 AND period_id='2026-04'",
            [org.as_str()],
        )?;
        tx.commit()?;
    }

    let frozen_replay_raw = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload_33550(DOC_REPL, 23_550, 1),
    )
    .await?;
    let frozen_replayed: ReceiptReplacementReceipt = serde_json::from_str(&frozen_replay_raw)?;
    assert!(frozen_replayed.replayed);
    assert_eq!(frozen_replayed.total_amount.minor, 33_550);

    Ok(())
}

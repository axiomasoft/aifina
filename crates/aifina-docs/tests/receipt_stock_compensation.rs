//! Real SQLite 3.54+ STRICT integration tests for single-shot stock receipt compensation,
//! preflight admission, mid-write abort rollback, K18 post-drop recovery, replay/conflict/
//! second-author guards, late consumption, closed period, and legacy reader compatibility.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, JournalEntryId,
    Money, OrgId, PrefixedUlid, ProblemDetails, QtyMicro, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_docs::storage::{
    APPROVED_COMPENSATION_METHOD, COMPENSATE_STOCK, COMPENSATION_PREFLIGHT, COMPENSATION_RECOVER,
    StockCompensationPreflight, StockCompensationReceipt, StockCompensationRecovery,
};
use aifina_ledger::{
    adapters::journal::{FullStornoDispatchPayload, RED_STORNO_ONCE},
    application::red_storno_service::{
        FullStornoReceipt, FullStornoRequest, StockCompensationCheck, StockPositionCheck,
        StornoSourceExpectation,
    },
    domain::{
        coa::{BookScope, LegInput, LegSide},
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            storno::StornoMode,
        },
    },
};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, journal, tax},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::journal_fixture::{self, CASH_VERSION, RECEIVABLE_VERSION};
use serde_json::{Value, json};
use zeroize::Zeroizing;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DOC_RECEIPT: &str = "doc_00000000000000000000000071";
const LINE_1: &str = "lin_00000000000000000000000071";
const LINE_2: &str = "lin_00000000000000000000000072";
const DIR_MAIN: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const ORIG_ENTRY: &str = "jrn_00000000000000000000000071";
const ORIG_GROUP: &str = "jrn_00000000000000000000000072";
const STORNO_ENTRY: &str = "jrn_00000000000000000000000073";
const STORNO_GROUP: &str = "jrn_00000000000000000000000074";
const NOW_MS: i64 = 1_776_211_200_000;

fn ctx_for(org: OrgId, tenant: TenantId, visible_dirs: &str) -> TenantCtx {
    ctx_with_role(
        org,
        tenant,
        visible_dirs,
        "chief_accountant",
        ActorKind::Human,
    )
}

fn ctx_with_role(
    org: OrgId,
    tenant: TenantId,
    visible_dirs: &str,
    role: &str,
    actor_kind: ActorKind,
) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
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
    let key = Zeroizing::new([0x77u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn seed_sqlite(conn: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    let settings = canonicalize_jcs_string(&json!({}))?;
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'StockCompOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
        [org.as_str(), tenant.as_str(), settings.as_str()],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_MAIN}',0,'Main','main',TRUE,'/');
         INSERT INTO inv_availability_slot VALUES
         ('{org}','STOCK_SKU','{WH_1}','{SKU_1}',0,0),
         ('{org}','STOCK_SKU','{WH_2}','{SKU_2}',0,0);
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES
         ('{org}','REGISTER','2026-04','OPEN',1,'fixture',0);
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;"
    ))?;
    Ok(())
}

fn two_line_create_payload() -> Value {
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
        "directionId": DIR_MAIN,
        "renderData": {},
        "document": {
            "header": {
                "id": DOC_RECEIPT,
                "kind": "UPD_503",
                "economic_date": "2026-04-15",
                "doc_signed_on": "2026-04-15",
                "edo_received_on": null,
                "accepted_on": "2026-04-15",
                "buyer_accept_code": "1",
                "minor_exponent": 2,
                "totals": amt(34_050)
            },
            "lines": [line(LINE_1, 10_000), line(LINE_2, 24_050)],
            "advance_invoices": []
        }
    })
}

fn stock_resources() -> Value {
    json!({
        LINE_1: {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        LINE_2: {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
    })
}

fn swapped_warehouse_resources() -> Value {
    json!({
        LINE_1: {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_1},
        LINE_2: {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_2}
    })
}

fn ledger_storno_fixture(net_debit: i64, net_credit: i64) -> Value {
    json!({
        "originalEntryId": ORIG_ENTRY,
        "originalPostingGroupId": ORIG_GROUP,
        "stornoEntryId": STORNO_ENTRY,
        "stornoPostingGroupId": STORNO_GROUP,
        "netDebit": {"minor": net_debit.to_string(), "currency": "RUB"},
        "netCredit": {"minor": net_credit.to_string(), "currency": "RUB"},
        "localBookFixture": true
    })
}

fn compensation_payload(revision: i64, method: &str, resources: Value, ledger: Value) -> Value {
    json!({
        "docId": DOC_RECEIPT,
        "expectedDraftRevision": revision,
        "occurredOn": "2026-04-15",
        "reason": "Fix receipt line 2 price 240.50 -> 235.50 RUB",
        "compensationMethod": method,
        "resources": resources,
        "ledgerStorno": ledger
    })
}

async fn run_cmd(
    host: &mut SqliteLifecycleHost,
    ctx: &TenantCtx,
    key: &str,
    idem: &str,
    payload: &Value,
) -> Result<String, ProblemDetails> {
    let tx = host.begin_immediate_write().await.map_err(|e| {
        ProblemDetails::from_code("aifina.storage.tx_failed", e.to_string()).with_status(500)
    })?;
    let conn = tx.conn().map_err(|e| {
        ProblemDetails::from_code("aifina.storage.conn_failed", e.to_string()).with_status(500)
    })?;
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    let out = tax::command(conn, &call_ctx, key, payload, idem, NOW_MS)?;
    tx.commit().map_err(|e| {
        ProblemDetails::from_code("aifina.storage.commit_failed", e.to_string()).with_status(500)
    })?;
    Ok(out)
}

fn movement_counts(conn: &Connection, org: &OrgId) -> Res<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT
            (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=?1 AND is_red_storno=0),
            (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=?1 AND is_red_storno=1)",
        [org.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn available_for(conn: &Connection, org: &OrgId, wh: &str, sku: &str) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(available_qty_micro),0) FROM inv_availability_slot
         WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3",
        [org.as_str(), wh, sku],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn sqlite_receipt_stock_compensation_k18_abort_replay_conflict_and_rollback() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("f17c.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = ctx_for(org.clone(), tenant.clone(), "*");

    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        tx.commit()?;
    }

    // 1. Create and post 2-line receipt (10000 + 24050 = 34050 kopeks, 1 + 1 = 2 units).
    run_cmd(
        &mut host,
        &ctx,
        "docs.create_primary",
        "k-create-1",
        &two_line_create_payload(),
    )
    .await?;
    run_cmd(
        &mut host,
        &ctx,
        "docs.post_primary",
        "k-post-1",
        &json!({
            "docId": DOC_RECEIPT,
            "expectedDraftRevision": 1,
            "resources": stock_resources()
        }),
    )
    .await?;

    // Verify posted baseline matches turnover.tsv `post` row.
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 0));
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 1_000_000);
    }

    // 2. Step 1 Preflight: eligible, open period, both lots available.
    {
        let tx = host.begin_immediate_write().await?;
        let page = tax::query(
            tx.conn()?,
            &ctx,
            COMPENSATION_PREFLIGHT,
            &json!({"id": DOC_RECEIPT}),
            NOW_MS,
        )?;
        let pre: StockCompensationPreflight = serde_json::from_value(page.data)?;
        assert!(pre.eligible);
        assert!(pre.period_open);
        assert!(!pre.already_compensated);
        assert_eq!(pre.draft_revision, 1);
        assert_eq!(pre.positions.len(), 2);
        assert_eq!(pre.positions[0].amount.minor, 10_000);
        assert_eq!(pre.positions[1].amount.minor, 24_050);
        assert!(pre.positions.iter().all(|p| p.lot_available));
    }

    // 3. Negative admission guards (all fail with 0 reversal movements).
    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-bad-method",
        &compensation_payload(
            1,
            "UNAPPROVED_HACK",
            stock_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.compensation_method_unapproved");
    assert_eq!(err.status, 409);

    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-stale-rev",
        &compensation_payload(
            99,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.draft_revision_conflict");
    assert_eq!(err.status, 409);

    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-unreconciled-ledger",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            ledger_storno_fixture(-100, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.ledger_storno_unreconciled");
    assert_eq!(err.status, 409);

    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-wrong-wh",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            swapped_warehouse_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.compensation_resource_mismatch");
    assert_eq!(err.status, 409);

    // Cross-direction isolation: invisible direction gets 404.
    let hidden_ctx = ctx_for(
        org.clone(),
        tenant.clone(),
        "dir_00000000000000000000000099",
    );
    let err = run_cmd(
        &mut host,
        &hidden_ctx,
        COMPENSATE_STOCK,
        "k-hidden-dir",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 404);

    // 4. Late consumption guard: consume WH_2/SKU_2 -> preflight & command both block.
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE inv_availability_slot SET available_qty_micro=0
             WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3",
            [org.as_str(), WH_2, SKU_2],
        )?;
        let pre: StockCompensationPreflight = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_PREFLIGHT,
                &json!({"id": DOC_RECEIPT}),
                NOW_MS,
            )?
            .data,
        )?;
        assert!(!pre.eligible);
        assert!(pre.positions[0].lot_available);
        assert!(!pre.positions[1].lot_available);
        assert_eq!(pre.escalate_to.as_deref(), Some("methodologist"));
        tx.commit()?;
    }
    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-late-consumption",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.insufficient_stock");
    assert_eq!(err.status, 409);
    // Restore WH_2/SKU_2 balance for subsequent tests.
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE inv_availability_slot SET available_qty_micro=1000000
             WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3 AND slot_no=0",
            [org.as_str(), WH_2, SKU_2],
        )?;
        tx.commit()?;
    }

    // 5. Closed period before compensation -> 409 aifina.ledger.period_locked.
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        tx.commit()?;
    }
    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-closed-period",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            ledger_storno_fixture(0, 0),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.ledger.period_locked");
    assert_eq!(err.status, 409);
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='OPEN', lock_epoch=lock_epoch+1 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        tx.commit()?;
    }

    // 6. Mid-write abort after first reversal line -> full rollback, 0 partial pair!
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            "CREATE TEMP TRIGGER abort_second_storno_line
             BEFORE INSERT ON accum_generic_movement
             WHEN NEW.is_red_storno = 1
              AND (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=NEW.org_id AND is_red_storno=1) >= 1
             BEGIN
                 SELECT RAISE(ABORT, 'injected abort after first reversal line');
             END;",
        )?;
        let abort_res = tax::command(
            tx.conn()?,
            &ctx,
            COMPENSATE_STOCK,
            &compensation_payload(
                1,
                APPROVED_COMPENSATION_METHOD,
                stock_resources(),
                ledger_storno_fixture(0, 0),
            ),
            "k-comp-k18",
            NOW_MS,
        );
        assert!(abort_res.is_err(), "mid-write abort must fail");
        drop(tx); // Rolls back entire SQLite IMMEDIATE transaction!
    }
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch("DROP TRIGGER IF EXISTS temp.abort_second_storno_line;")?;
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 0));
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 1_000_000);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 1_000_000);
        let status: String = tx.conn()?.query_row(
            "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
            [org.as_str(), DOC_RECEIPT],
            |r| r.get(0),
        )?;
        assert_eq!(status, "POSTED");
        tx.commit()?;
    }

    // 7. Single-shot compensation commit on key "k-comp-k18".
    let comp_payload = compensation_payload(
        1,
        APPROVED_COMPENSATION_METHOD,
        stock_resources(),
        ledger_storno_fixture(0, 0),
    );
    let raw_receipt = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-comp-k18",
        &comp_payload,
    )
    .await?;
    let raw_json: Value = serde_json::from_str(&raw_receipt)?;
    // AGENTS.md #1: Money and QtyMicro MUST serialize as decimal strings, never raw numbers.
    assert!(raw_json["totalReversalAmount"]["minor"].is_string());
    assert!(raw_json["totalReversalQtyMicro"].is_string());
    assert!(raw_json["lines"][0]["reversalAmount"]["minor"].is_string());
    assert!(raw_json["lines"][0]["reversalQtyMicro"].is_string());

    let receipt: StockCompensationReceipt = serde_json::from_value(raw_json)?;
    assert!(!receipt.replayed);
    assert_eq!(receipt.total_reversal_qty_micro.raw(), -2_000_000);
    assert_eq!(receipt.total_reversal_amount.minor, -34_050);
    assert_eq!(receipt.net_qty_micro.raw(), 0);
    assert_eq!(receipt.net_amount.minor, 0);
    assert_eq!(receipt.lines.len(), 2);
    assert_eq!(receipt.lines[0].reversal_qty_micro.raw(), -1_000_000);
    assert_eq!(receipt.lines[0].reversal_amount.minor, -10_000);
    assert_eq!(receipt.lines[0].net_qty_micro.raw(), 0);
    assert_eq!(receipt.lines[0].net_amount.minor, 0);
    assert_eq!(receipt.lines[1].reversal_qty_micro.raw(), -1_000_000);
    assert_eq!(receipt.lines[1].reversal_amount.minor, -24_050);
    assert_eq!(receipt.lines[1].net_qty_micro.raw(), 0);
    assert_eq!(receipt.lines[1].net_amount.minor, 0);

    // Verify DB state matches turnover.tsv `reverse` row (units_to_date = 0, net amount = 0).
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 2));
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 0);
        assert_eq!(available_for(tx.conn()?, &org, WH_2, SKU_2)?, 0);
        let orig_status: String = tx.conn()?.query_row(
            "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
            [org.as_str(), DOC_RECEIPT],
            |r| r.get(0),
        )?;
        assert_eq!(orig_status, "REVERSED");
    }

    // 8. Replay with same key & identical payload -> replayed=true, 0 extra movements.
    let replayed_raw = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-comp-k18",
        &comp_payload,
    )
    .await?;
    let replayed: StockCompensationReceipt = serde_json::from_str(&replayed_raw)?;
    assert!(replayed.replayed);
    assert_eq!(replayed.reversal_doc_id, receipt.reversal_doc_id);
    assert_eq!(replayed.lines, receipt.lines);

    // 9. Warehouse swap in body under SAME key -> 409 aifina.idempotency.payload_mismatch.
    let swapped_payload = compensation_payload(
        1,
        APPROVED_COMPENSATION_METHOD,
        swapped_warehouse_resources(),
        ledger_storno_fixture(0, 0),
    );
    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-comp-k18",
        &swapped_payload,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    assert_eq!(err.status, 409);

    // 10. Second author / second key race -> 409 aifina.docs.stock_already_compensated.
    let author2_ctx = ctx_for(org.clone(), tenant.clone(), "*");
    let err = run_cmd(
        &mut host,
        &author2_ctx,
        COMPENSATE_STOCK,
        "k-comp-author2",
        &comp_payload,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.stock_already_compensated");
    assert_eq!(err.status, 409);

    // 10b. F17c-B3: Direction isolation AFTER compensation & cross-direction key collision guard.
    let err = run_cmd(
        &mut host,
        &hidden_ctx,
        COMPENSATE_STOCK,
        "k-hidden-after-comp",
        &comp_payload,
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 404);
    assert!(
        !err.detail.contains(receipt.reversal_doc_id.as_str()),
        "404 error must not leak foreign reversal_doc_id"
    );

    let err = run_cmd(
        &mut host,
        &hidden_ctx,
        COMPENSATE_STOCK,
        "k-comp-k18",
        &comp_payload,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    assert_eq!(err.status, 409);
    assert!(!err.detail.contains(receipt.reversal_doc_id.as_str()));
    assert!(!err.detail.contains(DOC_RECEIPT));

    // 11. K18: Close client DB and reopen -> recover by key "k-comp-k18".
    drop(host);
    let mut reopened = open_sqlite(&db_path)?;
    {
        let tx = reopened.begin_immediate_write().await?;
        let rec: StockCompensationRecovery = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_RECOVER,
                &json!({"id": "k-comp-k18"}),
                NOW_MS,
            )?
            .data,
        )?;
        assert_eq!(rec.status, "committed");
        assert!(rec.register_reconciled);
        assert!(rec.ledger_reconciled);
        assert!(rec.period_open);
        assert!(rec.write_authorized);
        assert!(rec.can_complete_replacement);
        let rec_receipt = rec.receipt.expect("committed receipt");
        assert!(rec_receipt.replayed);
        assert_eq!(rec_receipt.reversal_doc_id, receipt.reversal_doc_id);
        assert_eq!(rec_receipt.lines, receipt.lines);

        // F17c-B3: Invisible direction calling recover(key) gets not_found without leaking receipt.
        let hidden_rec: StockCompensationRecovery = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &hidden_ctx,
                COMPENSATION_RECOVER,
                &json!({"id": "k-comp-k18"}),
                NOW_MS,
            )?
            .data,
        )?;
        assert_eq!(hidden_rec.status, "not_found");
        assert!(hidden_rec.receipt.is_none());
        assert!(!hidden_rec.can_complete_replacement);

        // F17c-B2: Read-only roles (cfo, external_auditor) and non-human actor cannot complete replacement.
        for (role, kind) in [
            ("cfo", ActorKind::Human),
            ("external_auditor", ActorKind::Human),
            ("chief_accountant", ActorKind::Ai),
            ("chief_accountant", ActorKind::Service),
        ] {
            let restricted_ctx = ctx_with_role(org.clone(), tenant.clone(), "*", role, kind);
            let restricted: StockCompensationRecovery = serde_json::from_value(
                tax::query(
                    tx.conn()?,
                    &restricted_ctx,
                    COMPENSATION_RECOVER,
                    &json!({"id": "k-comp-k18"}),
                    NOW_MS,
                )?
                .data,
            )?;
            assert_eq!(restricted.status, "committed");
            assert!(restricted.register_reconciled);
            assert!(restricted.ledger_reconciled);
            assert!(restricted.period_open);
            assert!(!restricted.write_authorized);
            assert!(!restricted.can_complete_replacement);
            assert!(restricted.block_reason.is_some());
            assert_eq!(restricted.escalate_to.as_deref(), Some("owner"));
        }
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 2));

        // Unknown key returns not_found without writes.
        let missing: StockCompensationRecovery = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_RECOVER,
                &json!({"id": "k-unknown"}),
                NOW_MS,
            )?
            .data,
        )?;
        assert_eq!(missing.status, "not_found");
        assert!(!missing.can_complete_replacement);
    }

    // 12. K18 copy: close REGISTER period between compensation and replacement.
    {
        let tx = reopened.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
            [org.as_str()],
        )?;
        let rec: StockCompensationRecovery = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_RECOVER,
                &json!({"id": "k-comp-k18"}),
                NOW_MS,
            )?
            .data,
        )?;
        assert_eq!(rec.status, "committed");
        assert!(rec.register_reconciled);
        assert!(rec.ledger_reconciled);
        assert!(!rec.period_open);
        assert!(!rec.can_complete_replacement);
        assert_eq!(rec.escalate_to.as_deref(), Some("methodologist"));
        tx.commit()?;
    }

    // Even with period closed, replaying the ALREADY-COMMITTED key returns replayed=true (no new storno).
    let replay_closed: StockCompensationReceipt = serde_json::from_str(
        &run_cmd(
            &mut reopened,
            &ctx,
            COMPENSATE_STOCK,
            "k-comp-k18",
            &comp_payload,
        )
        .await?,
    )?;
    assert!(replay_closed.replayed);
    assert_eq!(replay_closed.reversal_doc_id, receipt.reversal_doc_id);

    // 13. Rollback / legacy reader compatibility check:
    // Old reader `docs.get_primary` still reads intact original document, and raw SQL confirms
    // per-position net qty=0 & net amount=0 across original + linked reversal.
    {
        let tx = reopened.begin_immediate_write().await?;
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 2));
        let legacy_doc = tax::query(
            tx.conn()?,
            &ctx,
            aifina_docs::commands::GET,
            &json!({"id": DOC_RECEIPT}),
            NOW_MS,
        )?;
        assert_eq!(legacy_doc.data["header"]["totals"]["net"]["minor"], "34050");
        assert_eq!(legacy_doc.data["lines"].as_array().map(Vec::len), Some(2));

        let per_pos: Vec<(String, String, i64, i64)> = tx
            .conn()?
            .prepare(
                "SELECT m.warehouse_id, m.item_variant_id,
                        SUM(m.movement_sign * m.qty_micro), SUM(m.amount_minor)
                 FROM accum_generic_movement m
                 JOIN doc_header h ON h.org_id=m.org_id AND h.id=m.recorder_doc_id
                 WHERE m.org_id=?1 AND (h.id=?2 OR h.corrects_doc_id=?2)
                 GROUP BY m.warehouse_id, m.item_variant_id
                 ORDER BY m.warehouse_id",
            )?
            .query_map([org.as_str(), DOC_RECEIPT], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            per_pos,
            vec![
                (WH_1.to_owned(), SKU_1.to_owned(), 0, 0),
                (WH_2.to_owned(), SKU_2.to_owned(), 0, 0),
            ]
        );
    }

    Ok(())
}

/// F17c-B1 regression: when `localBookFixture == false`, both `compensate` and `recover` verify
/// real sealed `fin_journal_entry` / `fin_entry_seal` / `fin_journal_line` rows from F16.
#[tokio::test]
async fn sqlite_live_f16_book_link_verification_and_non_tautological_recover() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("f17c_live_f16.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = ctx_for(org.clone(), tenant.clone(), "*");

    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        tx.conn()?
            .execute_batch(&journal_fixture::cash_and_receivable_accounts(
                org.as_str(),
                "RUB",
            ))?;
        tx.commit()?;
    }

    run_cmd(
        &mut host,
        &ctx,
        "docs.create_primary",
        "k-create-live",
        &two_line_create_payload(),
    )
    .await?;
    run_cmd(
        &mut host,
        &ctx,
        "docs.post_primary",
        "k-post-live",
        &json!({
            "docId": DOC_RECEIPT,
            "expectedDraftRevision": 1,
            "resources": stock_resources()
        }),
    )
    .await?;

    // 1. Fabricated journal IDs with `localBookFixture: false` MUST fail 409 (0 reversal moves).
    let fake_live_link = json!({
        "originalEntryId": ORIG_ENTRY,
        "originalPostingGroupId": ORIG_GROUP,
        "stornoEntryId": STORNO_ENTRY,
        "stornoPostingGroupId": STORNO_GROUP,
        "netDebit": {"minor": "0", "currency": "RUB"},
        "netCredit": {"minor": "0", "currency": "RUB"},
        "localBookFixture": false
    });
    let err = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-fake-live-book",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            fake_live_link,
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "aifina.docs.ledger_storno_unreconciled");
    assert_eq!(err.status, 409);
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(movement_counts(tx.conn()?, &org)?, (2, 0));
    }

    // 2. Post a REAL sealed original journal group linked to DOC_RECEIPT, then run F16 RED_STORNO_ONCE.
    let date = BusinessDate::parse("2026-04-15")?;
    let cur = CurrencyCode::RUB;
    let m1 = Money::new(10_000, cur)?;
    let m2 = Money::new(24_050, cur)?;
    let total = Money::new(34_050, cur)?;
    let zero = Money::zero(cur);
    let debit_acct = PrefixedUlid::parse(CASH_VERSION)?;
    let credit_acct = PrefixedUlid::parse(RECEIVABLE_VERSION)?;
    let mut entries = Vec::new();
    for book in [BookScope::Rsbu, BookScope::Mgmt] {
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines: vec![
                JournalLine {
                    leg: LegInput {
                        account_version_id: debit_acct.clone(),
                        side: LegSide::Debit,
                        amount: m1,
                        base_amount: m1,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: debit_acct.clone(),
                        side: LegSide::Debit,
                        amount: m2,
                        base_amount: m2,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: credit_acct.clone(),
                        side: LegSide::Credit,
                        amount: total,
                        base_amount: total,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(0),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
            ],
            pairs: vec![
                JournalPair {
                    debit_line_no: 1,
                    credit_line_no: 3,
                    base_amount: m1,
                    nu_amount: zero,
                },
                JournalPair {
                    debit_line_no: 2,
                    credit_line_no: 3,
                    base_amount: m2,
                    nu_amount: zero,
                },
            ],
        });
    }
    let posting_group = PostingGroup {
        document_id: Some(DocumentId::parse(DOC_RECEIPT)?),
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: cur,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    };
    let (orig_entry_id, orig_group_id, storno_entry_id, storno_group_id) = {
        let tx = host.begin_immediate_write().await?;
        let mut post_ctx = ctx.clone();
        post_ctx.correlation_id = CommandReceiptId::generate();
        let raw = journal::dispatch(
            tx.conn()?,
            &post_ctx,
            "ledger.post_manual_memo",
            &serde_json::to_value(&posting_group)?,
            "k-post-f16-orig",
            NOW_MS,
        )?
        .ok_or("expected posting receipt")?;
        let v: Value = serde_json::from_str(&raw)?;
        let orig_entry = JournalEntryId::parse(v["entryId"].as_str().ok_or("missing entryId")?)?;
        let orig_group =
            JournalEntryId::parse(v["postingGroupId"].as_str().ok_or("missing groupId")?)?;

        let storno_req = FullStornoDispatchPayload {
            request: FullStornoRequest {
                idempotency_key: "k-f16-storno-live".to_owned(),
                source: StornoSourceExpectation {
                    org_id: org.clone(),
                    entry_id: orig_entry.clone(),
                    posting_group_id: orig_group.clone(),
                    source_document_id: Some(DocumentId::parse(DOC_RECEIPT)?),
                    expected_version: 1,
                },
                occurred_on: date,
                reason: "Full red storno before stock compensation".to_owned(),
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
                        amount: m1,
                        lot_available: true,
                    },
                    StockPositionCheck {
                        line_key: LINE_2.to_owned(),
                        warehouse_id: WH_2.to_owned(),
                        lot_id: SKU_2.to_owned(),
                        qty_micro: QtyMicro(1_000_000),
                        amount: m2,
                        lot_available: true,
                    },
                ],
            }),
            current_source_version: Some(1),
        };
        let mut storno_ctx = ctx.clone();
        storno_ctx.correlation_id = CommandReceiptId::generate();
        let storno_raw = journal::dispatch(
            tx.conn()?,
            &storno_ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&storno_req)?,
            "k-f16-storno-live",
            NOW_MS + 1,
        )?
        .ok_or("expected storno receipt")?;
        let storno_rec: FullStornoReceipt = serde_json::from_str(&storno_raw)?;
        tx.commit()?;
        (
            orig_entry,
            orig_group,
            storno_rec.storno_entry_id,
            storno_rec.storno_posting_group_id,
        )
    };

    // 3. Now `compensate` with `localBookFixture: false` succeeds against the real sealed F16 pair.
    let live_link = json!({
        "originalEntryId": orig_entry_id,
        "originalPostingGroupId": orig_group_id,
        "stornoEntryId": storno_entry_id,
        "stornoPostingGroupId": storno_group_id,
        "netDebit": {"minor": "0", "currency": "RUB"},
        "netCredit": {"minor": "0", "currency": "RUB"},
        "localBookFixture": false
    });
    let raw_rec = run_cmd(
        &mut host,
        &ctx,
        COMPENSATE_STOCK,
        "k-comp-live-f16",
        &compensation_payload(
            1,
            APPROVED_COMPENSATION_METHOD,
            stock_resources(),
            live_link,
        ),
    )
    .await?;
    let receipt: StockCompensationReceipt = serde_json::from_str(&raw_rec)?;
    assert!(!receipt.ledger_storno.local_book_fixture);
    assert_eq!(receipt.total_reversal_amount.minor, -34_050);

    // 4. Reopen and verify non-tautological live DB reconciliation in `recover`.
    drop(host);
    let reopened = open_sqlite(&db_path)?;
    {
        let tx = reopened.begin_immediate_write().await?;
        let rec: StockCompensationRecovery = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_RECOVER,
                &json!({"id": "k-comp-live-f16"}),
                NOW_MS + 2,
            )?
            .data,
        )?;
        assert_eq!(rec.status, "committed");
        assert!(rec.register_reconciled);
        assert!(rec.ledger_reconciled);
        assert!(rec.period_open);
        assert!(rec.write_authorized);
        assert!(rec.can_complete_replacement);
        assert!(
            !rec.receipt
                .expect("receipt")
                .ledger_storno
                .local_book_fixture
        );
    }

    Ok(())
}

/// F17c-B4 regression: `preflight` aggregates required qty per `(warehouse_id, item_variant_id)`
/// across multiple lines before comparing against `inv_availability_slot`.
#[tokio::test]
async fn sqlite_preflight_aggregates_same_resource_across_lines() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("f17c_same_res.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = ctx_for(org.clone(), tenant.clone(), "*");

    let mut host = open_sqlite(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        tx.commit()?;
    }

    let same_resource_map = json!({
        LINE_1: {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        LINE_2: {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
    });
    run_cmd(
        &mut host,
        &ctx,
        "docs.create_primary",
        "k-create-same-res",
        &two_line_create_payload(),
    )
    .await?;
    run_cmd(
        &mut host,
        &ctx,
        "docs.post_primary",
        "k-post-same-res",
        &json!({
            "docId": DOC_RECEIPT,
            "expectedDraftRevision": 1,
            "resources": same_resource_map
        }),
    )
    .await?;

    // Consume 1 of the 2 units on (WH_1, SKU_1), leaving 1_000_000 available while total required is 2_000_000.
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 2_000_000);
        tx.conn()?.execute(
            "UPDATE inv_availability_slot SET available_qty_micro=0
             WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3",
            [org.as_str(), WH_1, SKU_1],
        )?;
        tx.conn()?.execute(
            "UPDATE inv_availability_slot SET available_qty_micro=1000000
             WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND warehouse_id=?2 AND item_variant_id=?3 AND slot_no=0",
            [org.as_str(), WH_1, SKU_1],
        )?;
        assert_eq!(available_for(tx.conn()?, &org, WH_1, SKU_1)?, 1_000_000);
        let pre: StockCompensationPreflight = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &ctx,
                COMPENSATION_PREFLIGHT,
                &json!({"id": DOC_RECEIPT}),
                NOW_MS,
            )?
            .data,
        )?;
        assert!(!pre.eligible);
        assert_eq!(pre.positions.len(), 2);
        assert!(!pre.positions[0].lot_available);
        assert!(!pre.positions[1].lot_available);
        assert_eq!(pre.escalate_to.as_deref(), Some("methodologist"));
        tx.commit()?;
    }

    Ok(())
}

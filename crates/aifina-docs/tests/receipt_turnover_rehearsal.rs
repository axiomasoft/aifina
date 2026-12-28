//! Reproducible SQLite 3.54+ STRICT rehearsal for receipt correction `340,50 -> 335,50 RUB` (K19):
//! verifies every row of `turnover.tsv` (`draft`, `post`, `replay`, `reverse`, `resume`, `replace`, `read`),
//! mid-chain stops and remainder-only continuation (F16 -> blocked before F17c -> F17c -> closed-period copy
//! -> mid-write abort -> replace), 4 independent readers after client restart (document, stock, journal, OSV),
//! full provenance/link metadata, negative access checks, and baseline-copy rollback with audit archive.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, JournalEntryId,
    Money, OrgId, ProblemDetails, QtyMicro, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_docs::{
    storage::{
        APPROVED_COMPENSATION_METHOD, COMPENSATE_STOCK, COMPLETE_REPLACEMENT, REPLACEMENT_RESUME,
        ReceiptReplacementReceipt, ReplacementResumeState, StockCompensationReceipt,
    },
    workbench::verify_post_replay,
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
use aifina_ports::CommandReceipt;
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, journal, metadata::query_metadata, tax},
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TURNOVER_TSV: &str = "\
step\tfirst_minor\tsecond_minor\tunits_delta\tdebit_delta\tcredit_delta\tdebit_to_date\tcredit_to_date\tunits_to_date
draft\t10000\t24050\t0\t0\t0\t0\t0\t0
post\t10000\t24050\t2\t34050\t34050\t34050\t34050\t2
replay\t10000\t24050\t0\t0\t0\t34050\t34050\t2
reverse\t10000\t24050\t-2\t-34050\t-34050\t0\t0\t0
resume\t10000\t24050\t0\t0\t0\t0\t0\t0
replace\t10000\t23550\t2\t33550\t33550\t33550\t33550\t2
read\t10000\t23550\t0\t0\t0\t33550\t33550\t2";

const DOC_ORIG: &str = "doc_00000000000000000000000071";
const DOC_REPL: &str = "doc_00000000000000000000000072";
const LINE_1: &str = "lin_00000000000000000000000071";
const LINE_2: &str = "lin_00000000000000000000000072";
const RLINE_1: &str = "lin_00000000000000000000000073";
const RLINE_2: &str = "lin_00000000000000000000000074";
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
const NOW_MS: i64 = 1_776_384_000_000;
const UNIT_MICRO: i64 = 1_000_000;
const REASON: &str = "Correction 340.50 -> 335.50 RUB (line 2 price fix)";

#[derive(Clone, Copy, Debug)]
struct ExpectedRow {
    step: &'static str,
    first_minor: i64,
    second_minor: i64,
    units_delta: i64,
    debit_delta: i64,
    credit_delta: i64,
    debit_to_date: i64,
    credit_to_date: i64,
    units_to_date: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Snapshot {
    units: i64,
    rsbu_dr: i64,
    rsbu_cr: i64,
    mgmt_dr: i64,
    mgmt_cr: i64,
}

fn parse_expected_rows() -> Res<Vec<ExpectedRow>> {
    let mut rows = Vec::new();
    for line in TURNOVER_TSV.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 9 {
            return Err(format!("expected 9 TSV columns, got {}", cols.len()).into());
        }
        rows.push(ExpectedRow {
            step: cols[0],
            first_minor: cols[1].parse()?,
            second_minor: cols[2].parse()?,
            units_delta: cols[3].parse()?,
            debit_delta: cols[4].parse()?,
            credit_delta: cols[5].parse()?,
            debit_to_date: cols[6].parse()?,
            credit_to_date: cols[7].parse()?,
            units_to_date: cols[8].parse()?,
        });
    }
    Ok(rows)
}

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
    let key = Zeroizing::new([0x71u8; 32]);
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
         VALUES(?1,1,'TurnoverRehearsalOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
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

fn snapshot(conn: &Connection, org: &OrgId, ctx: &TenantCtx) -> Res<Snapshot> {
    let u1 = available_for(conn, org, WH_1, SKU_1)?;
    let u2 = available_for(conn, org, WH_2, SKU_2)?;
    let (rsbu_dr, rsbu_cr) = trial_balance_totals(conn, ctx, "RSBU")?;
    let (mgmt_dr, mgmt_cr) = trial_balance_totals(conn, ctx, "MGMT")?;
    Ok(Snapshot {
        units: (u1 + u2) / UNIT_MICRO,
        rsbu_dr,
        rsbu_cr,
        mgmt_dr,
        mgmt_cr,
    })
}

fn assert_row(
    prev: Snapshot,
    curr: Snapshot,
    exp: ExpectedRow,
    log: &mut Vec<Value>,
) -> Res<Snapshot> {
    assert_eq!(curr.units, exp.units_to_date, "units_to_date {}", exp.step);
    assert_eq!(
        curr.units - prev.units,
        exp.units_delta,
        "units_delta {}",
        exp.step
    );
    for (book, dr, cr, pdr, pcr) in [
        (
            "RSBU",
            curr.rsbu_dr,
            curr.rsbu_cr,
            prev.rsbu_dr,
            prev.rsbu_cr,
        ),
        (
            "MGMT",
            curr.mgmt_dr,
            curr.mgmt_cr,
            prev.mgmt_dr,
            prev.mgmt_cr,
        ),
    ] {
        assert_eq!(dr, exp.debit_to_date, "{book} debit_to_date {}", exp.step);
        assert_eq!(cr, exp.credit_to_date, "{book} credit_to_date {}", exp.step);
        assert_eq!(dr - pdr, exp.debit_delta, "{book} debit_delta {}", exp.step);
        assert_eq!(
            cr - pcr,
            exp.credit_delta,
            "{book} credit_delta {}",
            exp.step
        );
    }
    log.push(json!({
        "step": exp.step,
        "firstMinor": exp.first_minor,
        "secondMinor": exp.second_minor,
        "unitsDelta": curr.units - prev.units,
        "debitDelta": curr.rsbu_dr - prev.rsbu_dr,
        "creditDelta": curr.rsbu_cr - prev.rsbu_cr,
        "debitToDate": curr.rsbu_dr,
        "creditToDate": curr.rsbu_cr,
        "unitsToDate": curr.units,
        "rsbu": [curr.rsbu_dr, curr.rsbu_cr],
        "mgmt": [curr.mgmt_dr, curr.mgmt_cr]
    }));
    Ok(curr)
}

#[tokio::test]
async fn sqlite_k19_turnover_tsv_four_readers_and_rollback() -> Res {
    let expected = parse_expected_rows()?;
    assert_eq!(expected.len(), 7);
    let mut step_log = Vec::with_capacity(7);

    let dir = tempfile::tempdir()?;
    let active_db = dir.path().join("turnover_active.sqlite");
    let baseline_copy = dir.path().join("turnover_baseline.sqlite");
    let closed_copy = dir.path().join("turnover_closed_period.sqlite");
    let audit_copy = dir.path().join("turnover_audit.sqlite");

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
    let ai_ctx = make_ctx(&org, &tenant, "chief_accountant", "*", ActorKind::Ai);

    // 0. Seed untouched baseline and copy it for rollback verification.
    let host = open_sqlite(&active_db)?;
    let mut prev = {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant)?;
        let s = snapshot(tx.conn()?, &org, &orig_ctx)?;
        assert_eq!(
            s,
            Snapshot {
                units: 0,
                rsbu_dr: 0,
                rsbu_cr: 0,
                mgmt_dr: 0,
                mgmt_cr: 0
            }
        );
        tx.commit()?;
        s
    };
    drop(host);
    std::fs::copy(&active_db, &baseline_copy)?;
    let mut host = open_sqlite(&active_db)?;

    // 1. `draft` (10000 + 24050 = 34050, 0 units, 0 OSV).
    run_cmd(
        &mut host,
        &orig_ctx,
        "docs.create_primary",
        "k19-create-34050",
        &json!({
            "directionId": DIR_MAIN,
            "renderData": {"sellerTitle": {"number": "UPD-34050-K19"}},
            "document": receipt_doc_json(DOC_ORIG, LINE_1, LINE_2, 10_000, 24_050)
        }),
    )
    .await?;
    prev = {
        let tx = host.begin_immediate_write().await?;
        let s = snapshot(tx.conn()?, &org, &orig_ctx)?;
        assert_row(prev, s, expected[0], &mut step_log)?
    };

    // 2. `post` (10000 + 24050 = 34050, +2 units, 34050/34050 on RSBU & MGMT).
    let post_key = "k19-post-34050";
    let post_payload = json!({
        "docId": DOC_ORIG,
        "expectedDraftRevision": 1,
        "resources": resources_for(LINE_1, LINE_2)
    });
    let post_raw = run_cmd(
        &mut host,
        &orig_ctx,
        "docs.post_primary",
        post_key,
        &post_payload,
    )
    .await?;
    let post_receipt = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: serde_json::from_str(&post_raw)?,
        idempotency_replayed: false,
    };
    let (orig_entry_id, orig_group_id) = {
        let tx = host.begin_immediate_write().await?;
        let s = snapshot(tx.conn()?, &org, &orig_ctx)?;
        prev = assert_row(prev, s, expected[1], &mut step_log)?;
        let (eid, gid): (String, String) = tx.conn()?.query_row(
            "SELECT id, posting_group_id FROM fin_journal_entry
             WHERE org_id=?1 AND document_id=?2 AND book_code='RSBU'",
            params![org.as_str(), DOC_ORIG],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        (JournalEntryId::parse(&eid)?, JournalEntryId::parse(&gid)?)
    };

    // 3. `replay` (0 deltas, 34050/34050/2): receipt binding verified, duplicate post rejected 409.
    let post_payload_jcs = canonicalize_jcs_string(&post_payload)?;
    verify_post_replay(&org, post_key, &post_payload_jcs, &post_receipt)?;
    let dup_err = run_cmd(
        &mut host,
        &orig_ctx,
        "docs.post_primary",
        post_key,
        &post_payload,
    )
    .await
    .unwrap_err();
    assert_eq!(dup_err.status, 409);
    assert_eq!(dup_err.code, "aifina.ledger.draft_revision_conflict");
    prev = {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(table_count(tx.conn()?, "accum_generic_movement", &org)?, 2);
        assert_eq!(table_count(tx.conn()?, "fin_journal_entry", &org)?, 2);
        let legacy_j = tax::query(
            tx.conn()?,
            &orig_ctx,
            "docs.workbench.journal",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 1,
        )?
        .data;
        assert!(legacy_j["journalEntryId"].as_str().is_some());
        let jgrp = tax::query(
            tx.conn()?,
            &orig_ctx,
            "docs.workbench.journal_group",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 2,
        )?
        .data;
        assert_eq!(jgrp["entries"].as_array().map(Vec::len), Some(2));
        let s = snapshot(tx.conn()?, &org, &orig_ctx)?;
        assert_row(prev, s, expected[2], &mut step_log)?
    };

    // 4a. Failure between steps: F16 storno accepted, F17c NOT yet run -> replacement blocked (409).
    let date = BusinessDate::parse("2026-04-15")?;
    let cur = CurrencyCode::RUB;
    let storno_key = "k19-f16-storno-34050";
    let comp_key = "k19-f17c-comp-34050";
    let repl_key = "k19-f17a-repl-33550";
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
                reason: REASON.to_owned(),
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
                        qty_micro: QtyMicro(UNIT_MICRO),
                        amount: Money::new(10_000, cur)?,
                        lot_available: true,
                    },
                    StockPositionCheck {
                        line_key: LINE_2.to_owned(),
                        warehouse_id: WH_2.to_owned(),
                        lot_id: SKU_2.to_owned(),
                        qty_micro: QtyMicro(UNIT_MICRO),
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
            &serde_json::to_value(&req)?,
            storno_key,
            NOW_MS + 3,
        )?
        .ok_or("expected F16 storno receipt")?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    let repl_payload = json!({
        "stornoIdempotencyKey": storno_key,
        "compensationIdempotencyKey": comp_key,
        "originalDocId": DOC_ORIG,
        "expectedSourceDraftRevision": 1,
        "reason": REASON,
        "replacementDocument": receipt_doc_json(DOC_REPL, RLINE_1, RLINE_2, 10_000, 23_550),
        "resources": resources_for(RLINE_1, RLINE_2)
    });
    let mid_stop_state: ReplacementResumeState = {
        let tx = host.begin_immediate_write().await?;
        serde_json::from_value(
            tax::query(
                tx.conn()?,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 4,
            )?
            .data,
        )?
    };
    assert_eq!(mid_stop_state.status, "blocked");
    assert!(mid_stop_state.ledger_reconciled);
    assert!(!mid_stop_state.register_reconciled);
    assert!(!mid_stop_state.can_complete_replacement);
    assert_eq!(
        run_cmd(
            &mut host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            "k19-blocked-before-f17c",
            &repl_payload,
        )
        .await
        .unwrap_err()
        .status,
        409
    );

    // 4b. `reverse`: complete ONLY the remainder (F17c stock compensation).
    let comp_rec: StockCompensationReceipt = serde_json::from_str(
        &run_cmd(
            &mut host,
            &storno_ctx,
            COMPENSATE_STOCK,
            comp_key,
            &json!({
                "docId": DOC_ORIG,
                "expectedDraftRevision": 1,
                "occurredOn": "2026-04-15",
                "reason": REASON,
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
    assert_eq!(comp_rec.total_reversal_amount.minor, -34_050);
    prev = {
        let tx = host.begin_immediate_write().await?;
        let s = snapshot(tx.conn()?, &org, &repl_ctx)?;
        assert_row(prev, s, expected[3], &mut step_log)?
    };

    // 5. `resume` after restart; verify closed-period copy and mid-write abort rollback.
    drop(host);
    std::fs::copy(&active_db, &closed_copy)?;
    {
        let mut copy_host = open_sqlite(&closed_copy)?;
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
            tx.commit()?;
        }
        let closed_err = run_cmd(
            &mut copy_host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            "k19-closed-period",
            &repl_payload,
        )
        .await
        .unwrap_err();
        assert_eq!(closed_err.code, "aifina.ledger.period_closed");
        assert_eq!(closed_err.status, 409);
    }

    let mut host = open_sqlite(&active_db)?;
    prev = {
        let tx = host.begin_immediate_write().await?;
        let ready: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 5,
            )?
            .data,
        )?;
        assert_eq!(ready.status, "ready_for_replacement");
        assert!(ready.can_complete_replacement);
        // Negative access checks before replacement.
        for bad_ctx in [&other_dir_ctx, &cfo_ctx, &ai_ctx] {
            let st: ReplacementResumeState = serde_json::from_value(
                tax::query(
                    tx.conn()?,
                    bad_ctx,
                    REPLACEMENT_RESUME,
                    &json!({"id": storno_key}),
                    NOW_MS + 6,
                )?
                .data,
            )?;
            assert!(!st.can_complete_replacement);
        }
        let s = snapshot(tx.conn()?, &org, &repl_ctx)?;
        assert_row(prev, s, expected[4], &mut step_log)?
    };
    let foreign_tenant = TenantId::generate();
    {
        let tx = host.begin_immediate_write().await?;
        seed_sqlite(tx.conn()?, &foreign_org, &foreign_tenant)?;
        let foreign_ctx = make_ctx(
            &foreign_org,
            &foreign_tenant,
            "chief_accountant",
            "*",
            ActorKind::Human,
        );
        let st: ReplacementResumeState = serde_json::from_value(
            tax::query(
                tx.conn()?,
                &foreign_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 6,
            )?
            .data,
        )?;
        assert_eq!(st.status, "not_found");
        tx.commit()?;
    }

    // Abort mid-write on 2nd movement insert -> rollback keeps `0/0/0`.
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!(
            "CREATE TEMP TRIGGER abort_second_k19_move
             BEFORE INSERT ON accum_generic_movement
             WHEN NEW.recorder_doc_id = '{DOC_REPL}'
               AND (SELECT COUNT(*) FROM accum_generic_movement
                    WHERE recorder_doc_id = '{DOC_REPL}') >= 1
             BEGIN SELECT RAISE(ABORT, 'simulated crash before commit'); END;"
        ))?;
        tx.commit()?;
    }
    let abort_err = run_cmd(
        &mut host,
        &repl_ctx,
        COMPLETE_REPLACEMENT,
        repl_key,
        &repl_payload,
    )
    .await
    .unwrap_err();
    assert!(abort_err.detail.contains("simulated crash") || abort_err.status >= 400);
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch("DROP TRIGGER IF EXISTS temp.abort_second_k19_move;")?;
        assert_eq!(snapshot(tx.conn()?, &org, &repl_ctx)?, prev);
        tx.commit()?;
    }

    // 6. `replace`: complete ONLY the remainder (335,50 RUB, +2 units, 33550/33550).
    let repl_rec: ReceiptReplacementReceipt = serde_json::from_str(
        &run_cmd(
            &mut host,
            &repl_ctx,
            COMPLETE_REPLACEMENT,
            repl_key,
            &repl_payload,
        )
        .await?,
    )?;
    assert_eq!(repl_rec.total_amount.minor, 33_550);
    assert_eq!(repl_rec.total_qty_micro.0, 2 * UNIT_MICRO);
    prev = {
        let tx = host.begin_immediate_write().await?;
        let s = snapshot(tx.conn()?, &org, &repl_ctx)?;
        assert_row(prev, s, expected[5], &mut step_log)?
    };

    // 7. `read`: restart client and independently read Document, Stock, Journal, and OSV.
    drop(host);
    let host = open_sqlite(&active_db)?;
    let (read_snap, metadata_summary) = {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;

        // Reader 1: Document (`docs.primary` + `docs.workbench.posted_snapshot`).
        let orig_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_ORIG}),
            NOW_MS + 10,
        )?
        .data;
        let repl_doc = tax::query(
            conn,
            &repl_ctx,
            "docs.primary",
            &json!({"id": DOC_REPL}),
            NOW_MS + 11,
        )?
        .data;
        let repl_snap = tax::query(
            conn,
            &repl_ctx,
            "docs.workbench.posted_snapshot",
            &json!({"id": DOC_REPL}),
            NOW_MS + 12,
        )?
        .data;
        assert_eq!(orig_doc["header"]["totals"]["gross"]["minor"], "34050");
        assert_eq!(repl_doc["header"]["totals"]["gross"]["minor"], "33550");
        assert_eq!(repl_snap["header"]["totals"]["gross"]["minor"], "33550");
        assert!(repl_snap["ext"]["resources"].is_object());

        // Reader 2: Stock (`inv_availability_slot` + `accum_generic_movement`, 2 units NOT 4).
        assert_eq!(available_for(conn, &org, WH_1, SKU_1)?, UNIT_MICRO);
        assert_eq!(available_for(conn, &org, WH_2, SKU_2)?, UNIT_MICRO);
        assert_eq!(
            net_stock_valuation(conn, &org, WH_1, SKU_1)?,
            (UNIT_MICRO, 10_000)
        );
        assert_eq!(
            net_stock_valuation(conn, &org, WH_2, SKU_2)?,
            (UNIT_MICRO, 23_550)
        );

        // Reader 3: Journal (`docs.workbench.journal_group` + `fin.journal_entry`, 6 entries / 2 storno).
        let repl_jgrp = tax::query(
            conn,
            &repl_ctx,
            "docs.workbench.journal_group",
            &json!({"id": DOC_REPL}),
            NOW_MS + 13,
        )?
        .data;
        assert_eq!(repl_jgrp["entries"].as_array().map(Vec::len), Some(2));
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

        // Reader 4: OSV (`fin.trial_balance` for RSBU & MGMT = 33550 / 33550).
        let s = snapshot(conn, &org, &repl_ctx)?;
        assert_row(prev, s, expected[6], &mut step_log)?;

        // Provenance & links via `REPLACEMENT_RESUME`.
        let resumed: ReplacementResumeState = serde_json::from_value(
            tax::query(
                conn,
                &repl_ctx,
                REPLACEMENT_RESUME,
                &json!({"id": storno_key}),
                NOW_MS + 14,
            )?
            .data,
        )?;
        assert_eq!(resumed.status, "replacement_committed");
        let opened = resumed.replacement.as_ref().ok_or("missing replacement")?;
        assert_eq!(opened.original_doc_id.as_str(), DOC_ORIG);
        assert_eq!(opened.reversal_doc_id, comp_rec.reversal_doc_id);
        assert_eq!(opened.replacement_doc_id.as_str(), DOC_REPL);
        assert_eq!(opened.original_author, orig_ctx.actor_id.as_str());
        assert_eq!(opened.storno_author, storno_ctx.actor_id.as_str());
        assert_eq!(opened.replacement_author, repl_ctx.actor_id.as_str());
        assert_eq!(opened.original_economic_date, date);
        assert_eq!(opened.storno_occurred_on, date);
        assert_eq!(opened.replacement_occurred_on, date);
        assert_eq!(opened.reason, REASON);
        assert!(opened.replacement_posting_group_id.is_some());
        let distinct_authors = [
            &opened.original_author,
            &opened.storno_author,
            &opened.replacement_author,
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len();
        (
            s,
            json!({
                "originalDocPresent": true,
                "reversalDocPresent": true,
                "replacementDocPresent": true,
                "authorsDistinctCount": distinct_authors,
                "reasonMatches": opened.reason == REASON,
                "datesMatch": opened.original_economic_date == date
                    && opened.storno_occurred_on == date
                    && opened.replacement_occurred_on == date,
                "journalEntries": 6,
                "stornoEntries": storno_cnt,
                "replacementJournalGroupBooks": 2
            }),
        )
    };
    drop(host);

    // 8. Rollback check: archive audit copy, restore baseline copy, verify both sides independently.
    std::fs::copy(&active_db, &audit_copy)?;
    std::fs::copy(&baseline_copy, &active_db)?;

    let restored = open_sqlite(&active_db)?;
    let restored_snap = {
        let tx = restored.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(table_count(conn, "doc_header", &org)?, 0);
        assert_eq!(table_count(conn, "fin_journal_entry", &org)?, 0);
        assert_eq!(table_count(conn, "accum_generic_movement", &org)?, 0);
        snapshot(conn, &org, &orig_ctx)?
    };
    assert_eq!(
        restored_snap,
        Snapshot {
            units: 0,
            rsbu_dr: 0,
            rsbu_cr: 0,
            mgmt_dr: 0,
            mgmt_cr: 0
        }
    );
    drop(restored);

    let audit = open_sqlite(&audit_copy)?;
    let audit_snap = {
        let tx = audit.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(table_count(conn, "doc_header", &org)?, 3);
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
        snapshot(conn, &org, &repl_ctx)?
    };
    assert_eq!(audit_snap, read_snap);

    let report = json!({
        "scenario": "k19_turnover_34050_to_33550",
        "rows": step_log,
        "metadata": metadata_summary,
        "negativeChecks": {
            "midStopBeforeF17cStatus": 409,
            "duplicatePostStatus": 409,
            "closedPeriodCopyStatus": 409,
            "midWriteAbortRolledBack": true,
            "foreignOrgStatus": "not_found",
            "hiddenDirOrRoleOrAiBlocked": true
        },
        "rollback": {
            "restoredBaselineUnits": restored_snap.units,
            "restoredBaselineRsbu": [restored_snap.rsbu_dr, restored_snap.rsbu_cr],
            "auditArchiveUnits": audit_snap.units,
            "auditArchiveRsbu": [audit_snap.rsbu_dr, audit_snap.rsbu_cr]
        }
    });
    println!("F17B_TURNOVER_JSON {report}");
    Ok(())
}

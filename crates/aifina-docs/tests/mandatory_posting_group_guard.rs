//! Dual-DB (SQLite 3.54+ STRICT & PG 19 FORCE RLS) verification of mandatory posting group
//! enforcement in `docs.post_primary`: K10 fail-closed rollback, K11 standard & partial-accepted
//! tax postings (34050/34050 and 10000+2000=12000), group composition checks, and operational-only.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, ExtensionId, OrgId, ProblemDetails, SessionId, TenantCtx,
    TenantId, canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgPool, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, TenantPrologueCtx,
    adapters::metadata::apply_metadata_migration as pg_mig, begin_read_tx, begin_write_tx,
    metadata_database,
};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{TestPg19, posting_guest as pg_w};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
use zeroize::Zeroizing;

#[path = "../../aifina-api/tests/support/journal_command.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

static PG19: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const PG_INIT: &str = include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

const DOC_1: &str = "doc_00000000000000000000000041";
const DOC_2: &str = "doc_00000000000000000000000042";
const LINE_1: &str = "lin_00000000000000000000000041";
const LINE_2: &str = "lin_00000000000000000000000042";
const LINE_TAX: &str = "lin_00000000000000000000000043";
const DIR_MAIN: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const ACC_STOCK: &str = "acc_01J00000000000000000000041";
const ACC_TAX: &str = "acc_01J00000000000000000000019";
const ACC_PAYABLE: &str = "acc_01J00000000000000000000060";
const ACC_OTHER: &str = "acc_01J00000000000000000000051";
const ACC_OTHER_2: &str = "acc_01J00000000000000000000062";
const ACV_STOCK: &str = "acv_01J00000000000000000000041";
const ACV_TAX: &str = "acv_01J00000000000000000000019";
const ACV_PAYABLE: &str = "acv_01J00000000000000000000060";
const ACV_OTHER: &str = "acv_01J00000000000000000000051";
const ACV_OTHER_2: &str = "acv_01J00000000000000000000062";
const NOW_MS: i64 = 1_776_211_200_000;

fn ctx_for(org: OrgId, tenant: TenantId) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_db(path: &std::path::Path) -> Res<SqliteLifecycleHost> {
    let key = Zeroizing::new([0x55u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn seed_accounts_sql(org: &OrgId) -> String {
    format!(
        "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{org}','{ACC_STOCK}',1000,'STK','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_TAX}',1000,'TAX','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_PAYABLE}',1000,'PAY','SHARED','active_passive','RUB','2026-01-01'),
         ('{org}','{ACC_OTHER}',1000,'CSH','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_OTHER_2}',1000,'RCV','SHARED','active_passive','RUB','2026-01-01');
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{org}','{ACV_STOCK}',1000,'{ACC_STOCK}','STK','balance','active',TRUE,'{{\"en\":\"Stock\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_TAX}',1000,'{ACC_TAX}','TAX','balance','active',TRUE,'{{\"en\":\"Input Tax\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_PAYABLE}',1000,'{ACC_PAYABLE}','PAY','balance','active_passive',TRUE,'{{\"en\":\"Payable\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_OTHER}',1000,'{ACC_OTHER}','CSH','balance','active',TRUE,'{{\"en\":\"Cash\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_OTHER_2}',1000,'{ACC_OTHER_2}','RCV','balance','active_passive',TRUE,'{{\"en\":\"Receivable\"}}','/','2026-01-01',1000);"
    )
}

fn seed_sqlite(conn: &Connection, org: &OrgId, tenant: &TenantId, settings: &Value) -> Res {
    let settings_jcs = canonicalize_jcs_string(settings)?;
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'TestOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
        [org.as_str(), tenant.as_str(), settings_jcs.as_str()],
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
         ('{org}','REGISTER','2026-04','OPEN',1,'fixture',0),
         ('{org}','RSBU','2026-04','OPEN',1,'fixture',0),
         ('{org}','MGMT','2026-04','OPEN',1,'fixture',0);
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;
         {}",
        seed_accounts_sql(org)
    ))?;
    Ok(())
}

fn two_line_create_payload(doc_id: &str) -> Value {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amt = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": null,
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amt(m),
            "traces": []
        })
    };
    json!({
        "directionId": DIR_MAIN,
        "document": {
            "header": {
                "id": doc_id,
                "kind": "UPD_503",
                "economic_date": "2026-04-15",
                "doc_signed_on": "2026-04-15",
                "edo_received_on": null,
                "accepted_on": null,
                "buyer_accept_code": null,
                "minor_exponent": 2,
                "totals": amt(34_050)
            },
            "lines": [line(LINE_1, 10_000), line(LINE_2, 24_050)],
            "advance_invoices": []
        },
        "renderData": {
            "sellerTitle": {"number": "PT-340"},
            "resources": {
                (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        }
    })
}

fn two_line_post_payload(doc_id: &str) -> Value {
    json!({
        "docId": doc_id,
        "expectedDraftRevision": 1,
        "resources": {
            (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
            (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
        }
    })
}

fn partial_tax_create_payload(doc_id: &str) -> Value {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    // 2 units invoiced @ 100.00 RUB + 20% tax => invoiced net=20000, vat=4000, gross=24000.
    // Only 1 unit accepted => accepted net=10000, vat=2000, gross=12000.
    let inv_totals = json!({"net": money(20_000), "vat": money(4_000), "gross": money(24_000)});
    json!({
        "directionId": DIR_MAIN,
        "document": {
            "header": {
                "id": doc_id,
                "kind": "UPD_503",
                "economic_date": "2026-04-15",
                "doc_signed_on": "2026-04-15",
                "edo_received_on": null,
                "accepted_on": "2026-04-15",
                "buyer_accept_code": "2",
                "minor_exponent": 2,
                "totals": inv_totals
            },
            "lines": [{
                "id": LINE_TAX,
                "qty_scaled_11": "200000000000",
                "price_scaled_11": "10000000000000",
                "accepted_qty_scaled_11": "100000000000",
                "vat_rate": {"num": 20, "den": 100},
                "rounding": "HALF_UP",
                "totals": inv_totals,
                "traces": []
            }],
            "advance_invoices": []
        },
        "renderData": {
            "sellerTitle": {"number": "PT-120"},
            "resources": {
                (LINE_TAX): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
            }
        }
    })
}

fn partial_tax_post_payload(doc_id: &str) -> Value {
    json!({
        "docId": doc_id,
        "expectedDraftRevision": 1,
        "resources": {
            (LINE_TAX): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
        }
    })
}

fn standard_policy_json(with_tax: bool) -> Value {
    let mut rules = json!({
        "stockDebitAccountId": ACC_STOCK,
        "payableCreditAccountId": ACC_PAYABLE
    });
    if with_tax {
        rules["taxDebitAccountId"] = json!(ACC_TAX);
    }
    json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU", "MGMT"],
            "rules": rules
        }
    })
}

fn state_tuple(
    conn: &Connection,
    org: &OrgId,
    doc_id: &str,
) -> Res<(String, bool, i64, i64, i64, i64)> {
    Ok(conn.query_row(
        "SELECT
            (SELECT status FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT number IS NOT NULL FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COALESCE(SUM(amount_minor), 0) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND document_id=?2),
            (SELECT COUNT(*) FROM fin_entry_seal s JOIN fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.org_id=?1 AND e.document_id=?2)",
        [org.as_str(), doc_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )?)
}

async fn run_cmd(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
) -> Result<String, ProblemDetails> {
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    let tx = host
        .begin_immediate_write()
        .await
        .map_err(|e| ProblemDetails::from_code("aifina.storage.error", e.to_string()))?;
    let res = tax::command(
        tx.conn()
            .map_err(|e| ProblemDetails::from_code("aifina.storage.error", e.to_string()))?,
        &call_ctx,
        key,
        payload,
        idem,
        NOW_MS,
    );
    match res {
        Ok(out) => {
            tx.commit()
                .map_err(|e| ProblemDetails::from_code("aifina.storage.error", e.to_string()))?;
            Ok(out)
        }
        Err(err) => {
            drop(tx);
            Err(err)
        }
    }
}

async fn set_org_settings(host: &SqliteLifecycleHost, org: &OrgId, settings: &Value) -> Res {
    let jcs = canonicalize_jcs_string(settings)?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "UPDATE core_organization SET settings=?1 WHERE id=?2",
        [jcs.as_str(), org.as_str()],
    )?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn mandatory_profile_rejects_missing_or_invalid_group_and_preserves_operational_only() -> Res
{
    let dir = tempfile::tempdir()?;
    let host = open_db(&dir.path().join("k10.db"))?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = ctx_for(org.clone(), tenant.clone());
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(
            tx.conn()?,
            &org,
            &tenant,
            &json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": ["RSBU"]}}),
        )?;
        tx.commit()?;
    }
    run_cmd(
        &host,
        &ctx,
        "docs.create_primary",
        &two_line_create_payload(DOC_1),
        "k10-create",
    )
    .await?;

    let assert_clean_draft = |conn: &Connection| -> Res {
        assert_eq!(
            state_tuple(conn, &org, DOC_1)?,
            ("DRAFT".into(), false, 0, 0, 0, 0)
        );
        Ok(())
    };

    // 1. No rules and no hooks -> 409 missing_posting_group, full rollback.
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-no-rule",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
    }

    // 2. Installed plugin WITHOUT postingHook -> 409 missing_posting_group, full rollback.
    let ext_empty = ExtensionId::generate();
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!(
            "INSERT INTO ext_plugin VALUES('{ext_empty}',1,'no-hook','1','1','{{}}','ACTIVE','third_party_wasm',FALSE);
             INSERT INTO ext_plugin_org VALUES('{ext_empty}','{org}',1,'no-hook',TRUE,NULL,NULL);"
        ))?;
        tx.commit()?;
    }
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-empty-plugin",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
    }

    // 3. Non-critical failing hook quarantined -> 0 sealed entries -> 409 missing_posting_group, full rollback.
    let bad_wasm = hex::encode(pg_w::guest(99_999, "RUB")?);
    let nc_manifest = canonicalize_jcs_string(&json!({
        "postingHook": {"priority": 1, "componentHex": bad_wasm, "accountingCritical": false}
    }))?;
    let ext_nc = ExtensionId::generate();
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!(
            "INSERT INTO ext_plugin VALUES('{ext_nc}',1,'nc-hook','1','1','{nc_manifest}','ACTIVE','third_party_wasm',FALSE);
             INSERT INTO ext_plugin_org VALUES('{ext_nc}','{org}',1,'nc-hook',TRUE,NULL,NULL);"
        ))?;
        tx.commit()?;
    }
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-quarantine",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
    }

    // 4. Demo 17 WASM hook (emits 17 != 34050) -> 422 posting_group_amount_mismatch, full rollback.
    let demo_wasm = hex::encode(pg_w::guest(34_050, "RUB")?);
    let demo_manifest = canonicalize_jcs_string(&json!({
        "postingHook": {"priority": 2, "componentHex": demo_wasm, "accountingCritical": true}
    }))?;
    let ext_demo = ExtensionId::generate();
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!(
            "DELETE FROM ext_plugin_org WHERE org_id='{org}';
             INSERT INTO ext_plugin VALUES('{ext_demo}',1,'demo-17','1','1','{demo_manifest}','ACTIVE','third_party_wasm',FALSE);
             INSERT INTO ext_plugin_org VALUES('{ext_demo}','{org}',1,'demo-17',TRUE,NULL,NULL);"
        ))?;
        tx.commit()?;
    }
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-demo17",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.posting_group_amount_mismatch")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
    }

    // 5. Disallowed account via allowedAccountIds -> 422 posting_group_invalid_account, full rollback.
    set_org_settings(
        &host,
        &org,
        &json!({
            "primaryPostingPolicy": {
                "mode": "mandatory",
                "mandatoryBooks": ["RSBU"],
                "allowedAccountIds": [ACC_STOCK, ACC_PAYABLE]
            }
        }),
    )
    .await?;
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-disallowed-acc",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.posting_group_invalid_account")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
        tx.conn()?
            .execute_batch(&format!("DELETE FROM ext_plugin_org WHERE org_id='{org}';"))?;
        tx.commit()?;
    }

    // 6. Invalid policy (mandatory with empty books; operational_only with mandatory books) -> 422.
    set_org_settings(
        &host,
        &org,
        &json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": []}}),
    )
    .await?;
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-bad-policy-1",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.invalid_posting_policy")
    );
    set_org_settings(
        &host,
        &org,
        &json!({"primaryPostingPolicy": {"mode": "operational_only", "mandatoryBooks": ["RSBU"]}}),
    )
    .await?;
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-bad-policy-2",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.invalid_posting_policy")
    );

    // 7. Crash after movement insert before COMMIT -> full rollback (DRAFT, 0 movements, 0 journal, 0 seals).
    set_org_settings(&host, &org, &standard_policy_json(false)).await?;
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            "CREATE TEMP TRIGGER abort_after_movement AFTER INSERT ON accum_generic_movement
             BEGIN SELECT RAISE(ABORT, 'crash_after_movement'); END;",
        )?;
        let err = tax::command(
            tx.conn()?,
            &ctx,
            "docs.post_primary",
            &two_line_post_payload(DOC_1),
            "k10-crash-after-move",
            NOW_MS,
        )
        .unwrap_err();
        assert_eq!(err.status, 500);
        drop(tx);
    }
    {
        let tx = host.begin_immediate_write().await?;
        assert_clean_draft(tx.conn()?)?;
    }

    // 8. Explicit operational_only profile succeeds with 0 journal entries (clearly separated from mandatory).
    set_org_settings(
        &host,
        &org,
        &json!({"primaryPostingPolicy": {"mode": "operational_only", "mandatoryBooks": []}}),
    )
    .await?;
    run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k10-op-only",
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            state_tuple(tx.conn()?, &org, DOC_1)?,
            ("POSTED".into(), true, 2, 34_050, 0, 0)
        );
    }
    Ok(())
}

#[tokio::test]
async fn mandatory_profile_k11_standard_receipt_and_partial_accepted_tax_split() -> Res {
    // --- Base 1: two lines 100.00 + 240.50 = 340.50 RUB (34050 minor), VAT 0 ---
    let dir1 = tempfile::tempdir()?;
    let host1 = open_db(&dir1.path().join("k11_base1.db"))?;
    let org1 = OrgId::generate();
    let tenant1 = TenantId::generate();
    let ctx1 = ctx_for(org1.clone(), tenant1.clone());
    {
        let tx = host1.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org1, &tenant1, &standard_policy_json(false))?;
        tx.commit()?;
    }
    run_cmd(
        &host1,
        &ctx1,
        "docs.create_primary",
        &two_line_create_payload(DOC_1),
        "k11-b1-create",
    )
    .await?;
    run_cmd(
        &host1,
        &ctx1,
        "docs.post_primary",
        &two_line_post_payload(DOC_1),
        "k11-b1-post",
    )
    .await?;
    {
        let tx = host1.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            state_tuple(conn, &org1, DOC_1)?,
            ("POSTED".into(), true, 2, 34_050, 2, 2)
        );
        let rsbu_lines: Vec<String> = conn
            .prepare(
                "SELECT l.side||'|'||v.account_id||'|'||l.amount_minor||'|'||l.currency
                 FROM fin_journal_line l
                 JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
                 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
                 WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'
                 ORDER BY l.line_no",
            )?
            .query_map([org1.as_str(), DOC_1], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            rsbu_lines,
            vec![
                format!("debit|{ACC_STOCK}|34050|RUB"),
                format!("credit|{ACC_PAYABLE}|34050|RUB"),
            ]
        );
        // Verify docs.workbench.journal and studio.posting_preview.rsbu resolve the sealed group.
        let j_page = tax::query(
            conn,
            &ctx1,
            "docs.workbench.journal",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert!(j_page.data["journalEntryId"].as_str().is_some());
        let jg_page = tax::query(
            conn,
            &ctx1,
            "docs.workbench.journal_group",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert_eq!(jg_page.data["orgId"], json!(org1.as_str()));
        assert!(jg_page.data["postingGroupId"].as_str().is_some());
        let jg_entries = jg_page.data["entries"].as_array().ok_or("entries array")?;
        assert!(!jg_entries.is_empty());
        assert_eq!(
            jg_entries[0]["journalEntryId"],
            j_page.data["journalEntryId"]
        );
        assert!(jg_entries[0]["bookCode"].as_str().is_some());
        let mut wrong_dir_ctx = ctx1.clone();
        wrong_dir_ctx.visible_direction_ids = "dir_none".into();
        let jg_hidden = tax::query(
            conn,
            &wrong_dir_ctx,
            "docs.workbench.journal_group",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert_eq!(jg_hidden.data["entries"], json!([]));
        assert!(jg_hidden.data["journalEntryId"].is_null());
        let print_page = tax::query(
            conn,
            &ctx1,
            "docs.primary_print",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert_eq!(
            print_page.data["renderData"]["resources"][LINE_1]["warehouseId"],
            json!(WH_1)
        );
        assert_eq!(
            print_page.data["renderData"]["resources"][LINE_1]["itemVariantId"],
            json!(SKU_1)
        );
        assert_eq!(
            print_page.data["renderData"]["resources"][LINE_2]["warehouseId"],
            json!(WH_2)
        );
        assert_eq!(
            print_page.data["renderData"]["resources"][LINE_2]["itemVariantId"],
            json!(SKU_2)
        );
        // Verify docs.workbench.posted_snapshot serves safe resources without primary_print/SBP coupling.
        let snap_page = tax::query(
            conn,
            &ctx1,
            "docs.workbench.posted_snapshot",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert_eq!(snap_page.data["orgId"], json!(org1.as_str()));
        assert_eq!(snap_page.data["header"]["id"], json!(DOC_1));
        assert_eq!(snap_page.data["lines"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            snap_page.data["ext"]["resources"][LINE_1]["warehouseId"],
            json!(WH_1)
        );
        assert_eq!(
            snap_page.data["ext"]["resources"][LINE_1]["itemVariantId"],
            json!(SKU_1)
        );
        assert_eq!(
            snap_page.data["ext"]["resources"][LINE_2]["warehouseId"],
            json!(WH_2)
        );
        assert_eq!(
            snap_page.data["ext"]["resources"][LINE_2]["itemVariantId"],
            json!(SKU_2)
        );
        assert!(snap_page.data.get("renderData").is_none());
        assert!(snap_page.data["ext"].get("sbp").is_none());
        assert!(snap_page.data["ext"].get("payment").is_none());
        assert!(snap_page.data["ext"].get("signature").is_none());
        assert!(snap_page.data["ext"].get("original").is_none());
        let p_page = tax::query(
            conn,
            &ctx1,
            "studio.posting_preview.rsbu",
            &json!({"id": DOC_1}),
            NOW_MS,
        )?;
        assert_eq!(p_page.data["items"].as_array().map(Vec::len), Some(1));
        assert_eq!(p_page.data["items"][0]["amount"]["minor"], "34050");
        assert_eq!(p_page.data["items"][0]["amount"]["currency"], "RUB");
    }

    // --- Base 2 (separate DB): 2 units invoiced, 1 accepted => net 10000, tax 2000, gross 12000 ---
    let dir2 = tempfile::tempdir()?;
    let host2 = open_db(&dir2.path().join("k11_base2_tax.db"))?;
    let org2 = OrgId::generate();
    let tenant2 = TenantId::generate();
    let ctx2 = ctx_for(org2.clone(), tenant2.clone());
    {
        let tx = host2.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org2, &tenant2, &standard_policy_json(true))?;
        tx.commit()?;
    }
    run_cmd(
        &host2,
        &ctx2,
        "docs.create_primary",
        &partial_tax_create_payload(DOC_2),
        "k11-b2-create",
    )
    .await?;
    run_cmd(
        &host2,
        &ctx2,
        "docs.post_primary",
        &partial_tax_post_payload(DOC_2),
        "k11-b2-post",
    )
    .await?;
    {
        let tx = host2.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            state_tuple(conn, &org2, DOC_2)?,
            ("POSTED".into(), true, 1, 10_000, 2, 2)
        );
        let qty_micro: i64 = conn.query_row(
            "SELECT qty_micro FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2",
            [org2.as_str(), DOC_2],
            |r| r.get(0),
        )?;
        assert_eq!(qty_micro, 1_000_000, "unaccepted unit must be excluded");
        let rsbu_lines: Vec<String> = conn
            .prepare(
                "SELECT l.side||'|'||v.account_id||'|'||l.amount_minor||'|'||l.currency
                 FROM fin_journal_line l
                 JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
                 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
                 WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'
                 ORDER BY l.line_no",
            )?
            .query_map([org2.as_str(), DOC_2], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            rsbu_lines,
            vec![
                format!("debit|{ACC_STOCK}|10000|RUB"),
                format!("debit|{ACC_TAX}|2000|RUB"),
                format!("credit|{ACC_PAYABLE}|12000|RUB"),
            ]
        );
    }
    Ok(())
}

#[tokio::test]
async fn mandatory_profile_rejects_missing_tax_account_and_closed_or_non_postable_account() -> Res {
    let dir = tempfile::tempdir()?;
    let host = open_db(&dir.path().join("composition.db"))?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = ctx_for(org.clone(), tenant.clone());
    {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org, &tenant, &standard_policy_json(false))?;
        tx.commit()?;
    }
    run_cmd(
        &host,
        &ctx,
        "docs.create_primary",
        &partial_tax_create_payload(DOC_2),
        "comp-create",
    )
    .await?;

    // 1. Accepted VAT = 2000 but taxDebitAccountId omitted -> 422 missing_tax_account, DRAFT preserved.
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &partial_tax_post_payload(DOC_2),
        "comp-no-tax-acc",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.missing_tax_account")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            state_tuple(tx.conn()?, &org, DOC_2)?,
            ("DRAFT".into(), false, 0, 0, 0, 0)
        );
    }

    // 2. Closed tax account -> 422 posting_group_invalid_account, DRAFT preserved.
    set_org_settings(&host, &org, &standard_policy_json(true)).await?;
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE fin_account SET closed_on='2026-04-01' WHERE org_id=?1 AND id=?2",
            [org.as_str(), ACC_TAX],
        )?;
        tx.commit()?;
    }
    let err = run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &partial_tax_post_payload(DOC_2),
        "comp-closed-acc",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.ledger.posting_group_invalid_account")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            state_tuple(tx.conn()?, &org, DOC_2)?,
            ("DRAFT".into(), false, 0, 0, 0, 0)
        );
        // Reopen tax account -> posting succeeds with exact 10000 + 2000 = 12000.
        tx.conn()?.execute(
            "UPDATE fin_account SET closed_on=NULL WHERE org_id=?1 AND id=?2",
            [org.as_str(), ACC_TAX],
        )?;
        tx.commit()?;
    }
    run_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &partial_tax_post_payload(DOC_2),
        "comp-ok-after-reopen",
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            state_tuple(tx.conn()?, &org, DOC_2)?,
            ("POSTED".into(), true, 1, 10_000, 2, 2)
        );
    }
    Ok(())
}

async fn pg_exec(p: &PgPool, c: Option<&TenantCtx>, sql: String) -> Res {
    if let Some(c) = c {
        let sc = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
        let mut tx = begin_write_tx(p, &sc).await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
        tx.commit().await?;
    } else {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(p).await?;
    }
    Ok(())
}

async fn pg_dispatch(
    bus: &impl CommandBus,
    ctx: &TenantCtx,
    key: &str,
    idem: &str,
    payload: Value,
) -> Result<aifina_ports::CommandReceipt, ProblemDetails> {
    let mut c = ctx.clone();
    c.correlation_id = CommandReceiptId::generate();
    bus.dispatch(
        &c,
        CommandEnvelope {
            command_key: key.into(),
            idempotency_key: idem.into(),
            payload,
        },
    )
    .await
}

#[tokio::test]
async fn mandatory_profile_pg19_force_rls_k10_k11_and_replay_parity() -> Res {
    let start = || TestPg19::start("mandatory_posting_guard", "aifina", "aifina_test");
    let pg19 = PG19.get_or_init(start).as_ref().map_err(Clone::clone)?;
    let adm = PgPool::connect(&pg19.dsn("aifina", "postgres", "aifina_test")).await?;
    pg_exec(
        &adm,
        None,
        format!("{PG_INIT}\nALTER ROLE aifina_runtime PASSWORD 'app_pass';"),
    )
    .await?;
    metadata_database::apply_dp_ddl(&adm).await?;
    pg_mig(&adm).await?;

    let ctx = aifina_testkit::human_ctx("chief_accountant");
    let (oa, ta) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    metadata_database::seed_pg_org_and_accounts(&adm, ta, oa, 1, "ACTIVE", false).await?;
    pg_exec(
        &adm,
        Some(&ctx),
        format!(
            "INSERT INTO public.ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
             VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
             INSERT INTO public.ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
             VALUES('{oa}','{DIR_MAIN}',0,'Main','main',TRUE,'/') ON CONFLICT DO NOTHING;
             INSERT INTO public.inv_availability_slot VALUES
             ('{oa}','STOCK_SKU','{WH_1}','{SKU_1}',0,0),
             ('{oa}','STOCK_SKU','{WH_2}','{SKU_2}',0,0) ON CONFLICT DO NOTHING;
             {}",
            seed_accounts_sql(&ctx.org_id)
        ),
    )
    .await?;

    let app = PgPool::connect(&pg19.dsn("aifina", "aifina_runtime", "app_pass")).await?;
    let rtr = Arc::new(PlacementRouter::new_empty());
    rtr.register_pod_pools("aifina", app.clone(), app.clone());
    rtr.seed_l1_route(PodRoute {
        org_id: oa.into(),
        pod_id: "aifina".into(),
        db_name: "aifina".into(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: app.clone(),
        ro_pool: app.clone(),
    });
    let bus = seated_bus::SeatedBus::open(rtr, &ctx, true).await?;
    pg_dispatch(
        &bus,
        &ctx,
        "register.period.open",
        "pg-open-2026-04",
        json!({"date": "2026-04-01"}),
    )
    .await?;

    // K10 on PG 19: mandatory without rules -> 409 missing_posting_group, DRAFT, 0 movements/journal/seals.
    let no_rule = canonicalize_jcs_string(
        &json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": ["RSBU"]}}),
    )?;
    pg_exec(
        &adm,
        Some(&ctx),
        format!("UPDATE public.core_organization SET settings='{no_rule}'::jsonb WHERE id='{oa}';"),
    )
    .await?;
    pg_dispatch(
        &bus,
        &ctx,
        "docs.create_primary",
        "pg-k10-create",
        two_line_create_payload(DOC_1),
    )
    .await?;
    let err = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-k10-post",
        two_line_post_payload(DOC_1),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );

    let sc = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
    let mut rtx = begin_read_tx(&app, &sc).await?;
    let k10_state: String = sqlx::query_scalar(
        "SELECT (SELECT status FROM public.doc_header WHERE id=$1)||','||(SELECT COUNT(*) FROM public.accum_generic_movement WHERE recorder_doc_id=$1)||','||(SELECT COUNT(*) FROM public.fin_journal_entry WHERE document_id=$1)||','||(SELECT COUNT(*) FROM public.fin_entry_seal)"
    )
    .bind(DOC_1)
    .fetch_one(rtx.conn())
    .await?;
    rtx.commit().await?;
    assert_eq!(k10_state, "DRAFT,0,0,0");

    // K11 Base 1 on PG 19 + idempotent replay with same key.
    let rule_std = canonicalize_jcs_string(&standard_policy_json(true))?;
    pg_exec(
        &adm,
        Some(&ctx),
        format!(
            "UPDATE public.core_organization SET settings='{rule_std}'::jsonb WHERE id='{oa}';"
        ),
    )
    .await?;
    let first = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-k11-post-1",
        two_line_post_payload(DOC_1),
    )
    .await?;
    assert!(!first.idempotency_replayed);
    let replay = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-k11-post-1",
        two_line_post_payload(DOC_1),
    )
    .await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, first.cmd_receipt_id);

    // K11 Base 2 on PG 19 (partial accepted 1 of 2: 10000 + 2000 = 12000).
    pg_dispatch(
        &bus,
        &ctx,
        "docs.create_primary",
        "pg-k11-create-2",
        partial_tax_create_payload(DOC_2),
    )
    .await?;
    pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-k11-post-2",
        partial_tax_post_payload(DOC_2),
    )
    .await?;

    let mut rtx = begin_read_tx(&app, &sc).await?;
    let pg_summary: String = sqlx::query_scalar(
        "SELECT (SELECT status FROM public.doc_header WHERE id=$1)||','||(SELECT SUM(amount_minor) FROM public.accum_generic_movement WHERE recorder_doc_id=$1)||','||(SELECT COUNT(*) FROM public.fin_entry_seal s JOIN public.fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.document_id=$1)||'|'||(SELECT status FROM public.doc_header WHERE id=$2)||','||(SELECT SUM(amount_minor) FROM public.accum_generic_movement WHERE recorder_doc_id=$2)||','||(SELECT COUNT(*) FROM public.fin_entry_seal s JOIN public.fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.document_id=$2)"
    )
    .bind(DOC_1)
    .bind(DOC_2)
    .fetch_one(rtx.conn())
    .await?;
    rtx.commit().await?;
    assert_eq!(pg_summary, "POSTED,34050,2|POSTED,10000,2");
    Ok(())
}

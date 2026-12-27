//! Dual-DB (SQLite 3.54+ STRICT & PG 19 FORCE RLS) atomic posting and receipt regression suite:
//! client amount rejection, revision conflict, mid-transaction abort rollback, K10/K11 turnovers
//! (34050/34050 and 10000+2000=12000 without demo-17), idempotent replay, and resource conflicts.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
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
use aifina_testkit::TestPg19;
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

const DOC_FULL: &str = "doc_00000000000000000000000061";
const DOC_PARTIAL: &str = "doc_00000000000000000000000062";
const LINE_1: &str = "lin_00000000000000000000000061";
const LINE_2: &str = "lin_00000000000000000000000062";
const LINE_PARTIAL: &str = "lin_00000000000000000000000063";
const DIR_MAIN: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const ACC_STOCK: &str = "acc_01J00000000000000000000041";
const ACC_TAX: &str = "acc_01J00000000000000000000019";
const ACC_PAYABLE: &str = "acc_01J00000000000000000000060";
const ACV_STOCK: &str = "acv_01J00000000000000000000041";
const ACV_TAX: &str = "acv_01J00000000000000000000019";
const ACV_PAYABLE: &str = "acv_01J00000000000000000000060";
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

fn open_sqlite(path: &std::path::Path) -> Res<SqliteLifecycleHost> {
    let key = Zeroizing::new([0x66u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn accounts_sql(org: &OrgId) -> String {
    format!(
        "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{org}','{ACC_STOCK}',1000,'STK','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_TAX}',1000,'TAX','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_PAYABLE}',1000,'PAY','SHARED','active_passive','RUB','2026-01-01');
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{org}','{ACV_STOCK}',1000,'{ACC_STOCK}','STK','balance','active',TRUE,'{{\"en\":\"Stock\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_TAX}',1000,'{ACC_TAX}','TAX','balance','active',TRUE,'{{\"en\":\"Input Tax\"}}','/','2026-01-01',1000),
         ('{org}','{ACV_PAYABLE}',1000,'{ACC_PAYABLE}','PAY','balance','active_passive',TRUE,'{{\"en\":\"Payable\"}}','/','2026-01-01',1000);"
    )
}

fn seed_sqlite(conn: &Connection, org: &OrgId, tenant: &TenantId, settings: &Value) -> Res {
    let settings_jcs = canonicalize_jcs_string(settings)?;
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'AtomicOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3)",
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
        accounts_sql(org)
    ))?;
    Ok(())
}

fn two_line_create(doc_id: &str) -> Value {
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
            "sellerTitle": {"number": "AT-340"},
            "resources": {
                (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
                (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
            }
        }
    })
}

fn two_line_post(doc_id: &str, rev: i64) -> Value {
    json!({
        "docId": doc_id,
        "expectedDraftRevision": rev,
        "resources": {
            (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
            (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
        }
    })
}

fn partial_tax_create(doc_id: &str) -> Value {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let inv = json!({"net": money(20_000), "vat": money(4_000), "gross": money(24_000)});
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
                "totals": inv
            },
            "lines": [{
                "id": LINE_PARTIAL,
                "qty_scaled_11": "200000000000",
                "price_scaled_11": "10000000000000",
                "accepted_qty_scaled_11": "100000000000",
                "vat_rate": {"num": 20, "den": 100},
                "rounding": "HALF_UP",
                "totals": inv,
                "traces": []
            }],
            "advance_invoices": []
        },
        "renderData": {
            "sellerTitle": {"number": "AT-120"},
            "resources": {
                (LINE_PARTIAL): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
            }
        }
    })
}

fn partial_tax_post(doc_id: &str) -> Value {
    json!({
        "docId": doc_id,
        "expectedDraftRevision": 1,
        "resources": {
            (LINE_PARTIAL): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
        }
    })
}

fn standard_policy(with_tax: bool) -> Value {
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

fn sqlite_snapshot(
    conn: &Connection,
    org: &OrgId,
    doc_id: &str,
) -> Res<(String, bool, i64, i64, i64, i64, i64)> {
    Ok(conn.query_row(
        "SELECT
            (SELECT status FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT number IS NOT NULL FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT COUNT(*) FROM sys_doc_sequence),
            (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COALESCE(SUM(amount_minor), 0) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND document_id=?2),
            (SELECT COUNT(*) FROM fin_entry_seal s JOIN fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.org_id=?1 AND e.document_id=?2)",
        [org.as_str(), doc_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
    )?)
}

async fn run_sqlite_cmd(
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

#[tokio::test]
async fn sqlite_atomic_posting_k10_k11_client_amount_rejection_and_mid_tx_rollback() -> Res {
    let dir = tempfile::tempdir()?;
    let host = open_sqlite(&dir.path().join("atomic_k10_k11.db"))?;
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
            &json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": ["RSBU", "MGMT"]}}),
        )?;
        tx.commit()?;
    }
    run_sqlite_cmd(
        &host,
        &ctx,
        "docs.create_primary",
        &two_line_create(DOC_FULL),
        "at-create-1",
    )
    .await?;

    // 1. Reject client-supplied amount field (no client totals allowed on post).
    let mut with_amount = two_line_post(DOC_FULL, 1);
    with_amount["amount"] = json!({"minor": "34050", "currency": "RUB"});
    let err = run_sqlite_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &with_amount,
        "at-client-amount",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );

    // 2. Reject stale or negative expectedDraftRevision.
    for bad_rev in [0, 2, -1] {
        let err = run_sqlite_cmd(
            &host,
            &ctx,
            "docs.post_primary",
            &two_line_post(DOC_FULL, bad_rev),
            &format!("at-bad-rev-{bad_rev}"),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.ledger.draft_revision_conflict")
        );
    }

    // 3. K10: mandatory book without rules -> 409 missing_posting_group, 0 side effects.
    let err = run_sqlite_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post(DOC_FULL, 1),
        "at-k10-no-rule",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            sqlite_snapshot(tx.conn()?, &org, DOC_FULL)?,
            ("DRAFT".into(), false, 0, 0, 0, 0, 0)
        );
    }

    // 4. Enable standard rules, then abort AFTER movement + seal BEFORE COMMIT -> full rollback.
    let std_jcs = canonicalize_jcs_string(&standard_policy(false))?;
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE core_organization SET settings=?1 WHERE id=?2",
            [std_jcs.as_str(), org.as_str()],
        )?;
        tx.commit()?;
    }
    {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            "CREATE TEMP TRIGGER abort_after_seal AFTER UPDATE OF status ON doc_header
             WHEN NEW.status='POSTED'
             BEGIN SELECT RAISE(ABORT, 'abort_after_movement_and_seal'); END;",
        )?;
        let err = tax::command(
            tx.conn()?,
            &ctx,
            "docs.post_primary",
            &two_line_post(DOC_FULL, 1),
            "at-k10-abort-mid-tx",
            NOW_MS,
        )
        .unwrap_err();
        assert_eq!(err.status, 500);
        drop(tx);
    }
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(
            sqlite_snapshot(tx.conn()?, &org, DOC_FULL)?,
            ("DRAFT".into(), false, 0, 0, 0, 0, 0)
        );
    }

    // 5. K11 Base 1: standard rules post atomically -> 34050/34050, 2 units, 1 number.
    run_sqlite_cmd(
        &host,
        &ctx,
        "docs.post_primary",
        &two_line_post(DOC_FULL, 1),
        "at-k11-post-1",
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            sqlite_snapshot(conn, &org, DOC_FULL)?,
            ("POSTED".into(), true, 1, 2, 34_050, 2, 2)
        );
        let turnovers: (i64, i64) = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE 0 END),0),
                COALESCE(SUM(CASE WHEN l.side='credit' THEN l.amount_minor ELSE 0 END),0)
             FROM fin_journal_line l
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'",
            [org.as_str(), DOC_FULL],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(turnovers, (34_050, 34_050));
    }

    // 6. K11 Base 2 (separate DB): 2 units invoiced, 1 accepted => 10000 stock + 2000 tax = 12000 payable.
    let dir2 = tempfile::tempdir()?;
    let host2 = open_sqlite(&dir2.path().join("atomic_k11_partial.db"))?;
    let org2 = OrgId::generate();
    let tenant2 = TenantId::generate();
    let ctx2 = ctx_for(org2.clone(), tenant2.clone());
    {
        let tx = host2.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        seed_sqlite(tx.conn()?, &org2, &tenant2, &standard_policy(true))?;
        tx.commit()?;
    }
    run_sqlite_cmd(
        &host2,
        &ctx2,
        "docs.create_primary",
        &partial_tax_create(DOC_PARTIAL),
        "at-k11-create-2",
    )
    .await?;
    run_sqlite_cmd(
        &host2,
        &ctx2,
        "docs.post_primary",
        &partial_tax_post(DOC_PARTIAL),
        "at-k11-post-2",
    )
    .await?;
    {
        let tx = host2.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(
            sqlite_snapshot(conn, &org2, DOC_PARTIAL)?,
            ("POSTED".into(), true, 1, 1, 10_000, 2, 2)
        );
        let qty_micro: i64 = conn.query_row(
            "SELECT qty_micro FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2",
            [org2.as_str(), DOC_PARTIAL],
            |r| r.get(0),
        )?;
        assert_eq!(qty_micro, 1_000_000);
        let rsbu_lines: Vec<String> = conn
            .prepare(
                "SELECT l.side||'|'||v.account_id||'|'||l.amount_minor
                 FROM fin_journal_line l
                 JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
                 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
                 WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'
                 ORDER BY l.line_no",
            )?
            .query_map([org2.as_str(), DOC_PARTIAL], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            rsbu_lines,
            vec![
                format!("debit|{ACC_STOCK}|10000"),
                format!("debit|{ACC_TAX}|2000"),
                format!("credit|{ACC_PAYABLE}|12000"),
            ]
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
async fn pg19_atomic_posting_k9_k10_k11_replay_resource_conflict_and_rls() -> Res {
    let start = || TestPg19::start("atomic_posting_receipt", "aifina", "aifina_test");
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
    let peer = aifina_testkit::human_ctx("chief_accountant");
    let (oa, ta) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    metadata_database::seed_pg_org_and_accounts(&adm, ta, oa, 1, "ACTIVE", false).await?;
    metadata_database::seed_pg_org_and_accounts(
        &adm,
        peer.tenant_id.as_str(),
        peer.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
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
            accounts_sql(&ctx.org_id)
        ),
    )
    .await?;

    let app = PgPool::connect(&pg19.dsn("aifina", "aifina_runtime", "app_pass")).await?;
    let rtr = Arc::new(PlacementRouter::new_empty());
    rtr.register_pod_pools("aifina", app.clone(), app.clone());
    for org in [oa, peer.org_id.as_str()] {
        rtr.seed_l1_route(PodRoute {
            org_id: org.into(),
            pod_id: "aifina".into(),
            db_name: "aifina".into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: app.clone(),
            ro_pool: app.clone(),
        });
    }
    let bus = seated_bus::SeatedBus::open(rtr, &ctx, true).await?;
    pg_dispatch(
        &bus,
        &ctx,
        "register.period.open",
        "pg-at-open-2026-04",
        json!({"date": "2026-04-01"}),
    )
    .await?;

    // K10 on PG 19: mandatory without rules -> 409 missing_posting_group, DRAFT, 0 effects.
    let no_rule = canonicalize_jcs_string(
        &json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": ["RSBU", "MGMT"]}}),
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
        "pg-at-create-1",
        two_line_create(DOC_FULL),
    )
    .await?;

    // Client-supplied amount rejected on PG 19 as well.
    let mut bad_amount = two_line_post(DOC_FULL, 1);
    bad_amount["amount"] = json!({"minor": "34050", "currency": "RUB"});
    let err = pg_dispatch(&bus, &ctx, "docs.post_primary", "pg-at-bad-amt", bad_amount)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );

    let err = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-at-k10-no-rule",
        two_line_post(DOC_FULL, 1),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );

    // K9 + K11 Base 1 on PG 19: standard rules -> 34050/34050, idempotent replay, resource conflict.
    let std_rule = canonicalize_jcs_string(&standard_policy(true))?;
    pg_exec(
        &adm,
        Some(&ctx),
        format!(
            "UPDATE public.core_organization SET settings='{std_rule}'::jsonb WHERE id='{oa}';"
        ),
    )
    .await?;
    let first = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-at-post-1",
        two_line_post(DOC_FULL, 1),
    )
    .await?;
    assert!(!first.idempotency_replayed);
    let replay = pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-at-post-1",
        two_line_post(DOC_FULL, 1),
    )
    .await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, first.cmd_receipt_id);

    // Resource map conflict with the same idempotency key must be rejected without mutating state.
    let swapped = json!({
        "docId": DOC_FULL,
        "expectedDraftRevision": 1,
        "resources": {
            (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2},
            (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
        }
    });
    let conflict = pg_dispatch(&bus, &ctx, "docs.post_primary", "pg-at-post-1", swapped)
        .await
        .unwrap_err();
    assert!(matches!(conflict.status, 409 | 422));

    // K11 Base 2 on PG 19: 1 of 2 accepted => 10000 stock + 2000 tax = 12000 payable.
    pg_dispatch(
        &bus,
        &ctx,
        "docs.create_primary",
        "pg-at-create-2",
        partial_tax_create(DOC_PARTIAL),
    )
    .await?;
    pg_dispatch(
        &bus,
        &ctx,
        "docs.post_primary",
        "pg-at-post-2",
        partial_tax_post(DOC_PARTIAL),
    )
    .await?;

    let sc = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
    let mut rtx = begin_read_tx(&app, &sc).await?;
    let summary: String = sqlx::query_scalar(
        "SELECT
            (SELECT status FROM public.doc_header WHERE id=$1)||','||
            (SELECT COALESCE(SUM(amount_minor),0) FROM public.accum_generic_movement WHERE recorder_doc_id=$1)||','||
            (SELECT COALESCE(SUM(qty_micro),0) FROM public.accum_generic_movement WHERE recorder_doc_id=$1)||','||
            (SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE 0 END),0)
             FROM public.fin_journal_line l JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.document_id=$1 AND e.book_code='RSBU')||','||
            (SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.amount_minor ELSE 0 END),0)
             FROM public.fin_journal_line l JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.document_id=$1 AND e.book_code='RSBU')||'|'||
            (SELECT COALESCE(SUM(amount_minor),0) FROM public.accum_generic_movement WHERE recorder_doc_id=$2)||','||
            (SELECT COALESCE(SUM(qty_micro),0) FROM public.accum_generic_movement WHERE recorder_doc_id=$2)||','||
            (SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.amount_minor ELSE 0 END),0)
             FROM public.fin_journal_line l JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.document_id=$2 AND e.book_code='RSBU')"
    )
    .bind(DOC_FULL)
    .bind(DOC_PARTIAL)
    .fetch_one(rtx.conn())
    .await?;
    rtx.commit().await?;
    assert_eq!(
        summary,
        "POSTED,34050,2000000,34050,34050|10000,1000000,12000"
    );

    // Cross-org FORCE RLS isolation: peer sees 0 rows across document, movements, and journal.
    let peer_sc = TenantPrologueCtx::from_verified_tenant_ctx(&peer, 1, false)?;
    let mut ptx = begin_read_tx(&app, &peer_sc).await?;
    let peer_visible: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM public.doc_header) + (SELECT COUNT(*) FROM public.accum_generic_movement) + (SELECT COUNT(*) FROM public.fin_journal_entry) + (SELECT COUNT(*) FROM public.fin_entry_seal)"
    )
    .fetch_one(ptx.conn())
    .await?;
    ptx.commit().await?;
    assert_eq!(peer_visible, 0);
    Ok(())
}

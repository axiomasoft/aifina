use super::*;
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_config_payroll::{
    adapters::PayrollHandler,
    application::hr::{HireEmploymentReceipt, HrVaultKeys},
};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use serde_json::json;

pub(crate) type Error = Box<dyn std::error::Error>;
const DIRECTION: &str = "dir_00000000000000000000000001";

pub(crate) async fn fixture() -> Result<(tempfile::TempDir, SqliteLifecycleHost, TenantCtx), Error>
{
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir_all(&db_dir)?;
    let host = SqliteLifecycleHost::open(
        db_dir.join("payroll.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 0,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: DIRECTION.into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    crate::apply_month_close_migration(db)?;
    db.execute_batch(aifina_org::SQLITE_STRICT_PII_VAULT_DDL)?;
    let jur = PrefixedUlid::generate("jur")?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company',?3,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}')", (ctx.org_id.as_str(), ctx.tenant_id.as_str(), jur.as_str()))?;
    db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
        VALUES(?1,?2,1,'Main','main',1,'/')", (ctx.org_id.as_str(),DIRECTION))?;
    db.execute("INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
        VALUES(?1,?2,1,'org.time_zone',?3,'json',1,1)", (PrefixedUlid::generate("set")?.as_str(),ctx.org_id.as_str(),r#"{"iana":"Asia/Yekaterinburg"}"#))?;
    for (jurisdiction, date, kind) in [
        (jur.clone(), "2026-03-07", "SHORTENED"),
        (PrefixedUlid::generate("jur")?, "2026-03-07", "HOLIDAY"),
        (PrefixedUlid::generate("jur")?, "2026-03-08", "WORKING"),
    ] {
        db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)",
            (PrefixedUlid::generate("cal")?.as_str(),jurisdiction.as_str(),date,kind,PrefixedUlid::generate("src")?.as_str()))?;
    }
    tx.commit()?;
    Ok((dir, host, ctx))
}

pub(crate) fn repo<'a>(conn: &'a Connection, ctx: &'a TenantCtx) -> impl DynSyncPayrollRepo + 'a {
    SqlitePayrollRepo {
        conn,
        ctx,
        req_hash: String::new(),
        idempotency: "register",
        group_seq: 0,
        keyring: None,
        hire_pii: None,
    }
}

fn command(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: Value,
) -> Result<String, ProblemDetails> {
    let handler = PayrollHandler::for_local_core(HrVaultKeys::derive_from_host_secret(&[7; 32]));
    let kr_dir = tempfile::tempdir().map_err(db_err)?;
    let kr = crate::three_slot_keystore::FileExternalRetentionKeyring::open_outside_db_dir(
        kr_dir.path().join("kr.json"),
        &kr_dir.path().join("db"),
    )
    .map_err(db_err)?;
    dispatch_with_keyring(
        Some(&handler),
        db,
        ctx,
        key,
        &payload,
        ctx.correlation_id.as_str(),
        42,
        Some(&kr),
    )?
    .ok_or_else(|| db_err("missing payroll receipt"))
}

pub(crate) fn hire(
    db: &Connection,
    ctx: &TenantCtx,
    order_date: &str,
) -> Result<HireEmploymentReceipt, ProblemDetails> {
    let result = command(
        db,
        ctx,
        "hr.order.hire",
        json!({
            "signedEventId": "signed-hire", "signedOrderDate":order_date, "hiredOn":"2026-03-10",
            "directionId":DIRECTION, "snilsRaw":"11223344595", "fullNamePii":"Employee",
            "employmentKind":"GPH_SERVICE","gphTraumaInsured":true
        }),
    )?;
    serde_json::from_str(&result).map_err(db_err)
}

#[tokio::test]
async fn signed_hire_queues_once() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let failure = hire(tx.conn()?, &ctx, "2026-03-07").expect_err("missing local calendar");
    assert_eq!(
        (failure.status, failure.code.as_str()),
        (422, "aifina.hr.calendar_incomplete")
    );
    assert!(failure.hint.is_some());
    drop(tx);

    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let rows = |table: &str| {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
    };
    assert_eq!((rows("hr_employment")?, rows("hr_efs1_outbox")?), (0, 0));
    let receipt = hire(db, &ctx, "2026-03-06")?;
    tx.commit()?;

    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let count: i64 = db.query_row("SELECT count(*) FROM hr_employment e JOIN hr_efs1_outbox f
        ON e.org_id=f.org_id AND e.id=f.employment_id
        WHERE e.org_id=?1 AND e.id=?2 AND f.id=?3 AND f.status='QUEUED' AND f.signed_event_id='signed-hire'
        AND f.event_date=e.hired_on AND f.event_code='GPH_START' AND f.gph_trauma_insured=1 AND f.statutory_deadline_ts=1772909999000",
        (ctx.org_id.as_str(),receipt.employment_id.as_str(),receipt.efs1_outbox_id.as_str()),|r|r.get(0))?;
    assert_eq!(count, 1);
    let err = db.execute("INSERT INTO hr_efs1_outbox
        (id,org_id,employment_id,signed_event_id,event_code,event_date,statutory_deadline_ts,status,created_at)
        SELECT ?1,org_id,employment_id,signed_event_id,event_code,event_date,statutory_deadline_ts,status,created_at
        FROM hr_efs1_outbox WHERE id=?2", (PrefixedUlid::generate("efs")?.as_str(), receipt.efs1_outbox_id.as_str())).expect_err("unique signed event");
    assert!(err.to_string().contains("UNIQUE constraint failed"));
    ctx.correlation_id = CommandReceiptId::generate();
    command(
        db,
        &ctx,
        "hr.order.terminate",
        json!({"employmentId":receipt.employment_id,"signedEventId":"signed-end",
        "signedOrderDate":"2026-03-06","terminatedOn":"2026-03-11"}),
    )?;
    assert!(db.query_row(
        "SELECT gph_trauma_insured FROM hr_efs1_outbox WHERE org_id=?1 AND event_code='GPH_END'",
        [ctx.org_id.as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    tx.commit()?;
    Ok(())
}

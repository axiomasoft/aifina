use super::store::{
    adapters::payroll::{delivery_claim::Admission, dispatch},
    licensing::{SqliteEntitlementStore, SqliteLicensingConfig, apply_sqlite_licensing_migrations},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_config_payroll::{adapters::PayrollHandler, application::hr::HrVaultKeys};
use aifina_core::{ActorKind, PrefixedUlid, TenantCtx, jcs_sha256_hex};
use aifina_testkit::license::{signed_license, test_signing_key};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
type Error = Box<dyn std::error::Error>;
pub(super) const NOW: i64 = 1_800_000_000;
pub(super) struct Fixture {
    pub _dir: tempfile::TempDir,
    pub host: SqliteLifecycleHost,
    pub ctx: TenantCtx,
    blind: String,
}
fn activate(db: &Connection, ctx: &TenantCtx) -> Result<(), Error> {
    apply_sqlite_licensing_migrations(db)?;
    let key = test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
    let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&signed_license(&key)?)?;
    store
        .activate_axlic_on_conn(db, ctx, &signed["envelope"].to_string(), NOW)
        .map_err(|e| format!("{e:?}"))?;
    let org = ctx.org_id.as_str();
    store
        .enforce_command_on_conn(db, org, "payroll.tranche.post", &Value::Null, NOW)
        .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

impl Fixture {
    pub(super) async fn open() -> Result<Self, Error> {
        let dir = tempfile::tempdir()?;
        let db_dir = dir.path().join("db");
        std::fs::create_dir(&db_dir)?;
        let path = db_dir.join("payroll.db");
        let host = SqliteLifecycleHost::open(
            path,
            &[7; 32].into(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        let ctx = TenantCtx {
            tenant_id: aifina_core::TenantId::generate(),
            org_id: aifina_core::OrgId::generate(),
            actor_id: aifina_core::ActorId::generate(),
            session_id: aifina_core::SessionId::generate(),
            actor_kind: ActorKind::Human,
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: PrefixedUlid::generate("dir")?.to_string(),
            read_sensitive: true,
            policy_epoch: 1,
            staff_epoch: 0,
            correlation_id: aifina_core::CommandReceiptId::generate(),
        };
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
        }
        super::store::apply_month_close_migration(db)?;
        db.execute_batch(include_str!("../../../../sql/sys_outbox.sql"))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings,tenant_account_id)
        VALUES(?1,1,'Company',?2,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}',?3)",(ctx.org_id.as_str(),PrefixedUlid::generate("jur")?.as_str(),ctx.tenant_id.as_str()))?;
        db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
        VALUES(?1,?2,1,'Main','main',1,'/')",(ctx.org_id.as_str(),&ctx.visible_direction_ids))?;
        activate(db, &ctx)?;
        for date in 12..=17 {
            let kind = if matches!(date, 13 | 14) {
                "WEEKEND"
            } else {
                "WORKING"
            };
            db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            SELECT ?1,country_jurisdiction_id,1,'2026-01-01',1,?2,?3,2026,?4 FROM core_organization WHERE id=?5",
            params![PrefixedUlid::generate("cal")?.as_str(),format!("2026-06-{date}"),kind,PrefixedUlid::generate("src")?.as_str(),ctx.org_id.as_str()])?;
        }

        let p = json!({"signedEventId":"signed-hire","signedOrderDate":"2026-06-11","hiredOn":"2026-06-12",
        "directionId":ctx.visible_direction_ids,"snilsRaw":"11223344595","fullNamePii":"Employee","employmentKind":"GPH_SERVICE","gphTraumaInsured":true});
        let hire = command(db, &ctx, "hr.order.hire", &p)?;
        let blind = db.query_row(
            "SELECT snils_blind_idx FROM hr_person WHERE id=?1",
            [hire["personId"].as_str()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(Self {
            _dir: dir,
            host,
            ctx,
            blind,
        })
    }
    pub(super) fn event(&self, kind: &str, code: &str) -> Value {
        json!({"event":kind,"messageType":code,"snilsHmacSha256Hex":self.blind,"messageId":code,"externalCaseId":"certificate-1",
    "receivedOn":"2026-06-12","custodyRef":"vault://certificate","absentFrom":"2026-06-11","absentThrough":"2026-06-18"})
    }
    pub(super) async fn inbox(&self, p: &Value) -> Result<Value, Error> {
        let auth = Admission::Gateway(jcs_sha256_hex(p)?);
        self.apply("payroll.benefit.event", p, auth).await
    }
    pub(super) async fn apply(
        &self,
        key: &str,
        p: &Value,
        auth: Admission,
    ) -> Result<Value, Error> {
        let tx = self.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let receipt = auth
            .run(self.ctx.clone(), async { command(db, &self.ctx, key, p) })
            .await?;
        tx.commit()?;
        Ok(receipt)
    }
}
fn command(db: &Connection, ctx: &TenantCtx, key: &str, p: &Value) -> Result<Value, Error> {
    let handler = PayrollHandler::for_local_core(HrVaultKeys::derive_from_host_secret(&[7; 32]));
    let raw = dispatch(Some(&handler), db, ctx, key, p, "message", NOW * 1000)?
        .ok_or("missing receipt")?;
    Ok(serde_json::from_str(&raw)?)
}
#[tokio::test]
async fn inbound_request_has_one_deadline() -> Result<(), Error> {
    let f = Fixture::open().await?;
    let request = f.event("request", "10010");
    f.inbox(&f.event("certificate.open", "10910")).await?;
    let receipt = f.inbox(&request).await?;
    f.inbox(&f.event("prefill", "32210")).await?;
    assert_eq!(f.inbox(&request).await?, receipt);
    let mut altered = request.clone();
    altered["receivedOn"] = json!("2026-06-15");
    let err = f.inbox(&altered).await.unwrap_err();
    assert_eq!(err.downcast::<aifina_core::ProblemDetails>()?.status, 409);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (phase, deadline, revision): (String, String, i64) = db.query_row(
        "SELECT status,deadline,revision FROM pay_sedo_eln_case WHERE org_id=?1",
        [f.ctx.org_id.as_str()],
        |r| r.try_into(),
    )?;
    assert_eq!(
        (phase.as_str(), deadline.as_str(), revision),
        ("Requested", "2026-06-17", 3)
    );
    let counts:(i64,i64,i64,i64)=db.query_row("SELECT (SELECT COUNT(*) FROM sys_outbox WHERE topic='payroll.absence.booked' AND payload_jcs->>'from'='2026-06-11'),
        (SELECT COUNT(*) FROM sys_outbox WHERE topic='payroll.benefit.deadline' AND payload_jcs->>'deadline'='2026-06-17'),
        (SELECT COUNT(*) FROM pay_sedo_message_log),(SELECT COUNT(*) FROM pay_calc_register)",[],|r|r.try_into())?;
    assert_eq!(counts, (1, 1, 3, 0));
    let digest: String = db.query_row(
        "SELECT digest FROM pay_sedo_message_log WHERE external_message_id='10010'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(digest, jcs_sha256_hex(&request)?);
    Ok(())
}

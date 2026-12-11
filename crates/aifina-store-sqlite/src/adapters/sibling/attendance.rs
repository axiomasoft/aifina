//! Shared atomic attendance writer. Only signed seam dispatch constructs a bound command.
use super::attendance_sql;
use crate::adapters::{settlement::SqliteSettlementRepository, tax::transaction::Transaction};
use aifina_bridges::sibling::{
    attendance::{AttendanceEnvelope, Mode, Payload, Revision},
    deal::invalid,
    denied,
};
use aifina_core::{
    ActorKind, BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    domain::temporal::TemporalSlice,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_pack_ru_connector::payroll_attendance::{
    self, AttendanceTransaction, PayrollAccount, PayrollResult,
};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use aifina_tax::ports::{DualDbSqlTx, TaxStorePort};
use futures_util::FutureExt;
use serde_json::{Value, json};

pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;
macro_rules! bind { ($($v:expr),* $(,)?)=>{vec![$(aifina_tax::ports::Param::from($v)),*]} }
pub(super) use bind;
pub(super) fn new_id() -> Result<String> {
    Ok(PrefixedUlid::generate("ext").map_err(invalid)?.to_string())
}
/// Internal command names also select the exact required capability.
pub const SUMMARY: &str = "payroll.attendance.summary";
/// Personal attendance command, gated by the verified payroll configuration slot.
pub const RAW: &str = "payroll.attendance.timesheet";
/// Missing commercial configuration.
pub fn missing_slot() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.lic.slot_payroll_zup_required",
        "Payroll configuration is required",
    )
    .with_status(402)
    .with_hint("Activate conf:payroll_zup for this organization.")
}
/// Evidence derived from the signed body before downstream middleware processes it.
#[derive(Clone)]
pub struct Admission {
    pub(crate) external_system: String,
    pub(crate) ctx: TenantCtx,
    pub(crate) key: &'static str,
    pub(crate) digest: String,
}
impl Admission {
    /// Immutable command selected by the signed mode.
    pub fn key(&self) -> &'static str {
        self.key
    }
    /// Bind the complete validated wire identity, verified principal and declared mode.
    pub fn signed(ctx: &TenantCtx, external_system: &str, body: &[u8]) -> Result<Self> {
        let envelope = AttendanceEnvelope::parse(body)?;
        let value: Value = serde_json::from_slice(body).map_err(invalid)?;
        let mode: Mode = serde_json::from_value(value["mode"].clone()).map_err(invalid)?;
        let key = match mode {
            Mode::SummaryGlPostings => SUMMARY,
            Mode::RawTimesheetT13 => RAW,
        };
        Ok(Self {
            external_system: aifina_org::ExternalSystemCode::parse(external_system)
                .map_err(invalid)?
                .as_str()
                .to_owned(),
            ctx: ctx.clone(),
            digest: envelope.digest().into(),
            key,
        })
    }
}
/// Apply using the same settlement adapter as journal commands. Caller commits only on success.
pub async fn write(
    repo: &mut impl AttendanceTransaction,
    admit: &Admission,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<CommandReceipt> {
    super::with_system(
        admit.external_system.as_str().into(),
        write_admitted(repo, admit, cmd, now),
    )
    .await
}
async fn write_admitted(
    repo: &mut impl AttendanceTransaction,
    admit: &Admission,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<CommandReceipt> {
    let ctx = repo.tenant_ctx().clone();
    let org = ctx.org_id.as_str();
    let raw = aifina_core::canonicalize_jcs_bytes(&cmd.payload).map_err(invalid)?;
    let env = AttendanceEnvelope::parse(&raw)?;
    if ctx != admit.ctx
        || ctx.actor_kind != ActorKind::Service
        || cmd.command_key != admit.key
        || env.digest() != admit.digest
    {
        return Err(denied());
    }
    let uuid = env.batch_id().to_string();
    let mode = cmd.payload["mode"]
        .as_str()
        .ok_or_else(|| invalid("missing mode"))?;
    let month = cmd.payload["periodMonth"].as_str().unwrap_or_default();
    let scope = cmd.payload["halfMonthScope"].as_str().unwrap_or_default();
    let key = cmd.idempotency_key.as_str();
    let mut db = repo.data();
    let owner=db.rows("SELECT id FROM core_organization WHERE id=$1 AND tenant_account_id=$2 AND deleted_at IS NULL AND write_fence_state='ACTIVE'",bind![org,ctx.tenant_id.as_str()]).await?;
    if owner.len() != 1 {
        return Err(denied());
    }
    db.lock(org, &format!("attendance.batch.{uuid}")).await?;
    db.lock(org, &format!("attendance.scope.{month}.{scope}"))
        .await?;
    let known=db.rows("SELECT digest_sha256_hex FROM seam_attendance_inbox WHERE org_id=$1 AND external_batch_uuid=$2",bind![org,uuid.as_str()]).await?;
    let revision = env.identify(known.first().map(|r| (r["digest_sha256_hex"].as_str(), ())))?;
    db.lock(org, &format!("attendance.receipt.{key}")).await?;
    let key_rows=db.rows("SELECT command_type,payload_sha256 FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2",bind![org,key]).await?;
    if key_rows
        .first()
        .is_some_and(|r| r["command_type"] != admit.key || r["payload_sha256"] != admit.digest)
    {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.fingerprint_mismatch",
            "Idempotency key already bound",
        )
        .with_status(409));
    }
    let Revision::Unseen(batch) = revision else {
        let rows=db.rows("SELECT result_json FROM cmd_receipt WHERE org_id=$1 AND command_type=$2 AND payload_sha256=$3 AND status='COMPLETED'",bind![org,admit.key,admit.digest.as_str()]).await?;
        let row = rows
            .first()
            .ok_or_else(|| invalid("missing attendance receipt"))?;
        let mut receipt: CommandReceipt =
            serde_json::from_str(&row["result_json"]).map_err(invalid)?;
        receipt.idempotency_replayed = true;
        return Ok(receipt);
    };
    let latest=db.rows("SELECT i.id,CAST(i.revision_no AS TEXT) AS revision,i.mode,i.posting_entry_id,i.obligation_id,r.result_json FROM seam_attendance_inbox i JOIN cmd_receipt r ON r.org_id=i.org_id AND r.payload_sha256=i.digest_sha256_hex AND r.command_type IN ('payroll.attendance.timesheet','payroll.attendance.summary') WHERE i.org_id=$1 AND i.period_month=$2 AND i.half_month_scope=$3 ORDER BY i.revision_no DESC LIMIT 1",bind![org,month,scope]).await?;
    let previous = latest.first();
    batch.check_revision(
        previous
            .map(|r| {
                Ok((
                    r["revision"].parse().map_err(invalid)?,
                    serde_json::from_value(json!(r["mode"])).map_err(invalid)?,
                ))
            })
            .transpose()?,
    )?;
    crate::adapters::finbridge::lock_close(&mut db, org).await?;
    drop(db);
    let mut closed = false;
    let posting = match &batch.payload {
        Payload::Summary(_) => {
            let prior = previous
                .map(|r| {
                    Ok(PayrollResult {
                        posting_entry_id: r["posting_entry_id"].parse().map_err(invalid)?,
                        obligation_id: r
                            .get("obligation_id")
                            .map(|id| PrefixedUlid::parse(id))
                            .transpose()
                            .map_err(invalid)?,
                    })
                })
                .transpose()?;
            Some(payroll_attendance::apply(repo, &batch, prior.as_ref(), now).await?)
        }
        Payload::Timesheet(_) => {
            for book in [BookScope::Rsbu, BookScope::Mgmt] {
                closed |= !repo
                    .load_period_lock(book, month)
                    .await?
                    .is_open_for_rewind();
            }
            None
        }
    };
    let status = if closed { "QUEUED_RETRO" } else { "APPLIED" };
    let inbox = new_id()?;
    let mut db = repo.data();
    db.execute("INSERT INTO ext_identity_link(org_id,id,external_system,entity_kind,external_id,internal_id,created_at,valid_from) VALUES($1,$2,$6,'attendance_batch',$3,$4,$5,$5)",bind![org,new_id()?,uuid.as_str(),inbox.as_str(),now,admit.external_system.as_str()]).await?;
    db.execute("INSERT INTO seam_attendance_inbox(org_id,id,external_batch_uuid,period_month,half_month_scope,revision_no,mode,digest_sha256_hex,outcome,posting_entry_id,obligation_id,received_at_utc_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,NULLIF($10,''),NULLIF($11,''),$12)",bind![org,inbox.as_str(),uuid,month,scope,batch.revision_no,mode,admit.digest.as_str(),status,posting.as_ref().map_or("",|p|p.posting_entry_id.as_str()),posting.as_ref().and_then(|p|p.obligation_id.as_ref()).map_or("",|id|id.as_str()),now]).await?;
    let mut topic = admit.key;
    let mut snapshot_ref = None;
    if matches!(batch.payload, Payload::Timesheet(_)) {
        snapshot_ref = Some(
            attendance_sql::timesheet(&mut db, &ctx, &batch, &inbox, previous, closed, now).await?,
        );
        topic = if closed {
            "payroll.retro.queued"
        } else {
            "payroll.draft.recalculate"
        };
    }
    let data = json!({"inboxId":inbox,"status":status,"periodMonth":month,"halfMonthScope":scope});
    let receipt = CommandReceipt {
        cmd_receipt_id: ctx.correlation_id.clone(),
        idempotency_replayed: false,
        status_code: 200,
        data,
    };
    db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)",bind![ctx.correlation_id.as_str(),org,topic,canonicalize_jcs_string(&receipt.data).map_err(invalid)?,now]).await?;
    let mut stored = serde_json::to_value(&receipt).map_err(invalid)?;
    stored["snapshotRef"] = json!(snapshot_ref);
    db.execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',200,$6,$7,$7)",bind![org,ctx.correlation_id.as_str(),admit.key,key,admit.digest.as_str(),canonicalize_jcs_string(&stored).map_err(invalid)?,now]).await?;
    Ok(receipt)
}

impl AttendanceTransaction for SqliteSettlementRepository<'_> {
    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }
    async fn payroll_account(
        &mut self,
        book: BookScope,
        dir: Option<&str>,
        role: &str,
        slice: TemporalSlice,
    ) -> Result<PayrollAccount> {
        let mut db = Transaction(self.conn);
        attendance_sql::account(&mut db, self.ctx, book, dir, role, slice).await
    }
    async fn payout_deadline(
        &mut self,
        date: BusinessDate,
        window: &str,
    ) -> Result<(PrefixedUlid, BusinessDate)> {
        attendance_sql::deadline(&mut Transaction(self.conn), self.ctx, date, window).await
    }
}
/// Use the host's reserved writer, including the native FK barrier.
pub fn local_write(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    admit: &Admission,
    now: i64,
) -> Result<CommandReceipt> {
    let conn = tx.conn().map_err(invalid)?;
    crate::standalone_db_opener::verify_foreign_keys_barrier(conn).map_err(invalid)?;
    let mut repo =
        SqliteSettlementRepository::new(conn, ctx, now, admit.digest.clone(), &cmd.idempotency_key);
    write(&mut repo, admit, cmd, now)
        .now_or_never()
        .ok_or_else(|| invalid("SQLite attendance write yielded"))?
}

#[cfg(test)]
fn seed_attendance(
    db: &rusqlite::Connection,
) -> std::result::Result<(), super::attendance_fixtures::Error> {
    for table in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&table)?)?;
    }
    db.execute_batch(include_str!(
        "../../../../aifina-api/tests/fixtures/sibling/identities.sql"
    ))?;
    db.execute_batch(include_str!("../../../sql/sys_outbox.sql"))?;
    super::attendance_fixtures::employment(db)
}

#[cfg(test)]
#[tokio::test]
async fn attendance_closed_revision_queues_retro()
-> std::result::Result<(), super::attendance_fixtures::Error> {
    use super::attendance_fixtures::*;
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("payroll.db"),
        &zeroize::Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    seed_attendance(db)?;
    let removed = PrefixedUlid::generate("emp")?;
    db.execute("INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,is_executive_secret,hired_on,created_at) SELECT $1,org_id,person_id,direction_id,'INTERNAL_CONCURRENT',is_executive_secret,hired_on,created_at FROM hr_employment WHERE org_id=$2", [removed.as_str(),ORG])?;
    db.execute("INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id) VALUES($1,$2,1,'SIBLING','removed','employment',$3)",[new_id()?.as_str(),ORG,removed.as_str()])?;
    tx.commit()?;
    let run = async |body: Value| -> std::result::Result<CommandReceipt, Error> {
        let ctx = context()?;
        let signed = Admission::signed(
            &ctx,
            "SIBLING",
            &aifina_core::canonicalize_jcs_bytes(&body)?,
        )?;
        let cmd = CommandEnvelope {
            command_key: RAW.into(),
            idempotency_key: body["batchId"].as_str().ok_or("batchId")?.into(),
            payload: body,
        };
        let tx = host.begin_immediate_write().await?;
        let r = local_write(&tx, &ctx, &cmd, &signed, 1_800_000_000_000)?;
        tx.commit()?;
        Ok(r)
    };
    let mut initial = batch(1);
    let mut second = initial["employeeShifts"][0].clone();
    second["employmentExtRef"] = json!("removed");
    initial["employeeShifts"] = json!([initial["employeeShifts"][0], second]);
    run(initial).await?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,amount_minor,created_at) SELECT $1,org_id,person_id,id,direction_id,'2026-04','2026-04','2026-04-01','2026-04-30','SALARY',1,'2000','RES_MAIN_5STEP',12500,1 FROM hr_employment WHERE org_id=$2 AND employment_kind='PRIMARY_TD'", [PrefixedUlid::generate("pay")?.as_str(),ORG])?;
    tx.conn()?.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'RSBU','2026-04','HARD_CLOSED',1,'fixture',1)",[ORG])?;
    tx.commit()?;
    let mut correction = batch(2);
    correction["employeeShifts"][0]["hoursScaled2"] = json!(675);
    let mut earlier = correction["employeeShifts"][0].clone();
    earlier["workDate"] = json!("2026-04-01");
    correction["employeeShifts"] = json!([correction["employeeShifts"][0], earlier]);
    let r = run(correction.clone()).await?;
    assert_eq!(r.data["status"], "QUEUED_RETRO");
    assert_eq!(run(correction).await?.cmd_receipt_id, r.cmd_receipt_id);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let retro = "SELECT count(*) FROM pay_retro_recalc_queue WHERE status='PENDING_ZUP_RETRO'
        AND corrected_shifts_jcs->0->>'hoursScaled2'=675 AND corrected_shifts_jcs->0->>'workDate'='2026-04-15'
        AND corrected_shifts_jcs->1->>'workDate'='2026-04-01'";
    assert_eq!(count(db, retro)?, 1);
    let removal = "SELECT count(*) FROM pay_retro_recalc_queue WHERE employment_id=$1 AND status='PENDING_ZUP_RETRO' AND corrected_shifts_jcs='[]'";
    let removed_jobs: i64 = db.query_row(removal, [removed.as_str()], |r| r.get(0))?;
    assert_eq!(removed_jobs, 1);
    assert_eq!(count(db, "SELECT count(*) FROM pay_timesheet_t13")?, 2);
    assert_eq!(
        count(db, "SELECT sum(hours_scaled_2) FROM pay_timesheet_t13")?,
        1600
    );
    assert_eq!(count(db, "SELECT count(*) FROM pay_calc_register")?, 1);
    assert_eq!(
        count(db, "SELECT amount_minor FROM pay_calc_register")?,
        12500
    );
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn timesheet_batches_keep_duplicate_alias_outcome_across_chunks()
-> std::result::Result<(), super::attendance_fixtures::Error> {
    use super::attendance_fixtures::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut db = rusqlite::Connection::open_in_memory()?;
    seed_attendance(&db)?;
    let mut shifts = Vec::new();
    for person in 0..17 {
        let external = if person == 0 {
            "employee".to_owned()
        } else {
            let external = format!("employee-{person}");
            let id = PrefixedUlid::generate("emp")?;
            db.execute("INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,is_executive_secret,hired_on,created_at) SELECT $1,org_id,person_id,direction_id,'INTERNAL_CONCURRENT',is_executive_secret,hired_on,created_at FROM hr_employment WHERE org_id=$2 AND employment_kind='PRIMARY_TD'", [id.as_str(), ORG])?;
            db.execute("INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id) VALUES($1,$2,1,'SIBLING',$3,'employment',$4)",[new_id()?.as_str(),ORG,&external,id.as_str()])?;
            external
        };
        for day in 1..=30 {
            shifts.push(json!({"employmentExtRef":external, "workDate":format!("2026-04-{day:02}"), "code":"Я", "hoursScaled2":800}));
        }
    }
    db.execute("INSERT INTO ext_identity_alias(id,org_id,external_system,entity_kind,alias_external_id,canonical_link_id,canonical_internal_ulid,merged_at,created_at) SELECT $1,org_id,external_system,entity_kind,'former-employee',id,internal_id,1,1 FROM ext_identity_link WHERE org_id=$2 AND entity_kind='employment' AND external_id='employee'", [new_id()?.as_str(),ORG])?;
    let mut duplicate = shifts[0].clone();
    duplicate["employmentExtRef"] = json!("former-employee");
    shifts.push(duplicate);
    let counts = Arc::new([const { AtomicUsize::new(0) }; 3]);
    let prepared = Arc::clone(&counts);
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        let counter = match ctx.action {
            AuthAction::Read {
                table_name: "ext_identity_alias",
                column_name: "alias_external_id",
            } => 0,
            AuthAction::Read {
                table_name: "hr_employment",
                column_name: "hired_on",
            } => 1,
            AuthAction::Insert {
                table_name: "pay_timesheet_t13",
            } => 2,
            _ => return Authorization::Allow,
        };
        prepared[counter].fetch_add(1, Ordering::Relaxed);
        Authorization::Allow
    }))?;
    let ctx = context()?;
    let mut payload = batch(1);
    payload["employeeShifts"] = Value::Array(shifts);
    let signed = Admission::signed(
        &ctx,
        "SIBLING",
        &aifina_core::canonicalize_jcs_bytes(&payload)?,
    )?;
    let cmd = CommandEnvelope {
        command_key: RAW.into(),
        idempotency_key: "attendance".into(),
        payload,
    };
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut repo =
        SqliteSettlementRepository::new(&tx, &ctx, 1, signed.digest.clone(), &cmd.idempotency_key);
    let error = write(&mut repo, &signed, &cmd, 1)
        .await
        .expect_err("repeated employment and date");
    assert_eq!(error.detail, "duplicate attendance day");
    assert_eq!(count(&tx, "SELECT count(*) FROM pay_timesheet_t13")?, 510);
    tx.rollback()?;
    assert_eq!(count(&db, "SELECT count(*) FROM pay_timesheet_t13")?, 0);
    for (name, counter) in ["identity reads", "employment reads", "timesheet inserts"]
        .iter()
        .zip(counts.iter())
    {
        let prepared = counter.load(Ordering::Relaxed);
        assert!(
            (1..=8).contains(&prepared),
            "{prepared} {name} for 511 shifts"
        );
    }
    Ok(())
}

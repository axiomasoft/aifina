use super::sibling::{self, LocalSaga};
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_bridges::sibling::saga::{Step, Subject};
use aifina_core::{CommandReceiptId, SessionId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, scenario::Direction};
use serde_json::{Value, json};
type Error = Box<dyn std::error::Error>;
const VECTOR: &str = include_str!(
    "../../../../../tools/statutory_harness/fixtures/JCS-AGENTOOLS-SCENARIO-STEP-KEY-010.json"
);
struct Fixture {
    _dir: tempfile::TempDir,
    host: SqliteLifecycleHost,
    ctx: TenantCtx,
    step: Step,
}
impl Fixture {
    async fn new() -> Result<Self, Error> {
        let dir = tempfile::tempdir()?;
        let host = SqliteLifecycleHost::open(
            dir.path().join("books.db"),
            &zeroize::Zeroizing::new([53; 32]),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        let ctx: TenantCtx = serde_json::from_value(
            json!({"tenantId":"ten_01J00000000000000000000001","orgId":"org_01J00000000000000000000001","actorId":"usr_01J00000000000000000000001","actorKind":"human","activeRoleId":"chief_accountant","sessionId":SessionId::generate(),"correlationId":CommandReceiptId::generate(),"policyEpoch":4,"staffEpoch":1,"visibleDirectionIds":"dir_00000000000000000000000006","readSensitive":false}),
        )?;
        let tx = host.begin_immediate_write().await?;
        for table in aifina_schema_gen::baseline_table_specs() {
            tx.conn()?
                .execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                    &table,
                )?)?;
        }
        tx.conn()?.execute_batch(include_str!(
            "../../../../api/tests/fixtures/sibling/identities.sql"
        ))?;
        tx.commit()?;
        let v: Value = serde_json::from_str(VECTOR)?;
        let t = &v["commands"][0]["facts"]["stepKeyTuple"];
        let step = serde_json::from_value(
            json!({"run_id":t["run_id"],"scenario_id":t["scenario_id"],"steps":[t["step_id"]],"step_id":t["step_id"],"payload":{"dealUuid":"01963a80-7c10-7000-8000-0000000000da"}}),
        )?;
        Ok(Self {
            _dir: dir,
            host,
            ctx,
            step,
        })
    }
    async fn call(
        &self,
        cmd: &str,
        subject: &str,
        epoch: u64,
    ) -> Result<CommandReceipt, aifina_core::ProblemDetails> {
        let mut ctx = self.ctx.clone();
        ctx.session_id = SessionId::generate();
        ctx.correlation_id = CommandReceiptId::generate();
        ctx.policy_epoch = epoch;
        let key = self
            .step
            .key(sibling::direction(cmd).expect("registered operation"))?;
        let envelope = CommandEnvelope {
            command_key: cmd.into(),
            idempotency_key: key,
            payload: json!(self.step),
        };
        sibling::admitted(
            Subject {
                external_system: "SIBLING".into(),
                subject_id: subject.into(),
                sibling_policy_epoch: epoch,
            },
            LocalSaga(&self.host, 1000).dispatch(&ctx, envelope),
        )
        .await
    }
}
#[tokio::test]
async fn closing_request_survives_session_rotation() -> Result<(), Error> {
    let mut f = Fixture::new().await?;
    let v: Value = serde_json::from_str(VECTOR)?;
    let key = f.step.key(Direction::Execute)?;
    assert_eq!(
        v["expected_registers"]["expectedPrefixedIdempotencyKey"],
        key
    );
    assert_ne!(key, f.step.key(Direction::Compensate)?);
    let initial = f.call(sibling::STEP, "signed-user", 4).await?;
    let replay = f.call(sibling::STEP, "signed-user", 5).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(initial.cmd_receipt_id, replay.cmd_receipt_id);
    f.step.steps.push("another".into());
    let changed = f.call(sibling::STEP, "signed-user", 5).await;
    assert_eq!(changed.unwrap_err().status, 409);
    f.step.steps.pop();
    let reversed = f.call(sibling::COMPENSATE, "signed-user", 5).await?;
    let replay = f.call(sibling::COMPENSATE, "signed-user", 6).await?;
    assert_eq!(initial.data["draftId"], reversed.data["draftId"]);
    assert_eq!(reversed.data, replay.data);
    assert!(replay.idempotency_replayed);
    for (subject, epoch) in [("another-user", 5), ("signed-user", 3)] {
        let retry = f.call(sibling::COMPENSATE, subject, epoch).await;
        assert_eq!(retry.unwrap_err().status, 403);
    }
    let tx = f.host.begin_immediate_write().await?;
    let row:(i64,i64,i64,String,String)=tx.conn()?.query_row("SELECT (SELECT count(*) FROM doc_draft_entry WHERE status='VOIDED_BY_SAGA'),(SELECT count(*) FROM cmd_receipt WHERE status='COMPLETED'),count(DISTINCT direction),min(CASE WHEN direction='execute' THEN idempotency_key END),(SELECT plan_jcs FROM agt_scenario_runs) FROM agt_idempotency_records",[],|r|r.try_into())?;
    assert_eq!((row.0, row.1, row.2, row.3.as_str()), (1, 2, 2, &key[9..]));
    assert_eq!(
        serde_json::from_str::<Value>(&row.4)?["run_id"],
        f.step.run_id
    );
    Ok(())
}
#[tokio::test]
async fn compensation_before_execute_is_terminal() -> Result<(), Error> {
    let f = Fixture::new().await?;
    assert_eq!(
        f.call(sibling::COMPENSATE, "signed-user", 4).await?.data["status"],
        "compensated_tombstone"
    );
    let late = f.call(sibling::STEP, "signed-user", 5).await;
    assert_eq!(late.unwrap_err().status, 409);
    let tx = f.host.begin_immediate_write().await?;
    let counts:(i64,i64,i64,i64)=tx.conn()?.query_row("SELECT count(*),(SELECT count(*) FROM doc_draft_entry),(SELECT count(*) FROM fin_journal_entry),(SELECT count(*) FROM cmd_receipt) FROM agt_idempotency_records WHERE lease_status='compensated_tombstone'",[],|r|r.try_into())?;
    assert_eq!(counts, (1, 0, 0, 1));
    Ok(())
}

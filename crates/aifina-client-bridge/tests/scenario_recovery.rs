//! Restart the encrypted writer at the signed pivot and between full reversals.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    reason = "Shared bank fixture also supplies predecessor catalog checks"
)]
#[path = "../../aifina-api/tests/support/scenario_bank.rs"]
mod bank;
#[path = "../../aifina-api/tests/support/scenario_recovery.rs"]
mod evidence;
#[expect(
    dead_code,
    unused_macros,
    reason = "Recovery uses the fixed-org initializer and checks native receipts directly"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx};
use aifina_store_sqlite::{adapters::scenario, rusqlite::params_from_iter};
use aifina_testkit::{
    document_scenario::Call, journal_fixture::cash_and_receivable_accounts, period_scenario,
};
use bank::*;
use evidence::*;
use journal_host::envelope;
use std::time::Duration;

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

async fn restart(core: Core, dir: &str, seal: &str) -> Check<Core> {
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    Ok(open_local_core(
        dir.into(),
        ORG.into(),
        "in_memory_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

async fn inspect(core: &Core, phase: Phase) -> Check<Snapshot> {
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    let db = tx.conn()?;
    let snap = Snapshot(
        db.query_row(PROGRESS_SQL, [ORG, RUN], |r| r.try_into())?,
        db.prepare(STEPS_SQL)?
            .query_map([ORG, RUN], |r| Record::try_from(r))?
            .collect::<Result<_, _>>()?,
        db.prepare(BOOKS_SQL)?
            .query_map([ORG, RUN], |r| Book::try_from(r))?
            .collect::<Result<_, _>>()?,
    );
    let receipts: i64 = db.query_row(
        "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND aggregate_id=?2",
        [ORG, RUN],
        |r| r.get(0),
    )?;
    assert_eq!(receipts, snap.0.3);
    tx.commit()?;
    snap.verify(phase)?;
    Ok(snap)
}

fn step(cmd: &'static str, tag: &str, id: &str) -> Check<CommandEnvelopeDto> {
    Ok(envelope(
        &OrgId::parse(ORG)?,
        Call::new(cmd, tag, cursor(id)),
    )?)
}

async fn race(
    core: &Core,
    left: CommandEnvelopeDto,
    right: CommandEnvelopeDto,
) -> Check<(
    Result<CommandReceiptDto, ProblemDetailsDto>,
    Result<CommandReceiptDto, ProblemDetailsDto>,
)> {
    // StorageSafetyGuard admits one host per file. Queue two independent calls
    // behind its writer reservation so neither can commit before both arrive.
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    let barrier = tokio::sync::Barrier::new(3);
    let send = async |dto| {
        barrier.wait().await;
        dispatch_command(core, dto).await
    };
    let (a, b, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(send(left), send(right), async {
            barrier.wait().await;
            tokio::task::yield_now().await;
            drop(tx);
        })
    })
    .await?;
    Ok((a, b))
}

fn invalid(err: ProblemDetailsDto) {
    assert_eq!(
        (err.status, err.code.as_str(), err.r#type.as_str()),
        (
            422,
            "aifina.validation.invalid_payload",
            "urn:axioma:problem:validation:invalid-payload"
        )
    );
}

#[tokio::test]
async fn encrypted_pivot_and_batch_compensation() -> Check {
    if !child("encrypted_pivot_and_batch_compensation")? {
        return Ok(());
    }
    let (_root, dir, seal, org, init) = journal_host::initialize_for(OrgId::parse(ORG)?).await?;
    let mut core = init.core;
    let owner = core.settlement_ports().3?;
    let peer = TenantCtx {
        org_id: OrgId::generate(),
        ..owner.to_owned()
    };
    let batch = signed_batch(&owner, false, true)?;
    {
        let tx = core.settlement_ports().0.begin_immediate_write().await?;
        let db = tx.conn()?;
        for c in [&owner, &peer] {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
        }
        db.execute_batch(&cash_and_receivable_accounts(ORG, "USD"))?;
        for (sql, args) in batch.seed {
            db.execute(sql, params_from_iter(args))?;
        }
        tx.commit()?;
    }
    dispatch_command(
        &core,
        envelope(&org, Call::new(scenario::START, "bank-start", batch.signed))?,
    )
    .await?;
    let (forward, reverse) = race(
        &core,
        step(scenario::EXECUTE, "bank-next", NEXT)?,
        step(scenario::RESUME, "early-resume", FIRST)?,
    )
    .await?;
    assert!(!forward?.idempotency_replayed);
    invalid(reverse.err().ok_or("reversed running plan")?);
    let prefix = inspect(&core, Phase::Running).await?;
    for (timing, table, code) in STOPS {
        let tx = core.settlement_ports().0.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!(
            "CREATE TRIGGER stop_pivot {timing} ON {table}
            BEGIN SELECT RAISE(ABORT,'stop pivot'); END;"
        ))?;
        tx.commit()?;
        let err = dispatch_command(&core, step(scenario::EXECUTE, "attempt-pivot", THIRD)?)
            .await
            .err()
            .ok_or("pivot committed")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (500, code),
            "{table}: {err:?}"
        );
        assert_eq!(err.detail, "Internal server error", "{err:?}");
        core = restart(core, &dir, &seal).await?;
        assert_eq!(inspect(&core, Phase::Running).await?, prefix);
        let tx = core.settlement_ports().0.begin_immediate_write().await?;
        tx.conn()?.execute_batch("DROP TRIGGER stop_pivot")?;
        tx.commit()?;
    }
    prefix
        .digest(&core.settlement_ports().2, &owner, &peer, 2)
        .await?;
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.execute(
            "UPDATE agt_bank_grant_terms SET revoked=TRUE WHERE org_id=?1",
            [ORG]
        )?,
        1
    );
    tx.commit()?;
    dispatch_command(&core, step(scenario::EXECUTE, "attempt-pivot", THIRD)?).await?;
    core = restart(core, &dir, &seal).await?;
    let blocked = inspect(&core, Phase::Blocked).await?;
    blocked.preserves(&prefix);
    let retry = dispatch_command(&core, step(scenario::EXECUTE, "attempt-pivot", THIRD)?).await?;
    assert!(retry.idempotency_replayed);
    assert_eq!(retry.cmd_receipt_id, blocked.1[2].4);
    invalid(
        dispatch_command(&core, step(scenario::EXECUTE, "late-pivot", THIRD)?)
            .await
            .err()
            .ok_or("late pivot")?,
    );
    dispatch_command(&core, envelope(&org, period_scenario::close())?).await?;
    let undo = || step(scenario::RESUME, "undo-next", NEXT);
    let err = dispatch_command(&core, undo()?)
        .await
        .err()
        .ok_or("no common period")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.r#type.as_str()),
        (
            409,
            "aifina.ledger.period_closed",
            "urn:aifina:problem:ledger:period-closed"
        )
    );
    assert_eq!(inspect(&core, Phase::Blocked).await?, blocked);
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    tx.conn()?
        .execute(CALENDAR, [ORG, owner.actor_id.as_str()])?;
    tx.commit()?;
    let mut close = period_scenario::close();
    close.idempotency.push_str("-april");
    close.body["periodDate"] = "2026-04-30".into();
    let (red, closed) = race(&core, undo()?, envelope(&org, close)?).await?;
    assert!(!red?.idempotency_replayed);
    assert!(!closed?.idempotency_replayed);
    core = restart(core, &dir, &seal).await?;
    let partial = inspect(&core, Phase::Partial).await?;
    partial.preserves(&blocked);
    partial
        .digest(&core.settlement_ports().2, &owner, &peer, 1)
        .await?;
    let retry = dispatch_command(&core, undo()?).await?;
    assert!(retry.idempotency_replayed);
    assert_eq!(retry.cmd_receipt_id, partial.1[3].4);
    invalid(
        dispatch_command(&core, step(scenario::RESUME, "stale-next", NEXT)?)
            .await
            .err()
            .ok_or("reversed twice")?,
    );
    let finish = || step(scenario::RESUME, "undo-first", FIRST);
    let (late, done) = race(
        &core,
        step(scenario::EXECUTE, "late-while-reversing", THIRD)?,
        finish()?,
    )
    .await?;
    invalid(late.err().ok_or("tombstone ignored")?);
    assert!(!done?.idempotency_replayed);
    core = restart(core, &dir, &seal).await?;
    let done = inspect(&core, Phase::Done).await?;
    done.preserves(&partial);
    let retry = dispatch_command(&core, finish()?).await?;
    assert!(retry.idempotency_replayed);
    assert_eq!(retry.cmd_receipt_id, done.1[4].4);
    assert_eq!(inspect(&core, Phase::Done).await?, done);
    done.digest(&core.settlement_ports().2, &owner, &peer, 0)
        .await?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

//! Exercise the encrypted host, closing every handle before inspection or upgrade.
use super::forecast_cases::*;
use super::forecast_sources::*;
use super::{PASSWORD, catalog, envelope, initialize, with_encrypted_conn};
use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, TenantId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    engines::bank::forecast::{GENERATE, VIEW},
    rusqlite::{Connection, Transaction, TransactionBehavior},
};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

fn inspect<T>(dir: &str, f: impl FnOnce(&Connection) -> Check<T>) -> Check<T> {
    Ok(with_encrypted_conn(Path::new(dir), |db| {
        f(db).map_err(|e| e.to_string())
    })?)
}

fn change(dir: &str, f: impl FnOnce(&Connection) -> Check) -> Check {
    inspect(dir, |db| {
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        f(&tx)?;
        tx.commit()?;
        Ok(())
    })
}

#[derive(Debug, PartialEq)]
struct Saved {
    id: String,
    receipt: String,
    committed: i64,
}

impl Saved {
    fn check(&self, r: &CommandReceiptDto) {
        assert_eq!(r.aggregate_id, self.id);
        assert_eq!(r.cmd_receipt_id, self.receipt);
        assert_eq!(r.committed_at_utc_ms, self.committed);
        assert_eq!(r.new_version, 1);
    }
}

fn persisted(db: &Connection, org: &OrgId, count: usize) -> Check<Vec<Saved>> {
    catalog(db)?;
    let owner = org.as_str();
    let n = i64::try_from(count)?;
    assert_eq!(db.query_row("SELECT count(*) FROM trs_cash_forecast_snap WHERE org_id<>?1 AND free_cash_b0_minor=17",[owner],|r|r.get::<_,i64>(0))?,2);
    assert_eq!(
        db.query_row("SELECT count(*) FROM trs_cash_forecast_snap", [], |r| r
            .get::<_, i64>(0))?,
        n + 2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_cash_forecast_snap WHERE org_id=?1",
            [owner],
            |r| r.get::<_, i64>(0)
        )?,
        n
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type=?2",
            [owner, GENERATE],
            |r| r.get::<_, i64>(0)
        )?,
        n
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM tax_pack_install WHERE org_id=?1 AND status='ACTIVE'",
            [owner],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    sealed(
        db.prepare(SEALS)?
            .query_map([owner], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?,
    );
    let mut saved = Vec::new();
    for case in &EXPECT[..count] {
        let mut stmt=db.prepare("SELECT s.id,r.cmd_receipt_id,r.committed_at_utc_ms,s.daily_series_jcs,s.drilldown_trace_jcs,s.gap_cover_plan_jcs
            FROM trs_cash_forecast_snap s JOIN local_cmd_receipt r ON r.org_id=s.org_id AND r.aggregate_id=s.id
            WHERE s.org_id=?1 AND r.idempotency_key=?2 AND r.payload_jcs=?3 AND s.as_of_day=?4 AND s.horizon_days=?5 AND s.currency_code='RUB'")?;
        let mut rows = stmt.query((
            owner,
            case.call().idempotency,
            canonicalize_jcs_string(&case.filters())?,
            case.day,
            case.days,
        ))?;
        let row = rows.next()?.ok_or("lost receipt or snapshot")?;
        let entry = Saved {
            id: row.get(0)?,
            receipt: row.get(1)?,
            committed: row.get(2)?,
        };
        CommandReceiptId::parse(&entry.receipt)?;
        case.stored(
            &row.get::<_, String>(3)?,
            &row.get::<_, String>(4)?,
            &row.get::<_, String>(5)?,
        )?;
        saved.push(entry);
    }
    Ok(saved)
}

fn denied<T>(result: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn statutory_series_survive_rollback_lost_ack_and_populated_reinstalls() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let reopen = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let tenant = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]);
    let siblings = [OrgId::generate(), OrgId::generate()];
    let other = TenantId::generate();
    let (sql, calls) = sources(&org, false)?;
    change(&dir, |db| {
        for (id, account) in [
            (&org, tenant.as_str()),
            (&siblings[0], &tenant),
            (&siblings[1], other.as_str()),
        ] {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
                VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')
                ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",[id.as_str(),account])?;
        }
        for peer in &siblings {
            db.execute("INSERT INTO trs_cash_forecast_snap
                (org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
                min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,daily_series_jcs,
                narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
                VALUES(?1,'pay_01KZZZZZZZZZZZZZZZZZZZZZZZ','2026-06-05',30,'RUB',17,0,17,17,17,'[]','control','[]','[]')",[peer.as_str()])?;
        }
        db.execute_batch(&sql)?;
        Ok(())
    })?;
    let core = reopen().await?;
    for call in calls {
        dispatch_command(&core, envelope(&org, call)?).await?;
    }
    for id in &siblings {
        denied(
            dispatch_command(&core, envelope(id, EXPECT[0].call())?).await,
            403,
            "aifina.auth.org_mismatch",
        )?;
    }
    denied(
        query_metadata(
            &core,
            VIEW.into(),
            canonicalize_jcs_string(&EXPECT[0].filters())?,
        )
        .await,
        404,
        "aifina.treasury.forecast_missing",
    )?;
    let generate = || envelope(&org, EXPECT[0].call());
    denied(
        dispatch_command(&core, generate()?).await,
        409,
        "aifina.treasury.calendar_unavailable",
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    change(&dir, |db| {
        persisted(db, &org, 0)?;
        db.execute_batch(MONDAY_CALENDAR)?;
        db.execute_batch(
            "CREATE TRIGGER reject_forecast_receipt BEFORE INSERT ON local_cmd_receipt
            WHEN NEW.command_type='treasury.cash_gap_forecast.generate' AND EXISTS
            (SELECT 1 FROM trs_cash_forecast_snap WHERE org_id=NEW.org_id AND id=NEW.aggregate_id)
            BEGIN SELECT RAISE(ABORT,'forecast precommit'); END;",
        )?;
        Ok(())
    })?;
    let core = reopen().await?;
    let error = dispatch_command(&core, generate()?)
        .await
        .err()
        .ok_or("receipt not blocked")?;
    assert_eq!(
        (error.status, error.code.as_str()),
        (500, "aifina.infra.sqlite_write_failed"),
        "{error}"
    );
    assert!(error.detail.contains("forecast precommit"));
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    change(&dir, |db| {
        persisted(db, &org, 0)?;
        db.execute_batch("DROP TRIGGER reject_forecast_receipt")?;
        Ok(())
    })?;

    let mut saved = Vec::new();
    for (index, pair) in EXPECT.as_chunks::<2>().0.iter().enumerate() {
        let core = reopen().await?;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let race = |cmd| {
            let barrier = Arc::clone(&barrier);
            let host = core.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                dispatch_command(&host, cmd).await
            })
        };
        let (a, b) = tokio::try_join!(
            race(envelope(&org, pair[0].call())?),
            race(envelope(&org, pair[0].call())?)
        )?;
        let (a, b) = (a?, b?);
        assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
        let mut conflict = pair[0].call();
        conflict.body = pair[1].filters();
        denied(
            dispatch_command(&core, envelope(&org, conflict)?).await,
            409,
            "aifina.idempotency.payload_mismatch",
        )?;
        // Simulate the transport dropping the successful 90-day reply.
        drop(dispatch_command(&core, envelope(&org, pair[1].call())?).await?);
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        let current = inspect(&dir, |db| persisted(db, &org, 2 * (index + 1)))?;
        assert_eq!(&current[..saved.len()], saved.as_slice());
        current[index * 2].check(&a);
        current[index * 2].check(&b);
        saved = current;
        if index < 2 {
            change(&dir, |db| {
                assert_eq!(db.execute("UPDATE tax_obligation SET status='PAID' WHERE org_id=?1 AND due_on<?2 AND status='ACCRUED'",
                    [org.as_str(),EXPECT[(index+1)*2].day])?,[1,3][index]);
                Ok(())
            })?;
        }
    }

    for _ in 0..2 {
        let core = reopen().await?;
        for (case, row) in EXPECT.iter().zip(&saved) {
            for _ in 0..2 {
                let v: Value = (callbacks!(query, core))(VIEW, case.filters()).await?;
                case.view(&v, &row.id)?;
            }
            let replay = dispatch_command(&core, envelope(&org, case.call())?).await?;
            assert!(replay.idempotency_replayed);
            row.check(&replay);
        }
        let mut missing = EXPECT[0].filters();
        missing["currency"] = json!("USD");
        denied(
            query_metadata(&core, VIEW.into(), canonicalize_jcs_string(&missing)?).await,
            404,
            "aifina.treasury.forecast_missing",
        )?;
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        assert_eq!(inspect(&dir, |db| persisted(db, &org, 6))?, saved);
    }
    // The local host derives the tenant from the verified organization suffix.
    change(&dir, |db| {
        assert_eq!(
            db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                [org.as_str(), other.as_str()]
            )?,
            1
        );
        Ok(())
    })?;
    let core = reopen().await?;
    denied(
        query_metadata(
            &core,
            VIEW.into(),
            canonicalize_jcs_string(&EXPECT[0].filters())?,
        )
        .await,
        403,
        "aifina.authz.access_denied",
    )?;
    let fresh = Call::new(GENERATE, "wrong-tenant", EXPECT[4].filters());
    denied(
        dispatch_command(&core, envelope(&org, fresh)?).await,
        403,
        "aifina.authz.access_denied",
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    assert_eq!(inspect(&dir, |db| persisted(db, &org, 6))?, saved);
    change(&dir, |db| {
        db.execute(
            "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
            [org.as_str(), &tenant],
        )?;
        Ok(())
    })?;
    let core = reopen().await?;
    let latest = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(GENERATE, "latest-december", EXPECT[4].filters()),
        )?,
    )
    .await?;
    assert!(!latest.idempotency_replayed);
    assert_ne!(latest.aggregate_id, saved[4].id);
    let replay = dispatch_command(&core, envelope(&org, EXPECT[4].call())?).await?;
    assert!(replay.idempotency_replayed);
    saved[4].check(&replay);
    let view: Value = (callbacks!(query, core))(VIEW, EXPECT[4].filters()).await?;
    EXPECT[4].view(&view, &latest.aggregate_id)?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&dir, |db| {
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM trs_cash_forecast_snap WHERE org_id=?1",
                [org.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            7
        );
        Ok(())
    })?;
    Ok(())
}

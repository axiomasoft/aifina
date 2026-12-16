//! Encrypted native writer and scoped query contracts.
#![forbid(unsafe_code)]
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/treasury_catalog.rs"]
mod catalog;
#[path = "../../aifina-api/tests/support/treasury_commitments.rs"]
mod scenario;
#[path = "support/transaction_inspection.rs"]
mod transaction_inspection;
use aifina_client_bridge::api::*;
use aifina_core::*;
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::treasury_requests::*,
    rusqlite::{Connection, TransactionBehavior, ffi},
};
use aifina_testkit::document_scenario::Call;
use catalog::*;
use journal_host::*;
use scenario::*;
use serde_json::{Value, json};
use std::sync::Arc;
use transaction_inspection::inspect;
type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PASSWORD: &str = "StoreTesting#2026!";

fn installed(db: &Connection) -> Check {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    for (name, _) in TABLES {
        assert_eq!(
            db.query_row(
                "SELECT strict FROM pragma_table_list WHERE name=?1",
                [name],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        let strings = |sql: &str| -> Check<Vec<String>> {
            Ok(db
                .prepare(sql)?
                .query_map([name], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        };
        let (fk, unique) = keys(name);
        assert_eq!(
            strings(
                "SELECT [table]||':'||group_concat([from]||'='||[to],',' ORDER BY seq) FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1"
            )?,
            fk
        );
        assert_eq!(
            strings(
                "SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l.[unique]=1 GROUP BY l.name ORDER BY 1"
            )?,
            unique
        );
    }
    db.execute_batch("SAVEPOINT orphan")?;
    assert_eq!(db.execute(ORPHAN, [])?, 1);
    for (sql, state) in checks(false) {
        let e = db.execute(sql, []).err().ok_or(sql)?;
        let code = if state == "23503" {
            ffi::SQLITE_CONSTRAINT_FOREIGNKEY
        } else {
            ffi::SQLITE_CONSTRAINT_CHECK
        };
        assert_eq!(
            e.sqlite_error().map(|e| e.extended_code),
            Some(code),
            "{sql}: {e}"
        );
    }
    db.execute_batch("ROLLBACK TO orphan; RELEASE orphan")?;
    Ok(())
}
#[test]
fn encrypted_parent_and_populated_upgrade() -> Check {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    for populated in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("budget.db");
        let key = zeroize::Zeroizing::new([43; 32]);
        let org = OrgId::generate();
        {
            let db = Connection::open_in_memory()?;
            db.execute_batch(&predecessor(
                include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
                false,
                populated,
                &org,
                &TenantId::generate(),
            )?)?;
            aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
                &db, &path, &key,
            )?;
        }
        for pass in 0..=2 {
            let (mut db, _lock) = open_hardened_connection(
                &path,
                &key,
                false,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if pass < 2 {
                aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
            }
            if pass == 0 && !populated {
                tx.execute_batch(&legacy_rows(&org))?;
            }
            installed(&tx)?;
            counts(&tx, vec![(LINK.into(), 1)])?;
            tx.commit()?;
        }
    }
    Ok(())
}
fn counts(db: &Connection, checks: Vec<(String, i64)>) -> Check {
    for (sql, n) in checks {
        assert_eq!(db.query_row(&sql, [], |r| r.get::<_, i64>(0))?, n, "{sql}");
    }
    Ok(())
}
fn scopes(db: &Connection, org: &OrgId, tenant: &TenantId) -> Check {
    let mut c = TenantCtx {
        tenant_id: tenant.to_owned(),
        org_id: org.to_owned(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let read = |who: &TenantCtx, k: &str, n| {
        tax::query(db, who, k, &json!({"id":pay(n)}), 1).map(|p| p.data)
    };
    for (_, dir, sensitive, total) in READERS {
        c.visible_direction_ids = dir.into();
        c.read_sensitive = sensitive;
        views(&read(&c, LIMITS, 1)?, &read(&c, CALENDAR, 1)?, total)?;
        for (n, allowed) in [
            (1, dir != OTHER),
            (21, sensitive && dir != OTHER),
            (AUDIT, dir != MAIN),
        ] {
            let result = read(&c, BINDING, n);
            if allowed {
                assert_eq!(result?["amount"], money(100));
            } else {
                let e = result.err().ok_or("visible binding")?;
                assert_eq!((e.status, e.code.as_str()), (403, DENIED));
            }
        }
    }
    c.visible_direction_ids = "*".into();
    for tenant_id in [tenant.to_owned(), TenantId::generate()] {
        c.org_id = OrgId::generate();
        c.tenant_id = tenant_id;
        db.execute_batch(&org_sql(&c.org_id, &c.tenant_id))?;
        for key in [CALENDAR, LIMITS] {
            assert_eq!(read(&c, key, 1)?, json!([]));
        }
        let call = approve(1);
        for e in [
            read(&c, BINDING, 1).err(),
            tax::command(db, &c, APPROVE, &call.body, &call.idempotency, 1).err(),
        ] {
            let e = e.ok_or("foreign access")?;
            assert_eq!((e.status, e.code.as_str()), (403, DENIED));
        }
    }
    Ok(())
}

fn denied<T>(r: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let e = r.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sealed_approvals_rollback_contention_and_replay() -> Check {
    let (root, dir, seal, org, init) = initialize().await?;
    let tenant: TenantId = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]).parse()?;
    let close = async |core| -> Check {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;
    let open = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let (sql, install) = seed(&org, false)?;
    inspect(&dir, |db| {
        db.execute(CURRENCY, [])?;
        db.execute_batch(&org_sql(&org, &tenant))?;
        db.execute_batch(&sql)?;
        db.execute_batch("CREATE TRIGGER stop_audit BEFORE INSERT ON sys_audit_record WHEN NEW.action='authz.sod.advisory_bypass' BEGIN SELECT RAISE(ABORT,'audit failure'); END;
        CREATE TRIGGER stop_commit AFTER INSERT ON local_cmd_receipt WHEN NEW.command_type='treasury.payment_request.approve' BEGIN SELECT RAISE(ABORT,'receipt failure'); END;")?;
        Ok(())
    })?;
    let registry = root.path().join("registry");
    evidence(&registry, &org, true)?;
    let send = async |core: &_, actor, call: Call| -> Check<_> {
        Ok(AUTHORIZATION
            .scope(
                auth(actor),
                PREFLIGHT_DIR.scope(
                    registry.to_owned(),
                    dispatch_command(core, envelope(&org, call)?),
                ),
            )
            .await)
    };
    let core = open().await?;
    dispatch_command(&core, envelope(&org, install)?).await?;
    for call in limits() {
        send(&core, 0, call).await??;
    }
    send(&core, AUDIT, create(AUDIT)).await??;
    close(core).await?;
    for (trigger, code) in [
        ("stop_audit", "aifina.tax.storage_error"),
        ("stop_commit", "aifina.infra.sqlite_write_failed"),
    ] {
        let core = open().await?;
        denied(send(&core, AUDIT, approve(AUDIT)).await?, 500, code)?;
        close(core).await?;
        inspect(&dir, |db| {
            counts(db, rolled_back())?;
            counts(db,vec![("SELECT count(*) FROM local_cmd_receipt WHERE command_type='treasury.payment_request.approve'".into(),0)])?;
            db.execute_batch(&format!("DROP TRIGGER {trigger}"))?;
            Ok(())
        })?;
    }
    let core = open().await?;
    drop(send(&core, AUDIT, approve(AUDIT)).await??);
    evidence(&registry, &org, false)?;
    send(&core, 0, create(HELD)).await??;
    denied(send(&core, HELD, approve(HELD)).await?, 409, BEC)?;
    evidence(&registry, &org, true)?;
    for n in 1..=40 {
        send(&core, 0, create(n)).await??;
    }
    for start in [1, 21] {
        let barrier = Arc::new(tokio::sync::Barrier::new(20));
        let mut tasks = tokio::task::JoinSet::new();
        for n in start..start + 20 {
            let b = Arc::clone(&barrier);
            let host = core.clone();
            let env = envelope(&org, approve(n))?;
            let path = registry.to_owned();
            tasks.spawn(async move {
                b.wait().await;
                AUTHORIZATION
                    .scope(
                        auth(n),
                        PREFLIGHT_DIR.scope(path, dispatch_command(&host, env)),
                    )
                    .await
            });
        }
        while let Some(r) = tasks.join_next().await {
            assert!(!r??.idempotency_replayed);
        }
    }
    close(core).await?;
    let (winner, other, loser, lost) = inspect(&dir, |db| {
        let find = |state: &str, offset| {
            db.query_row("SELECT id FROM trs_payment_request WHERE limit_id=?1 AND state=?2 ORDER BY id LIMIT 1 OFFSET ?3",(NORMAL,state,offset),|r|r.get::<_,String>(0))
        };
        let number = |id: String| (1..=20).find(|&n| pay(n) == id).ok_or("unknown payment");
        let winner = number(find("APPROVED_IN_CALENDAR", 0)?)?;
        let other = number(find("APPROVED_IN_CALENDAR", 1)?)?;
        let loser = number(find("ESCALATED_CFO", 0)?)?;
        let lost: String = db.query_row(
            "SELECT cmd_receipt_id FROM local_cmd_receipt WHERE idempotency_key=?1",
            [approve(AUDIT).idempotency],
            |r| r.get(0),
        )?;
        counts(db,vec![
            ("SELECT count(*) FROM local_cmd_receipt WHERE command_type='treasury.payment_request.approve' AND json_extract(result_jcs,'$.overBudget')=1".into(),10),
            ("SELECT count(*) FROM local_cmd_receipt WHERE command_type='treasury.payment_request.approve' AND json_extract(result_jcs,'$.status')='ESCALATED_CFO'".into(),10)
        ])?;
        db.execute_batch(&contract(&org))?;
        counts(db, effects(winner, 0)?)?;
        installed(db)?;

        db.execute_batch(&debit(&org, winner, 25))?;
        Ok((winner, other, loser, lost))
    })?;
    let core = open().await?;
    let gate = tokio::sync::Barrier::new(2);
    let run = async |a, b| {
        gate.wait().await;
        send(&core, 90, batch(a, b)).await
    };
    let (a, b) = tokio::join!(run(winner, 21), run(21, winner));
    assert_eq!(a??.aggregate_id, pay(winner));
    assert_eq!(b??.aggregate_id, pay(21));
    close(core).await?;
    inspect(&dir, |db| {
        db.execute_batch(&debit(&org, winner, 40))?;
        Ok(())
    })?;
    let core = open().await?;
    denied(
        send(&core, 0, settle(winner, 125, "pending")).await?,
        422,
        INVALID,
    )?;
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |key: &str| {
        barrier.wait().await;
        send(&core, 0, settle(winner, 140, key)).await
    };
    let (a, b) = tokio::join!(race("forty"), race("again"));
    let first = a??;
    assert!(!b??.idempotency_replayed);
    denied(
        send(&core, 0, settle(other, 140, "wrong")).await?,
        422,
        INVALID,
    )?;
    close(core).await?;
    inspect(&dir, |db| {
        counts(db, effects(winner, 40)?)?;
        db.execute_batch(&debit(&org, winner, 60))?;
        Ok(())
    })?;
    for pass in 0..=2 {
        let core = open().await?;
        let last = send(&core, 0, settle(winner, 160, "sixty")).await??;
        assert_eq!(last.idempotency_replayed, pass != 0);
        let replay = send(&core, 0, settle(winner, 140, "forty")).await??;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.cmd_receipt_id, first.cmd_receipt_id);
        send(&core, 0, settle(winner, 140, &format!("reload-{pass}"))).await??;
        for n in [winner, loser, 21, AUDIT] {
            let r = send(&core, n, approve(n)).await??;
            assert!(r.idempotency_replayed);
            assert_eq!(r.aggregate_id, pay(n));
            if n == AUDIT {
                assert_eq!(r.cmd_receipt_id, lost);
            }
        }
        denied(send(&core, HELD, approve(HELD)).await?, 409, BEC)?;
        let query = callbacks!(query, core);
        let lines: Value = query(LIMITS, json!({})).await?;
        let calendar: Value = query(CALENDAR, json!({})).await?;
        views(&lines, &calendar, 3000)?;
        close(core).await?;
        inspect(&dir, |db| {
            counts(db, effects(winner, 100)?)?;
            scopes(db, &org, &tenant)?;
            installed(db)
        })?;
    }
    inspect(&dir, |db| {
        db.execute(
            "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
            [org.as_str(), TenantId::generate().as_str()],
        )?;
        Ok(())
    })?;
    let core = open().await?;
    denied(
        send(&core, winner, approve(winner)).await?,
        403,
        "aifina.authz.access_denied",
    )?;
    denied(
        query_metadata(&core, LIMITS.into(), "{}".into()).await,
        403,
        "aifina.authz.access_denied",
    )?;
    close(core).await
}

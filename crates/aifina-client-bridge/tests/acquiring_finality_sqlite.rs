//! Sealed standalone writer, partial failure, competing provider files and cold replay.
#![forbid(unsafe_code)]
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-store-pg/tests/acquiring_storage/catalog.rs"]
mod catalog;
#[path = "../../aifina-api/tests/support/acquiring_finality.rs"]
mod scenario;
#[path = "../../aifina-store-pg/tests/acquiring_storage/seed.rs"]
mod seed;
use aifina_client_bridge::api::*;
use aifina_core::*;
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::acquiring::{RECONCILE, VIEW},
    rusqlite::{Connection, Transaction, TransactionBehavior, ffi},
};
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures};
use catalog::*;
use journal_host::*;
use scenario::*;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
const PASSWORD: &str = "StoreTesting#2026!";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn inspect<T>(dir: &str, work: impl FnOnce(&Connection) -> Test<T>) -> Test<T> {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| {
            let run = || -> Test<T> {
                let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                let result = work(&tx)?;
                tx.commit()?;
                Ok(result)
            };
            run().map_err(|e| e.to_string())
        },
    )?)
}
fn counts(db: &Connection, checks: Vec<(String, i64)>) -> Test {
    for (sql, expected) in checks {
        assert_eq!(
            db.query_row(&sql, [], |r| r.get::<_, i64>(0))?,
            expected,
            "{sql}"
        );
    }
    Ok(())
}
fn installed(db: &Connection, org: &OrgId, kind: Option<&str>) -> Test {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    for (table, _) in TABLES {
        assert_eq!(
            db.query_row(
                "SELECT strict FROM pragma_table_list WHERE name=?1",
                [table],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        let (fk, unique) = keys(table);
        for (sql, expect) in [
            (
                r#"SELECT "table"||':'||group_concat("from"||'='||"to",',' ORDER BY seq) FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1"#,
                fk,
            ),
            (
                r#"SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l."unique"=1 GROUP BY l.name ORDER BY 1"#,
                unique,
            ),
        ] {
            let mut s = db.prepare(sql)?;
            assert_eq!(
                s.query_map([table], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?,
                expect,
                "{table}"
            );
        }
    }
    if let Some(history) = kind {
        counts(db, preserved(history, org))?;
        if history != "parent_only" {
            assert_eq!(db.query_row("SELECT group_concat(name,',' ORDER BY seqno) FROM pragma_index_info('legacy_slip_lookup')",[],|r|r.get::<_,String>(0))?,"org_id,network_id");
            assert_eq!(
                db.execute(TRIGGER_PROBE, [])
                    .err()
                    .ok_or("missing legacy guard")?
                    .sqlite_error()
                    .map(|e| e.extended_code),
                Some(ffi::SQLITE_CONSTRAINT_TRIGGER)
            );
        }
    }
    db.execute_batch("SAVEPOINT check_inserts")?;
    for (sql, state) in inserts(org, kind.is_some()) {
        let result = db.execute(&sql, []);
        if state == "ok" {
            assert_eq!(result?, 1);
            continue;
        }
        let err = result.err().ok_or("invalid probe succeeded")?;
        let expected = if state == "23503" {
            ffi::SQLITE_CONSTRAINT_FOREIGNKEY
        } else {
            ffi::SQLITE_CONSTRAINT_CHECK
        };
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(expected),
            "{err} {sql}"
        );
    }
    db.execute_batch("ROLLBACK TO check_inserts; RELEASE check_inserts")?;
    Ok(())
}

#[test]
fn encrypted_predecessors_preserve_links_and_guards() -> Test {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    for kind in HISTORIES {
        let root = tempfile::tempdir()?;
        let path = root.path().join("bank.db");
        let key = zeroize::Zeroizing::new([67; 32]);
        let org = OrgId::generate();
        {
            let db = Connection::open_in_memory()?;
            db.execute_batch(&predecessor(
                kind,
                false,
                include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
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
            if pass > 0 {
                installed(&db, &org, Some(kind))?;
            }
            if pass < 2 {
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
                tx.commit()?;
            }
        }
    }
    Ok(())
}

fn peers(db: &Connection, tenant: &TenantId, id: &str) -> Test {
    for tenant_id in [tenant.to_owned(), TenantId::generate()] {
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id,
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
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Peer','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
        let e = tax::query(db, &ctx, VIEW, &json!({"batchId":id}), 1)
            .err()
            .ok_or("foreign read")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        let call = provisional();
        let e = tax::command(db, &ctx, RECONCILE, &call.body, &call.idempotency, 1)
            .err()
            .ok_or("foreign write")?;
        assert_eq!((e.status, e.code.as_str()), (422, REJECTED));
    }
    Ok(())
}

fn denied<T>(result: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Test {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}
fn persisted(db: &Connection, org: &OrgId, done: bool) -> Test {
    counts(db, effects(org, done))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type=?2",
            [org.as_str(), RECONCILE],
            |r| r.get::<_, i64>(0)
        )?,
        if done { 4 } else { 1 }
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allocation_rollback_race_and_lost_response() -> Test {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let tenant: TenantId = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]).parse()?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    inspect(&dir, |db| {
        db.execute(seed::RUBLE, [])?;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Bank','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",[org.as_str(),tenant.as_str()])?;
        db.execute_batch(&fixtures::seed_ru_vat_sql(&org, &release, false)?)?;
        db.execute_batch(&seed::seed(&org)?)?;
        db.execute_batch("CREATE TRIGGER reject_fee BEFORE INSERT ON fin_entry_seal WHEN
            (SELECT count(*) FROM bnk_acquiring_slip s JOIN bnk_acquiring_receipt r ON r.org_id=s.org_id AND r.id=s.receipt_id AND r.batch_id=s.batch_id WHERE s.org_id=NEW.org_id)=2
            BEGIN SELECT RAISE(ABORT,'allocated fee'); END;")?;
        Ok(())
    })?;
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
    let core = reopen().await?;

    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new("tax.install_pack", "install", release.request),
        )?,
    )
    .await?;
    for call in malformed()? {
        denied(
            dispatch_command(&core, envelope(&org, call)?).await,
            422,
            INVALID,
        )?;
    }
    let id = dispatch_command(&core, envelope(&org, provisional())?)
        .await?
        .aggregate_id;
    let read = callbacks!(query, core);
    let view: Result<Value, String> = read(VIEW, json!({"batchId":id})).await;
    expect_view(&view?, &id, PROVISIONAL)?;
    denied(
        dispatch_command(&core, envelope(&org, finalize("race-a"))?).await,
        500,
        FAILURE,
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&dir, |db| {
        persisted(db, &org, false)?;
        db.execute_batch("DROP TRIGGER reject_fee")?;
        Ok(())
    })?;
    let core = reopen().await?;
    let hold = dispatch_command(&core, envelope(&org, ambiguous())?)
        .await?
        .aggregate_id;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let launch = |tag: &str| -> Test<_> {
        let start = Arc::clone(&barrier);
        let handle = core.clone();
        let cmd = envelope(&org, finalize(tag))?;
        Ok(tokio::spawn(async move {
            start.wait().await;
            dispatch_command(&handle, cmd).await
        }))
    };
    let (a, b) = tokio::join!(launch("race-a")?, launch("race-b")?);
    // Drop the second committed response without reading its receipt.
    let first = a??;
    drop(b??);
    assert!(!first.idempotency_replayed);
    assert_eq!(first.aggregate_id, id);
    denied(
        dispatch_command(&core, envelope(&org, changed("changed"))?).await,
        422,
        REJECTED,
    )?;
    denied(
        dispatch_command(&core, envelope(&org, changed("race-a"))?).await,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let lost: String = inspect(&dir, |db| {
        persisted(db, &org, true)?;
        installed(db, &org, None)?;
        peers(db, &tenant, &id)?;
        Ok(db.query_row("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key='metadata-contract-race-b'",[org.as_str()],|r|r.get(0))?)
    })?;
    assert_ne!(first.cmd_receipt_id, lost);
    for _ in 0..2 {
        let core = reopen().await?;
        for (tag, receipt) in [("race-b", &lost), ("race-a", &first.cmd_receipt_id)] {
            let replay = dispatch_command(&core, envelope(&org, finalize(tag))?).await?;
            assert!(replay.idempotency_replayed);
            assert_eq!(&replay.cmd_receipt_id, receipt);
            assert_eq!(replay.aggregate_id, id);
        }
        let read = callbacks!(query, core);
        for (batch, status) in [(&id, FINAL), (&hold, HOLD)] {
            let view: Result<Value, String> = read(VIEW, json!({"batchId":batch})).await;
            expect_view(&view?, batch, status)?;
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&dir, |db| persisted(db, &org, true))?;
    }
    inspect(&dir, |db| {
        db.execute(
            "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
            [org.as_str(), TenantId::generate().as_str()],
        )?;
        Ok(())
    })?;
    let core = reopen().await?;
    for call in [finalize("race-a"), provisional(), finalize("wrong")] {
        denied(
            dispatch_command(&core, envelope(&org, call)?).await,
            403,
            "aifina.authz.access_denied",
        )?;
    }
    denied(
        query_metadata(
            &core,
            VIEW.into(),
            canonicalize_jcs_string(&json!({"batchId":id}))?,
        )
        .await,
        403,
        "aifina.authz.access_denied",
    )?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&dir, |db| persisted(db, &org, true))
}

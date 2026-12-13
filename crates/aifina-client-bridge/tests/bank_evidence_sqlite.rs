//! Native statement ingestion, ledger reconciliation and durable unsigned orders.
#[path = "../../aifina-api/tests/support/bank_catalog.rs"]
mod bank_catalog;
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::{BANK_CONNECTOR, api::*};
use aifina_core::{OrgId, TenantId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    engines::bank::{payment_orders::VIEW, statement::TRANSACTIONS},
    rusqlite::{Connection, Transaction, TransactionBehavior, ffi},
};
use aifina_testkit::document_scenario::Call;
use bank_catalog::*;
use bank_day::*;
use journal_host::*;
use serde_json::{Value, json};
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";

fn inspect(dir: &str, work: impl FnOnce(&Connection) -> Check) -> Check {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| {
            let run = || -> Check {
                let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                work(&tx)?;
                tx.commit()?;
                Ok(())
            };
            run().map_err(|e| e.to_string())
        },
    )?)
}

fn catalog(db: &Connection) -> Check {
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
        let mut keys = db.prepare(
            "SELECT \"table\"||':'||group_concat(\"from\"||'='||\"to\",',' ORDER BY seq)
           FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1",
        )?;
        let actual = keys
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut expected = vec!["core_organization:org_id=id"];
        if name != "bnk_cat_rule" {
            expected.push("bnk_account:org_id=org_id,account_id=id");
        }
        if name == "bnk_statement_tx" {
            expected.extend([
                "bnk_statement_import:org_id=org_id,account_id=account_id,import_id=id",
                "fin_journal_entry:org_id=org_id,journal_entry_id=id",
            ]);
        }
        expected.sort();
        assert_eq!(actual, expected, "{name}");
        let mut indices=db.prepare("SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l.\"unique\"=1 GROUP BY l.name ORDER BY 1")?;
        let keys = indices
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let expected = unique_columns(name);
        assert_eq!(keys, expected, "{name}");
    }
    Ok(())
}
fn persisted(db: &Connection, org: &str) -> Check {
    catalog(db)?;
    for (name, n) in TABLES {
        let sql = format!("SELECT count(*) FROM {name} WHERE org_id=?1");
        assert_eq!(
            db.query_row(&sql, [org], |r| r.get::<_, i64>(0))?,
            n,
            "{name}"
        );
    }
    let audit: (i64, i64, i64, i64) = db.query_row(AUDIT, [org], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    assert_eq!(audit, (4, 1, 10, 8));
    let legs = db
        .prepare(POSTED)?
        .query_map([org], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(legs, EXPECT);
    reject_imports(db, org)?;
    for (sql, state) in CHECKS {
        let err = db.execute(sql, []).err().ok_or("accepted invalid write")?;
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(expected_code(state)),
            "{sql} {err}"
        );
    }
    Ok(())
}

fn reject_imports(db: &Connection, org: &str) -> Check {
    for (account, end, state) in BAD_IMPORTS {
        let err = db
            .execute(IMPORT_PROBE, [org, account, end])
            .err()
            .ok_or("accepted invalid import")?;
        assert_eq!(
            err.sqlite_error().map(|e| e.extended_code),
            Some(expected_code(state)),
            "{err}"
        );
    }
    Ok(())
}
fn expected_code(state: &str) -> i32 {
    if state == "23514" {
        ffi::SQLITE_CONSTRAINT_CHECK
    } else {
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY
    }
}

#[test]
fn populated_parent_upgrade() -> Check {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    let root = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([67; 32]);
    let path = root.path().join("books.db");
    let org = OrgId::generate();
    {
        let db = Connection::open_in_memory()?;
        let baseline =
            include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        let (before, tail) = baseline
            .split_once("-- Table: bnk_statement_import")
            .ok_or("import marker")?;
        let (_, after) = tail
            .split_once("-- Table: bnk_acquiring_batch")
            .ok_or("acquiring marker")?;
        db.execute_batch(before)?;
        db.execute_batch(after)?;
        db.execute_batch(&history(org.as_str(), TenantId::generate().as_str()))?;
        aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
            &db, &path, &key,
        )?;
    }
    for pass in 0..2 {
        let (mut db, _lock) = open_hardened_connection(
            &path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        for (name, _) in TABLES {
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name=?1",
                    [name],
                    |r| r.get::<_, i64>(0)
                )?,
                pass
            );
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
        tx.commit()?;
        catalog(&db)?;
        reject_imports(&db, org.as_str())?;
        assert_eq!(
            db.query_row(
                "SELECT account_20 FROM bnk_account WHERE id=?1 AND org_id=?2",
                [BANK, org.as_str()],
                |r| r.get::<_, String>(0)
            )?,
            ACCOUNT
        );
    }
    Ok(())
}

#[track_caller]
fn refused<T>(result: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let at = std::panic::Location::caller();
    let e = result
        .err()
        .ok_or_else(|| format!("unexpected acceptance, expected {code} at {at}"))?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    if code == INVALID {
        assert_eq!(e.r#type, "urn:aifina:problem:bank:payment-58n-invalid");
    }
    Ok(())
}

fn peer_reads(db: &Connection, sibling: &OrgId, other: &OrgId, tenant: &str) -> Check {
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
    use aifina_store_sqlite::adapters::tax;
    for (peer, owner) in [
        (sibling, TenantId::parse(tenant)?),
        (other, TenantId::generate()),
    ] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[peer.as_str(),owner.as_str()])?;
        let c = TenantCtx {
            org_id: peer.to_owned(),
            tenant_id: owner,
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        };
        assert_eq!(
            tax::query(db, &c, TRANSACTIONS, &json!({}), 1)?.data,
            json!([])
        );
        for (call, code) in [
            (file("foreign-file"), "aifina.bank.invalid_request"),
            (order(true), "aifina.treasury.earmarked_igk_violation"),
        ] {
            let e = tax::command(
                db,
                &c,
                call.key,
                &call.body,
                &call.idempotency,
                1_776_153_600_000,
            )
            .err()
            .ok_or("accepted peer bank write")?;
            assert_eq!((e.status, e.code.as_str()), (422, code), "{e}");
        }
        let e = tax::query(db, &c, VIEW, &json!({"orderId":ENP}), 1)
            .err()
            .ok_or("visible peer order")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.bank.payment_order_missing")
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_bank_day() -> Check {
    for mode in 0..3 {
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
        let (sql, install, opening) = seed(&org, false)?;
        inspect(&dir, |db| {
            catalog(db)?;
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')
            ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",[org.as_str(),&tenant])?;
            db.execute_batch(&sql)?;
            db.execute_batch("CREATE TRIGGER reject_import BEFORE INSERT ON local_cmd_receipt
            WHEN NEW.command_type='bank.statements.import_file' AND EXISTS (SELECT 1 FROM bnk_daily_balance WHERE org_id=NEW.org_id)
            BEGIN SELECT RAISE(ABORT,'bank precommit'); END;")?;
            Ok(())
        })?;
        let core = reopen().await?;
        dispatch_command(&core, envelope(&org, install)?).await?;
        refused(
            dispatch_command(&core, envelope(&org, file("morning"))?).await,
            500,
            "aifina.infra.sqlite_write_failed",
        )?;
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&dir, |db| {
            db.execute_batch("DROP TRIGGER reject_import")?;
            let n:i64=db.query_row("SELECT (SELECT count(*) FROM bnk_statement_import)+(SELECT count(*) FROM bnk_statement_tx)+(SELECT count(*) FROM bnk_daily_balance)+(SELECT count(*) FROM local_cmd_receipt WHERE command_type='bank.statements.import_file')",[],|r|r.get(0))?;
            assert_eq!(n, 2);
            Ok(())
        })?;
        let mut evidence = None;
        let mut ids = None;
        let peers = [OrgId::generate(), OrgId::generate()];
        for pass in 0..3 {
            let core = reopen().await?;
            let send = async |call: Call| -> Check<Receipt> {
                let r = dispatch_command(&core, envelope(&org, call)?).await?;
                Ok((r.cmd_receipt_id, r.idempotency_replayed))
            };
            let read = async |key: &str, v: Value| -> Check<Value> {
                Ok((callbacks!(query, core))(key, v).await?)
            };
            if pass == 0 {
                for call in edits() {
                    refused(
                        dispatch_command(&core, envelope(&org, call)?).await,
                        422,
                        INVALID,
                    )?;
                }
                let fetch = async |(call, proxy): Poll| -> Check {
                    BANK_CONNECTOR.scope(proxy, send(call)).await?;
                    Ok(())
                };
                let gap = async |call| {
                    refused(
                        dispatch_command(&core, envelope(&org, call)?).await,
                        409,
                        "aifina.ledger.period_close_blocked_by_bank_gap",
                    )
                };
                evidence = Some(exercise(&org, &opening, mode, send, fetch, gap, read).await?);
            } else if let Some(saved) = &evidence {
                saved.verify(send, read).await?;
                for peer in &peers {
                    for call in [order(true), file("morning")] {
                        refused(
                            dispatch_command(&core, envelope(peer, call)?).await,
                            403,
                            "aifina.auth.org_mismatch",
                        )?;
                    }
                }
            }
            shutdown_graceful(&core, 5000).await?;
            drop(core);
            inspect(&dir, |db| {
                persisted(db, org.as_str())?;
                check_ids(
                    &mut ids,
                    db.prepare(IDENTITIES)?
                        .query_map([org.as_str()], |row| row.get::<_, String>(0))?
                        .collect::<Result<Vec<_>, _>>()?,
                );
                if pass == 0 {
                    peer_reads(db, &peers[0], &peers[1], &tenant)?;
                }
                Ok(())
            })?;
        }
        inspect(&dir, |db| {
            db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                [org.as_str(), TenantId::generate().as_str()],
            )?;
            Ok(())
        })?;
        let core = reopen().await?;
        for call in [file("foreign"), file("morning"), order(false), order(true)] {
            refused(
                dispatch_command(&core, envelope(&org, call)?).await,
                403,
                "aifina.authz.access_denied",
            )?;
        }
        for (key, args) in [(VIEW, json!({"orderId":ENP})), (TRANSACTIONS, json!({}))] {
            refused(
                query_metadata(&core, key.into(), canonicalize_jcs_string(&args)?).await,
                403,
                "aifina.authz.access_denied",
            )?;
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&dir, |db| persisted(db, org.as_str()))?;
    }
    Ok(())
}

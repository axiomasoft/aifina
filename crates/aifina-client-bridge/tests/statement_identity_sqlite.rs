//! Statement replay and admission under the native writer seal.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Shared catalog also checks payment orders")]
#[path = "../../aifina-api/tests/support/bank_catalog.rs"]
mod bank_catalog;
#[expect(
    dead_code,
    reason = "Shared bank fixture also supplies payment-order cases"
)]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "../../aifina-api/tests/support/statement_contract.rs"]
mod contract;
#[path = "support/bank_database.rs"]
mod database;
#[expect(
    dead_code,
    reason = "Only the isolated signature verifier environment is needed"
)]
#[path = "../../aifina-api/tests/support/scenario_bank.rs"]
mod signed_host;
#[path = "../../aifina-api/tests/support/statement_storage.rs"]
mod storage;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "support/transaction_inspection.rs"]
mod transaction_inspection;

use aifina_client_bridge::{BANK_CONNECTOR, api::*};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::statement::TRANSACTIONS,
    rusqlite::{Connection, TransactionBehavior, ffi},
};
use aifina_testkit::document_scenario::Call;
use bank_catalog::*;
use bank_day::*;
use contract::*;
use database::*;
use journal_host::*;
use serde_json::{Value, json};
use storage::*;
use transaction_inspection::inspect;
const PASSWORD: &str = "StoreTesting#2026!";

fn owner(org: OrgId, tenant_id: TenantId) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
fn refused<T>(result: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let e = result.err().ok_or_else(|| format!("expected {code}"))?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    Ok(())
}

fn persisted(db: &Connection, org: &str, ids: &mut Option<Vec<String>>) -> Check {
    catalog(db)?;
    let names=db.prepare("SELECT name FROM pragma_index_list('bnk_statement_tx') WHERE origin='c' AND \"unique\"=1 ORDER BY 1")?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(names, INDEXES);
    let strings = |sql: &str| -> Check<Vec<String>> {
        Ok(db
            .prepare(sql)?
            .query_map([org], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    };
    for (name, n) in COUNTS {
        assert_eq!(
            db.query_row(
                &format!("SELECT count(*) FROM {name} WHERE org_id=?1"),
                [org],
                |r| r.get::<_, i64>(0)
            )?,
            n,
            "{name}"
        );
    }
    assert_eq!(
        db.query_row(AUDIT, [org], |r| Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?
        )))?,
        (4, 1, 10, 13)
    );
    assert_eq!(strings(POSTED)?, EXPECT);
    assert_eq!(strings(LINKS)?, EXPECT_LINKS);
    assert_eq!(db.query_row(EXPIRED, [org], |r| r.get::<_, i64>(0))?, 1);
    identities(ids, strings(IDENTITIES)?);
    reject_imports(db, org)?;
    for (sql, state) in violations() {
        let e = db.execute(sql, []).err().ok_or(sql)?;
        let expected = if state == "23505" {
            ffi::SQLITE_CONSTRAINT_UNIQUE
        } else {
            expected_code(state)
        };
        assert_eq!(
            e.sqlite_error().map(|e| e.extended_code),
            Some(expected),
            "{sql} {e}"
        );
    }
    db.execute_batch("SAVEPOINT mutable_ids")?;
    assert_eq!(db.execute(MUTABLE, [])?, 2);
    db.execute_batch("ROLLBACK TO mutable_ids; RELEASE mutable_ids")?;
    Ok(())
}

// Reuse both account IDs and the exact source digest inside a peer organization.
// Each account must resolve its own import and its own GL, with no inherited rule.
fn peer_import(db: &Connection, peer: &TenantCtx) -> Check {
    db.execute_batch("SAVEPOINT peer_import")?;
    db.execute_batch(&chart(&peer.org_id)?)?;
    let mut actor = peer.to_owned();
    let mut write = |call: Call| -> Check<Value> {
        actor.correlation_id = CommandReceiptId::generate();
        Ok(serde_json::from_str(&tax::command(
            db,
            &actor,
            call.key,
            &call.body,
            &call.idempotency,
            1_776_153_600_000,
        )?)?)
    };
    let imported = write(file("closing-evidence"))?;
    assert_eq!(
        imported["imports"].as_array().ok_or("peer imports")?.len(),
        2
    );
    let list = tax::query(db, peer, TRANSACTIONS, &json!({}), 1)?.data;
    let rows = list.as_array().ok_or("peer list")?;
    assert_eq!(rows.len(), 3);
    let twins: Vec<_> = rows
        .iter()
        .filter(|r| r["entry"]["amount"]["minor"] == "5000000")
        .collect();
    assert_eq!(twins.len(), 2);
    let org = peer.org_id.as_str();
    let facts:(i64,i64,i64)=db.query_row("SELECT
        (SELECT count(*) FROM bnk_statement_import WHERE org_id=?1),
        (SELECT count(*) FROM bnk_daily_balance WHERE org_id=?1 AND status='GAP_DETECTED' AND currency_code='RUB' AND gl_closing_minor=0),
        (SELECT count(*) FROM bnk_cat_rule WHERE org_id=?1)",[org],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(facts, (2, 2, 0));
    let unclassified = write(draft("no-rule", twins[0]))?;
    assert_eq!(unclassified["draft"].get("accountCode"), Some(&Value::Null));
    db.execute(r#"INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code)
        VALUES('pay_01J00000000000000000000001',?1,'supplier',60,'{"counterpartyInn":"7707083893"}','71.01')"#,[org])?;
    assert_eq!(
        write(draft("own-rule", twins[1]))?["draft"]["accountCode"],
        "71.01"
    );
    db.execute_batch("ROLLBACK TO peer_import; RELEASE peer_import")?;
    Ok(())
}

fn scope(db: &Connection, c: &TenantCtx, peers: &[TenantCtx]) -> Check {
    let target: String = db.query_row(OVERNIGHT, [c.org_id.as_str()], |r| r.get(0))?;
    assert_eq!(db.execute(RESTRICT, [c.org_id.as_str()])?, 1);
    for peer in peers {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[peer.org_id.as_str(),peer.tenant_id.as_str()])?;
        assert_eq!(
            tax::query(db, peer, TRANSACTIONS, &json!({}), 1)?.data,
            json!([])
        );
        for call in [file("foreign"), draft("foreign", &json!({"id":target}))] {
            let e = tax::command(
                db,
                peer,
                call.key,
                &call.body,
                &call.idempotency,
                1_776_153_600_000,
            )
            .err()
            .ok_or("foreign command")?;
            assert_eq!((e.status, e.code.as_str()), (422, INVALID_ROW));
        }
        peer_import(db, peer)?;
    }
    Ok(())
}

#[test]
fn encrypted_parent_upgrade() -> Check {
    populated_parent_upgrade()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sealed_statement_replay() -> Check {
    if !signed_host::child("sealed_statement_replay")? {
        return Ok(());
    }
    for mode in 0..3 {
        let (_root, dir, seal, org, init) = initialize().await?;
        shutdown_graceful(&init.core, 5000).await?;
        drop(init);
        let c = owner(
            org.clone(),
            TenantId::parse(&format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]))?,
        );
        let peers = [
            owner(OrgId::generate(), c.tenant_id.clone()),
            owner(OrgId::generate(), TenantId::generate()),
        ];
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
        let (sql, install, _) = seed(&org, false)?;
        inspect(&dir, |db| {
            catalog(db)?;
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
                VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",
                [org.as_str(),c.tenant_id.as_str()])?;
            db.execute_batch(&sql)?;
            db.execute_batch(&admission(&c, false)?)?;
            db.execute_batch("CREATE TRIGGER reject_second BEFORE INSERT ON bnk_statement_tx
                WHEN EXISTS (SELECT 1 FROM bnk_statement_tx WHERE org_id=NEW.org_id AND import_id=NEW.import_id)
                BEGIN SELECT RAISE(ABORT,'partial import'); END;")?;
            Ok(())
        })?;
        let core = reopen().await?;
        dispatch_command(&core, envelope(&org, install)?).await?;
        refused(
            dispatch_command(&core, envelope(&org, morning())?).await,
            500,
            "aifina.tax.storage_error",
        )?;
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&dir, |db| {
            db.execute_batch("DROP TRIGGER reject_second")?;
            assert_eq!(db.query_row("SELECT (SELECT count(*) FROM bnk_statement_import),(SELECT count(*) FROM bnk_statement_tx),
                (SELECT count(*) FROM bnk_daily_balance),(SELECT count(*) FROM local_cmd_receipt WHERE command_type='bank.statements.import_file')",
                [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?,(1,1,0,0));
            Ok(())
        })?;
        let mut saved = None;
        let mut ids = None;
        for pass in 0..4 {
            let core = reopen().await?;
            let send = async |call: Call| -> Check<Receipt> {
                let r = dispatch_command(&core, envelope(&org, call)?).await?;
                Ok((r.cmd_receipt_id, r.idempotency_replayed))
            };
            let read = async |key: &str, v: Value| -> Check<Value> {
                Ok((callbacks!(query, core))(key, v).await?)
            };
            let reject = async |call: Call, status, code| {
                refused(
                    dispatch_command(&core, envelope(&org, call)?).await,
                    status,
                    code,
                )
            };
            if pass == 0 {
                let fetch = async |(call, proxy): Poll| -> Check {
                    BANK_CONNECTOR.scope(proxy, send(call)).await?;
                    Ok(())
                };
                saved = Some(exercise_identity(&org, mode, send, fetch, read, reject).await?);
            } else {
                let replay = saved.as_mut().ok_or("missing receipts")?;
                if pass == 1 {
                    replay.finish(&org, send, read).await?;
                } else {
                    replay.verify(send, read).await?;
                    let rows = read(TRANSACTIONS, json!({})).await?;
                    reject(
                        draft("restricted", lookup(&rows, "overnight")?),
                        422,
                        RESTRICTED,
                    )
                    .await?;
                    for peer in &peers {
                        refused(
                            dispatch_command(&core, envelope(&peer.org_id, morning())?).await,
                            403,
                            "aifina.auth.org_mismatch",
                        )?;
                    }
                }
            }
            shutdown_graceful(&core, 5000).await?;
            drop(core);
            inspect(&dir, |db| {
                if pass == 0 {
                    assert_eq!(
                        db.query_row(MISSING_CREDIT, [org.as_str()], |r| r.get::<_, i64>(0))?,
                        1
                    );
                } else {
                    persisted(db, org.as_str(), &mut ids)?;
                    if pass == 1 {
                        scope(db, &c, &peers)?;
                    }
                }
                Ok(())
            })?;
        }
        inspect(&dir, |db| {
            db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                [org.as_str(), peers[1].tenant_id.as_str()],
            )?;
            Ok(())
        })?;
        let core = reopen().await?;
        for call in [file("foreign"), morning()] {
            refused(
                dispatch_command(&core, envelope(&org, call)?).await,
                403,
                "aifina.authz.access_denied",
            )?;
        }
        refused(
            query_metadata(&core, TRANSACTIONS.into(), "{}".into()).await,
            403,
            "aifina.authz.access_denied",
        )?;
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&dir, |db| persisted(db, org.as_str(), &mut ids))?;
    }
    Ok(())
}

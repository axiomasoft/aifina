//! Restart the encrypted native writer across uncertain unsigned delivery.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Reuse deployed bank index expectations")]
#[path = "../../aifina-api/tests/support/bank_catalog.rs"]
mod bank_catalog;
#[expect(dead_code, reason = "Only the saved order and bank seed are needed")]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "../../aifina-api/tests/support/payment_delivery.rs"]
mod delivery;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[expect(
    dead_code,
    reason = "Use the general signing helper without the filing wrapper"
)]
#[path = "support/filing_factor.rs"]
mod filing_factor;
#[expect(
    dead_code,
    reason = "Only the deployed table and populated parent are needed"
)]
#[path = "../../aifina-store-sqlite/tests/support/payment_shapes.rs"]
mod shapes;
use aifina_client_bridge::{BANK_CONNECTOR, api::*};
use aifina_core::{OrgId, TenantId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::{payment_orders::VIEW, statement::TRANSACTIONS, storage::DRAFT},
    rusqlite::{Connection, Transaction, TransactionBehavior, ffi},
};
use aifina_testkit::document_scenario::Call;
use bank_day::{Check, ENP, order};
use delivery::*;
use journal_host::*;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::SeqCst},
};
type TestResult<T = ()> = Check<T>;
const PASSWORD: &str = "StoreTesting#2026!";

fn inspect<T>(dir: &str, f: impl FnOnce(&Connection) -> Check<T>) -> Check<T> {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| {
            let run = || -> Check<T> {
                let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                let result = f(&tx)?;
                tx.commit()?;
                Ok(result)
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
    for (name, parent) in TABLES {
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
        let fk = strings(
            "SELECT [table]||':'||group_concat([from]||'='||[to],',' ORDER BY seq) FROM pragma_foreign_key_list(?1) GROUP BY id ORDER BY 1",
        )?;
        let source = if parent == "bnk_account" {
            "account_id"
        } else {
            "connection_id"
        };
        let mut keys = vec![
            format!("{parent}:org_id=org_id,{source}=id"),
            "core_organization:org_id=id".into(),
        ];
        if name == "bnk_statement_tx" {
            keys.extend([
                "bnk_statement_import:org_id=org_id,account_id=account_id,import_id=id".into(),
                "fin_journal_entry:org_id=org_id,journal_entry_id=id".into(),
            ]);
        }
        keys.sort();
        assert_eq!(fk, keys, "{name}");
        assert_eq!(
            strings(
                "SELECT group_concat(i.name,',' ORDER BY i.seqno) FROM pragma_index_list(?1) l JOIN pragma_index_info(l.name) i WHERE l.[unique]=1 GROUP BY l.name ORDER BY 1"
            )?,
            unique_columns(name)
        );
    }
    Ok(())
}
fn reject(db: &Connection, sql: &str, code: &str) -> Check {
    let e = db.execute(sql, []).err().ok_or(sql.to_string())?;
    let want = if code == "23503" {
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY
    } else {
        ffi::SQLITE_CONSTRAINT_CHECK
    };
    assert_eq!(
        e.sqlite_error().map(|e| e.extended_code),
        Some(want),
        "{sql} {e}"
    );
    Ok(())
}
#[test]
fn encrypted_populated_install() -> Check {
    use aifina_store_sqlite::{
        adapters::apply_data_plane_migrations,
        standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    };
    for old in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("orders.db");
        let key = zeroize::Zeroizing::new([9; 32]);
        let open = || {
            open_hardened_connection(
                &path,
                &key,
                false,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )
        };
        let baseline =
            include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        let (before, tail) = baseline
            .split_once("-- Table: bnk_payment_order_58n")
            .ok_or("order")?;
        let (_, after) = tail
            .split_once("-- Table: bnk_acquiring_batch")
            .ok_or("end")?;
        {
            let mut db = Connection::open_in_memory()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(before)?;
            tx.execute_batch(after)?;
            tx.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[shapes::ORG,shapes::TENANT])?;
            tx.execute_batch(&bank_day::parents(shapes::ORG))?;
            if old {
                tx.execute_batch(&shapes::predecessor(include_bytes!(
                    "../../aifina-store-sqlite/sql/finbridge/tests/installed_receipts.zip"
                ))?)?;
                tx.execute(shapes::INSERT, [])?;
            }
            tx.commit()?;
            aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
                &db, &path, &key,
            )?;
        }
        for pass in 0..2 {
            let (mut db, _lock) = open()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            apply_data_plane_migrations(&tx)?;
            if !old && pass == 0 {
                tx.execute(shapes::INSERT, [])?;
            }
            catalog(&tx)?;
            assert_eq!(
                tx.query_row(shapes::PRESERVED, [], |r| r.get::<_, i64>(0))?,
                1
            );
            for (sql, code) in &CHECKS[..4] {
                reject(&tx, sql, code)?;
            }
            tx.commit()?;
        }
    }
    Ok(())
}
fn peers(db: &Connection, tenant: &str) -> Check {
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
    for tenant_id in [TenantId::parse(tenant)?, TenantId::generate()] {
        let c = TenantCtx {
            tenant_id,
            org_id: OrgId::generate(),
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
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
        assert_eq!(
            tax::query(db, &c, TRANSACTIONS, &json!({}), 1)?.data,
            json!([])
        );
        let e = tax::query(db, &c, VIEW, &json!({"orderId":ENP}), 1)
            .err()
            .ok_or("visible order")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.bank.payment_order_missing")
        );
        for call in [
            Call::new(DRAFT, KEY, json!({"orderId":ENP})),
            poll("foreign"),
        ] {
            let e = tax::command(db, &c, call.key, &call.body, &call.idempotency, 1)
                .err()
                .ok_or("foreign command")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                if call.key == DRAFT {
                    (404, "aifina.bank.payment_order_missing")
                } else {
                    (422, "aifina.bank.invalid_request")
                }
            );
        }
    }
    Ok(())
}

fn denied<T>(result: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check {
    let e = result
        .err()
        .ok_or_else(|| format!("accepted instead of {code}"))?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_unsigned_delivery() -> Check {
    if filing_factor::isolated("encrypted_unsigned_delivery")? {
        return Ok(());
    }
    let (_root, dir, seal, org, init) = initialize().await?;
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
    let tenant = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]);
    let (sql, install) = inputs(&org, false)?;
    inspect(&dir, |db| {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",[org.as_str(),&tenant])?;
        db.execute_batch(&sql)?;
        catalog(db)?;
        db.execute_batch("CREATE TRIGGER stop_export BEFORE INSERT ON local_cmd_receipt WHEN NEW.command_type='bank.push_payment_order_draft' BEGIN SELECT RAISE(ABORT,'before commit'); END;")?;
        Ok(())
    })?;
    let (path, snapshot) = registry(
        Path::new(&std::env::var("AIFINA_BANK_PREFLIGHT_DIR")?),
        &org,
    )?;
    std::fs::write(path, canonicalize_jcs_bytes(&snapshot)?)?;
    let bank = Arc::new(Gateway::default());
    let online = async |core: &_, env| {
        BANK_CONNECTOR
            .scope(Arc::new(bank.proxy()), dispatch_command(core, env))
            .await
    };
    let core = open().await?;
    dispatch_command(&core, envelope(&org, install)?).await?;
    let saved = dispatch_command(&core, envelope(&org, order(true))?).await?;
    assert_eq!(saved.aggregate_id, ENP);
    let at = jiff::Timestamp::now().as_second();
    let approve = |amount: &str, currency: &str, issued: i64| {
        filing_factor::approved_call(
            &org,
            Call::new(
                DRAFT,
                KEY,
                json!({"orderId":ENP,"payeeAccount20":DEST,"amount":{"minor":amount,"currency":currency},"approvalIssuedAt":issued}),
            ),
            "bank.draft.push_unsigned",
        )
    };
    for (amount, currency, time) in [
        ("1250050", "RUB", at - 301),
        ("1250049", "RUB", at),
        ("1250051", "RUB", at),
        ("1250050", "USD", at),
    ] {
        denied(
            online(&core, approve(amount, currency, time)?).await,
            403,
            AUTH,
        )?;
    }
    let signed = approve("1250050", "RUB", at)?;
    let mut bad = signed.to_owned();
    bad.actor_proof = None;
    denied(online(&core, bad).await, 403, AUTH)?;
    let mut forged = signed.to_owned();
    forged.actor_proof.as_mut().ok_or("proof")?.signature_b64 = "AA".into();
    denied(online(&core, forged).await, 403, AUTH)?;
    denied(
        online(&core, signed.to_owned()).await,
        500,
        "aifina.infra.sqlite_write_failed",
    )?;
    close(core).await?;
    inspect(&dir, |db| {
        db.execute_batch("DROP TRIGGER stop_export")?;
        assert_eq!(db.query_row("SELECT count(*) FROM bnk_payment_order_58n WHERE state='DRAFT' AND NOT EXISTS(SELECT 1 FROM bnk_sync_job) AND NOT EXISTS(SELECT 1 FROM local_cmd_receipt WHERE command_type='bank.push_payment_order_draft')",[],|r|r.get::<_,i64>(0))?,1);
        Ok(())
    })?;
    assert_eq!(bank.uploads.load(SeqCst), 0);
    bank.lose_ack.store(true, SeqCst);
    let core = open().await?;
    denied(
        online(&core, signed.to_owned()).await,
        502,
        "aifina.bank.upstream",
    )?;
    close(core).await?;
    let audit = |exported, rows, paid: Option<&str>| {
        inspect(&dir, |db| {
            catalog(db)?;
            let values = db.query_row(AUDIT, [org.as_str()], |r| {
                (0..14)
                    .map(|i| {
                        if (5..11).contains(&i) {
                            r.get::<_, i64>(i).map(|n| n.to_string())
                        } else {
                            r.get(i)
                        }
                    })
                    .collect::<Result<Vec<String>, _>>()
            })?;
            check_audit(values, exported, rows, paid)?;
            for (sql, code) in CHECKS {
                reject(db, sql, code)?;
            }
            Ok(db.query_row("SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=?1 AND command_type='bank.push_payment_order_draft'",[org.as_str()],|r|r.get::<_,String>(0))?)
        })
    };
    let receipt = audit(false, 1, None)?;
    let core = open().await?;
    bank.mismatch.store(true, SeqCst);
    denied(
        online(&core, signed.to_owned()).await,
        502,
        "aifina.bank.upstream",
    )?;
    close(core).await?;
    assert_eq!(audit(false, 1, None)?, receipt);
    bank.mismatch.store(false, SeqCst);
    let core = open().await?;
    let replay = online(&core, signed.to_owned()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, receipt);
    close(core).await?;
    assert_eq!(audit(true, 1, None)?, receipt);
    let core = open().await?;
    let view: Value = (callbacks!(query, core))(VIEW, json!({"orderId":ENP})).await?;
    assert_eq!(view["externalDraftId"], "external-42");
    for key in ["paid", "duplicate"] {
        online(&core, envelope(&org, poll(key))?).await?;
    }
    let rows: Value = (callbacks!(query, core))(TRANSACTIONS, json!({})).await?;
    for key in ["hold", "unmatched"] {
        denied(
            dispatch_command(&core, envelope(&org, settle(key, movement(&rows, key)?))?).await,
            422,
            "aifina.validation.invalid_payload",
        )?;
    }
    close(core).await?;
    assert_eq!(audit(true, 4, None)?, receipt);
    let core = open().await?;
    let id = movement(&rows, "external-42")?;
    for key in ["allocate", "repeat"] {
        dispatch_command(&core, envelope(&org, settle(key, id))?).await?;
    }
    close(core).await?;
    assert_eq!(audit(true, 4, Some(id))?, receipt);
    inspect(&dir, |db| {
        peers(db, &tenant)?;
        db.execute(
            "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
            [org.as_str(), TenantId::generate().as_str()],
        )?;
        Ok(())
    })?;
    let core = open().await?;
    denied(
        online(&core, signed).await,
        403,
        "aifina.authz.access_denied",
    )?;
    denied(
        query_metadata(
            &core,
            VIEW.into(),
            canonicalize_jcs_string(&json!({"orderId":ENP}))?,
        )
        .await,
        403,
        "aifina.authz.access_denied",
    )?;
    close(core).await?;
    assert_eq!(bank.uploads.load(SeqCst), 1);
    assert_eq!(bank.lookups.load(SeqCst), 2);
    Ok(())
}

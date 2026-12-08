//! Signed release, savepoint refusal and reversal on a reopened encrypted store.
#[path = "../../aifina-testkit/tests/support/tax_guards.rs"]
mod tax_guards;
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::{
    document_scenario::Call,
    tax_bundle::{catalog_sql, release},
    tax_scenario,
};
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use encrypted_connection::with_encrypted_conn;
use journal_host::*;
const PASSWORD: &str = "StoreTesting#2026!";
#[tokio::test]
async fn tax_survives_encrypted_restart() -> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    let at = jiff::Timestamp::now().as_second();
    let future = aifina_testkit::tax_bundle::dated_release(at, 3, 201, "2026-03-08", 2)?;
    let newer = release(at, 4, 101)?;
    let (valid, bad) = (release(at, 1, 101)?, release(at, 2, 102)?);
    let path = root.path().join("store");
    with_encrypted_conn(&path, |conn| {
        conn.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()]).map_err(|e|e.to_string())?;
        conn.execute_batch(&tax_scenario::failure_trigger(false))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(&catalog_sql(&org, &[&valid, &bad, &future, &newer])?)
            .map_err(|e| e.to_string())
    })?;
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    };
    let core = reopen().await?;
    let evidence = tax_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &valid,
        &bad,
    )
    .await?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    with_encrypted_conn(&path, |conn| {
        assert_eq!(
            conn.execute(tax_scenario::SEAL, [])
                .map_err(|e| e.to_string())?,
            1
        );
        for statement in tax_guards::IMMUTABLE {
            let error = conn
                .execute(statement, [])
                .err()
                .ok_or_else(|| statement.to_string())?;
            if statement.starts_with("INSERT INTO tax_ledger_entry") {
                assert!(
                    error.to_string().contains("aifina.tax.period_locked"),
                    "{error}"
                );
            }
        }
        Ok(())
    })?;
    let core = reopen().await?;
    let mut write = callbacks!(dispatch, core, org);
    write(evidence.late_correction()).await?;
    assert_eq!(write(evidence.replay_return()).await?.0, evidence.snapshot);
    assert_eq!(
        write(evidence.commit.clone()).await?,
        (evidence.event.clone(), true)
    );
    tax_scenario::refused(&mut write, evidence.refused.clone()).await?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    with_encrypted_conn(&path, |conn| {
        let audit = conn
            .query_row(tax_scenario::AUDIT, [], |r| {
                Ok([
                    r.get::<_, i64>("active")?,
                    r.get("rules")?,
                    r.get("refused")?,
                    r.get("events")?,
                    r.get("tags")?,
                    r.get("balance")?,
                ])
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(audit, [1, 1, 1, 3, 3, 0]);
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) AS n FROM pragma_foreign_key_check",
                [],
                |r| r.get::<_, i64>("n")
            )
            .map_err(|e| e.to_string())?,
            0
        );
        Ok(())
    })?;
    let core = reopen().await?;
    tax_scenario::future_amendment(
        &evidence,
        &future,
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    )
    .await?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let sk = aifina_testkit::license::write_test_axlic_keys(&path)?;
    let core = reopen().await?;
    let raw = aifina_testkit::license::signed_license_until(&sk, 2, "2026-02-01T00:00:00Z")?;
    dispatch_command(&core, license_envelope(&org, "expired-entitlement", raw)?)
        .await
        .map_err(|e| e.to_string())?;
    let snapshot = tax_scenario::expired(
        &evidence,
        &newer,
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    )
    .await?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    with_encrypted_conn(&path, |conn| {
        assert!(
            conn.query_row(
                "SELECT exported_stale_pack FROM tax_return_snapshot WHERE id=?1",
                [snapshot],
                |r| r.get::<_, bool>("exported_stale_pack")
            )
            .map_err(|e| e.to_string())?
        );
        Ok(())
    })?;
    Ok(())
}

#[test]
fn upgrade_preserves_historical_ids_and_foreign_keys() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_store_sqlite::{
        adapters::tax,
        rusqlite::TransactionBehavior,
        standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    };
    use aifina_testkit::tax_history;
    let dir = tempfile::tempdir()?;
    let (mut conn, _lock) = open_hardened_connection(
        &dir.path().join("old.aifina"),
        &zeroize::Zeroizing::new([7; 32]),
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )?;
    conn.execute_batch(&tax_history::schema(false)?)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.commit()?;
    let evidence = |db: &aifina_store_sqlite::rusqlite::Connection| {
        db.prepare(tax_history::EVIDENCE)?
            .query_map([], |r| r.get::<_, String>("evidence"))?
            .collect::<Result<Vec<_>, _>>()
    };
    let old = evidence(&conn)?;
    assert_eq!(old.len(), 2);
    for _ in 0..2 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tax::migrate(&tx)?;
        assert_eq!(evidence(&tx)?, old);
        let fk:i64=tx.query_row("SELECT COUNT(*) AS n FROM pragma_foreign_key_list('tax_ledger_entry') WHERE \"table\"='tax_rule' AND ((\"from\"='org_id' AND \"to\"='org_id') OR (\"from\"='rule_id' AND \"to\"='id'))",[],|r|r.get("n"))?;
        assert_eq!(fk, 2);
        let invalid: i64 = tx.query_row(
            "SELECT COUNT(*) AS n FROM pragma_foreign_key_check",
            [],
            |r| r.get("n"),
        )?;
        assert_eq!(invalid, 0);
        tx.commit()?;
    }
    Ok(())
}

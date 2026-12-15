//! Signed release, savepoint refusal and reversal on a reopened encrypted store.
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::tax_guards;
use aifina_testkit::{document_scenario::Call, tax_reconcile::PackSet, tax_scenario};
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
    let close_core = async |core| {
        shutdown_graceful(&core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        drop(core);
        Ok::<(), String>(())
    };
    let (root, dir, seal, org, init) = initialize().await?;
    close_core(init.core).await?;
    let packs = PackSet::build(jiff::Timestamp::now().as_second())?;
    let path = root.path().join("store");
    with_encrypted_conn(&path, |conn| {
        conn.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()]).map_err(|e|e.to_string())?;
        conn.execute_batch(&tax_scenario::failure_trigger(false))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(&packs.catalog(&org)?)
            .map_err(|e| e.to_string())
    })?;
    let cred = KeystoreUnlockCredential::master_password(PASSWORD.into(), false);
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            cred.clone(),
            seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    };
    let core = reopen().await?;
    let evidence = tax_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &packs.valid,
        &packs.bad,
        "[500] aifina.tax.storage_error: Internal server error",
    )
    .await?;
    close_core(core).await?;
    with_encrypted_conn(&path, |conn| {
        assert_eq!(
            conn.execute(tax_scenario::SEAL, [])
                .map_err(|e| e.to_string())?,
            1
        );
        for s in tax_guards::IMMUTABLE {
            let err = conn.execute(s, []).err().ok_or_else(|| s.to_string())?;
            if s.starts_with("INSERT INTO tax_ledger_entry") {
                assert!(
                    err.to_string().contains("aifina.tax.period_locked"),
                    "{err}"
                );
            }
        }
        Ok(())
    })?;
    let core = reopen().await?;
    let mut write = callbacks!(dispatch, core, org);
    write(evidence.late_correction()).await?;
    let locked: Result<_, String> = write(Call::new(
        "tax.commit",
        "locked-commit",
        evidence.commit.body.clone(),
    ))
    .await;
    assert!(
        matches!(locked, Err(ref e) if e.contains("aifina.tax.period_locked")),
        "{locked:?}"
    );
    let foreign_org = aifina_core::OrgId::generate();
    assert!(
        dispatch_command(&core, envelope(&foreign_org, evidence.commit.clone())?)
            .await
            .is_err()
    );
    assert_eq!(write(evidence.replay_return()).await?.0, evidence.snapshot);
    assert_eq!(
        write(evidence.commit.clone()).await?,
        (evidence.event.clone(), true)
    );
    tax_scenario::refused(&mut write, evidence.refused.clone()).await?;
    close_core(core).await?;
    with_encrypted_conn(&path, |conn| {
        let audit = conn
            .query_row(tax_scenario::AUDIT, [], |r| {
                Ok([
                    r.get::<_, i64>("active")?,
                    r.get("rules")?,
                    r.get("refused")?,
                    r.get("events")?,
                    r.get("tags")?,
                    r.get("prov")?,
                    r.get("classified")?,
                    r.get("balance")?,
                ])
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(audit, [1, 3, 1, 7, 9, 1, 8, 0]);
        const CHILD: &str = "tax_ledger_entry tax_entry_tag tax_threshold_state tax_return_file tax_control_finding tax_amendment_proposal";
        for t in CHILD.split_whitespace() {
            let q = format!(
                "SELECT (SELECT COUNT(*) FROM {t} WHERE org_id=?1) AS a, (SELECT COUNT(*) FROM {t} WHERE org_id=?2) AS b"
            );
            let (own, other): (i64, i64) = conn
                .query_row(&q, [org.as_str(), foreign_org.as_str()], |r| {
                    Ok((r.get("a")?, r.get("b")?))
                })
                .map_err(|e| e.to_string())?;
            assert!(own > 0 && other == 0, "{t}: own={own} other={other}");
        }
        let fks: i64 = conn
            .query_row(
                "SELECT COUNT(*) AS n FROM pragma_foreign_key_check",
                [],
                |r| r.get("n"),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(fks, 0);
        Ok(())
    })?;
    let core = reopen().await?;
    let (wr, rd) = (callbacks!(dispatch, core, org), callbacks!(query, core));
    let ov_snap = aifina_testkit::tax_reconcile::exercise_coverage_and_overlays(
        &packs.overlays,
        &evidence.unit,
        wr,
        rd,
    )
    .await?;
    tax_scenario::future_amendment(
        &evidence,
        &packs.future,
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    )
    .await?;
    close_core(core).await?;
    with_encrypted_conn(&path, |conn| {
        let jcs: String = conn
            .query_row(
                "SELECT regional_overlays_jcs FROM tax_return_snapshot WHERE org_id=?1 AND id=?2",
                [org.as_str(), ov_snap.as_str()],
                |r| r.get("regional_overlays_jcs"),
            )
            .map_err(|e| e.to_string())?;
        assert!(jcs.contains("\"reg_exempt\""), "{jcs}");
        Ok(())
    })?;
    let sk = aifina_testkit::license::write_test_axlic_keys(&path)?;
    let core = reopen().await?;
    let raw = aifina_testkit::license::signed_license_until(&sk, 2, "2026-02-01T00:00:00Z")?;
    dispatch_command(&core, license_envelope(&org, "expired-entitlement", raw)?)
        .await
        .map_err(|e| e.to_string())?;
    let snapshot = tax_scenario::expired(
        &evidence,
        &packs.newer,
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    )
    .await?;
    close_core(core).await?;
    with_encrypted_conn(&path, |conn| {
        let stale: bool = conn
            .query_row(
                "SELECT exported_stale_pack FROM tax_return_snapshot WHERE id=?1",
                [snapshot],
                |r| r.get("exported_stale_pack"),
            )
            .map_err(|e| e.to_string())?;
        assert!(stale);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn upgrade_preserves_historical_ids_and_foreign_keys() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    use aifina_store_sqlite::{adapters::tax, rusqlite::TransactionBehavior};
    use aifina_testkit::tax_history;
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([7; 32]);
    let (mut conn, _lock) = open_hardened_connection(
        &dir.path().join("old.aifina"),
        &key,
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
    let meta_sql = format!(
        "SELECT (SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN {}) AS t, (SELECT COUNT(*) FROM sqlite_schema WHERE type='index' AND name IN ('idx_tax_rule_bitemp','idx_tax_ledger_period','idx_tax_tag_agg')) AS i, (SELECT COUNT(*) FROM pragma_table_info('tax_rule') WHERE name='rounding_mode' AND dflt_value IS NOT NULL) AS d, (SELECT COUNT(*) FROM pragma_foreign_key_check) AS fk",
        tax_scenario::TAX_TABLES_15
    );
    for _ in 0..2 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tax::migrate(&tx)?;
        assert_eq!(evidence(&tx)?, old);
        let counts: (i64, i64, i64, i64) = tx.query_row(&meta_sql, [], |r| {
            Ok((r.get("t")?, r.get("i")?, r.get("d")?, r.get("fk")?))
        })?;
        assert_eq!(counts, (15, 3, 0, 0));
        for (tbl, parent, col) in [
            ("tax_ledger_entry", "tax_rule", "rule_id"),
            ("tax_entry_tag", "tax_ledger_entry", "ledger_entry_id"),
            ("tax_period_lock", "tax_filing_unit", "filing_unit_id"),
            ("tax_event", "tax_filing_unit", "filing_unit_id"),
            ("tax_return_snapshot", "tax_pack_install", "pack_id"),
            ("tax_amendment_proposal", "tax_event", "event_id"),
        ] {
            let sql = format!(
                "SELECT COUNT(*) AS n FROM pragma_foreign_key_list('{tbl}') WHERE \"table\"='{parent}' AND ((\"from\"='org_id' AND \"to\"='org_id') OR (\"from\"='{col}' AND \"to\"='id'))"
            );
            assert_eq!(
                tx.query_row(&sql, [], |r| r.get::<_, i64>("n"))?,
                2,
                "{tbl}->{parent}"
            );
        }
        tx.commit()?;
    }
    Ok(())
}

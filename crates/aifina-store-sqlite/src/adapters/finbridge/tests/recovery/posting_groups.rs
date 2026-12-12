use super::*;
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};

const GROUP: &str = "finbridge_fact_posting_group";

#[tokio::test]
async fn deployed_primary_groups_survive_two_writer_upgrades_with_secondary_membership()
-> TestResult {
    upgrade(false).await
}

#[tokio::test]
async fn deployed_conflicting_primary_groups_roll_back_the_writer_upgrade() -> TestResult {
    upgrade(true).await
}

async fn upgrade(conflict: bool) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("receipts.db");
    let owner = ctx();
    let cdc = crate::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
    let ddl = installed::baseline(
        include_bytes!("../../../../../sql/finbridge/tests/installed_receipts.zip"),
        "ebe339703729345defe3f43c23c4bddc4e45383a2dfe67f0e2fc13bc181f696a",
    )?;
    assert!(!ddl.contains(GROUP));
    let deployed = Connection::open_in_memory()?;
    deployed.execute_batch(&ddl)?;
    crate::adapters::schema_upgrade::install_predecessor_cdc(&deployed)?;
    crate::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
        &deployed,
        &path,
        &Zeroizing::new([61; 32]),
    )?;
    let (fact, _, _) = signed_fact(&owner, 2)?;
    let reference = &fact.details().source_fact_ref;
    let cursor = fact.details().cursor_seq;
    let (mut original, old_objects, old_fks, primary, secondary, peer) = {
        let host = open_books(&path)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        organization(db, &owner)?;
        seed_sqlite_org_authority_and_epoch(
            db,
            owner.org_id.as_str(),
            1,
            "local",
            "local",
            1,
            100,
        )?;
        db.execute("UPDATE sys_org_local_epoch SET cdc_capture_on=1", [])?;
        installed::seed(&tx, &owner).await?;
        let mut store = storage(&tx, &owner).await?;
        let stream = store.subscription(&binding()).await?;
        let primary = store.provenance(reference, cursor, 1).await?.pop().unwrap();
        let secondary = sealed_posting(db, &owner)?;
        let (_, other_group, _) = sealed_posting(db, &owner)?;
        let peer = installed::seed_receipt(
            &tx,
            &owner,
            &stream,
            0,
            if conflict {
                &primary["posting_group_id"]
            } else {
                &other_group
            },
        )
        .await?;
        let result = (
            installed::data(db, &["finbridge_economic_identity"], !conflict)?,
            objects(db)?,
            installed::foreign_keys(db, "")?,
            primary,
            secondary,
            peer,
        );
        drop(store);
        tx.commit()?;
        result
    };
    if conflict {
        {
            let host = open_books(&path)?;
            let tx = host.begin_immediate_write().await?;
            let err = crate::adapters::apply_data_plane_migrations(tx.conn()?).unwrap_err();
            assert!(
                err.to_string().contains("ERR_WORM_IMMUTABLE")
                    || err.to_string().contains("UNIQUE constraint failed"),
                "{err}"
            );
        }
        let host = open_books(&path)?;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(objects(tx.conn()?)?, old_objects);
        assert_eq!(
            installed::data(tx.conn()?, &["finbridge_economic_identity"], false)?,
            original
        );
        verify_sqlite_foreign_keys(tx.conn()?)?;
        return Ok(());
    }

    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(BASELINE)?;
    fresh.execute_batch(cdc)?;
    let expected = expected_objects(&fresh, &[GROUP])?;
    let (entry, group, line) = secondary;
    for run in 1..=2 {
        let host = open_books(&path)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        crate::adapters::apply_data_plane_migrations(db)?;
        assert_eq!(objects(db)?, expected);
        assert_eq!(
            installed::data(db, &["finbridge_economic_identity"], false)?,
            original
        );
        assert_eq!(installed::foreign_keys(db, "")?, old_fks);
        verify_sqlite_foreign_keys(db)?;
        let matches: i64 = db.query_row("SELECT count(*) FROM finbridge_inbox_fact f
            JOIN finbridge_fact_posting_group m USING (id,tenant_id,org_id,source_fact_ref,posting_group_id)", [], |r| r.get(0))?;
        assert_eq!(matches, 2);
        let count = || {
            db.query_row(
                "SELECT count(*) FROM finbridge_fact_posting_group",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        assert_eq!(count()?, run + 1);
        let mut store = storage(&tx, &owner).await?;
        if run == 1 {
            assert_eq!(
                store.provenance(reference, cursor, 1).await?.as_slice(),
                std::slice::from_ref(&primary)
            );
            assert!(
                store
                    .record_line(reference, &line, None, cursor, 1)
                    .await
                    .is_err()
            );
            let posting = posting_result(db, &owner, &group)?;
            store.bind_posting_group(&fact, &posting).await?;
            store.bind_posting_group(&fact, &posting).await?;
            store.record_line(reference, &line, None, cursor, 1).await?;
            assert!(store.bind_posting_group(&peer, &posting).await.is_err());
            assert!(
                store
                    .bind_posting_group(
                        &peer,
                        &posting_result(db, &owner, &primary["posting_group_id"])?
                    )
                    .await
                    .is_err()
            );
            let wrong_org = ctx();
            let foreign = signed_fact(&wrong_org, 2)?.0;
            assert!(store.bind_posting_group(&foreign, &posting).await.is_err());
            let wrong_tenant = TenantCtx {
                tenant_id: TenantId::generate(),
                ..owner.clone()
            };
            assert!(storage(&tx, &wrong_tenant).await.is_err());
            reject_unsealed(db, &mut store, &owner, &fact).await?;
            assert!(db.execute("INSERT OR REPLACE INTO finbridge_fact_posting_group SELECT * FROM finbridge_fact_posting_group WHERE posting_group_id=?1", [&group]).is_err());
            let captured:i64 = db.query_row("SELECT count(*) FROM sys_migration_cdc_log WHERE table_name='finbridge_fact_posting_group'",[],|r|r.get(0))?;
            assert_eq!(captured, 1);
            original = installed::data(db, &["finbridge_economic_identity"], false)?;
        }
        assert_eq!(count()?, 3);
        assert!(store.provenance(reference, cursor - 1, 1).await?.is_empty());
        assert!(store.provenance(reference, cursor, 0).await?.is_empty());
        let lines = store.provenance(reference, cursor, 1).await?;
        assert_eq!(lines.len(), 2);
        assert!(lines.contains(&primary));
        assert!(lines.iter().any(|r| r["posting_group_id"] == group
            && r["entry_id"] == entry.as_str()
            && r["line_id"] == line
            && r["cursor_seq"] == cursor.to_string()));
        drop(store);
        tx.commit()?;
    }
    receipt_group_transaction(&path, &owner, reference, &group).await
}

// A secondary-owner conflict must unwind the new primary, receipt and delivery
// along with the journal write in the caller's unit of work.
async fn receipt_group_transaction(
    path: &std::path::Path,
    owner: &TenantCtx,
    previous: &str,
    owned: &str,
) -> TestResult {
    let host = open_books(path)?;
    let (fact, sig, envelope) = signed_fact(owner, 1)?;
    let f = fact.details();
    let proof = canonicalize_jcs_string(sig)?;
    let delivery = Delivery {
        cursor: f.cursor_seq,
        reference: Some(&f.source_fact_ref),
        envelope,
        proof: &proof,
        outcome: "POSTED",
        quarantine: None,
    };
    let failed_group = {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let (_, group, _) = sealed_posting(db, owner)?;
        let mut store = storage(&tx, owner).await?;
        let stream = store.subscription(&binding()).await?;
        let mut receipt = store.receipt(previous).await?.unwrap();
        receipt.economic_digest = fact.economic_content_sha256().into();
        store.record_delivery(&stream, &delivery).await?;
        let posting = posting_result(db, owner, owned)?;
        assert!(
            store
                .insert_receipt_with_groups(&stream, &fact, &receipt, &group, &[posting], 101)
                .await
                .is_err()
        );
        group
    };
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let mut store = storage(&tx, owner).await?;
    let stream = store.subscription(&binding()).await?;
    assert!(store.delivery(&stream, f.cursor_seq).await?.is_none());
    assert!(store.receipt(&f.source_fact_ref).await?.is_none());
    assert!(!db.query_row("SELECT EXISTS(SELECT 1 FROM fin_posting_group WHERE org_id=?1 AND id=?2)
        OR EXISTS(SELECT 1 FROM finbridge_fact_posting_group WHERE org_id=?1 AND posting_group_id=?2)",
        params![owner.org_id.as_str(),failed_group], |r|r.get::<_,bool>(0))?);
    let (_, primary, first_line) = sealed_posting(db, owner)?;
    let (_, secondary, second_line) = sealed_posting(db, owner)?;
    let posting = posting_result(db, owner, &secondary)?;
    let mut receipt = store.receipt(previous).await?.unwrap();
    receipt.economic_digest = fact.economic_content_sha256().into();
    store.record_delivery(&stream, &delivery).await?;
    store
        .insert_receipt_with_groups(&stream, &fact, &receipt, &primary, &[posting], 101)
        .await?;
    for line in [&first_line, &second_line] {
        store
            .record_line(&f.source_fact_ref, line, None, f.cursor_seq, 5)
            .await?;
    }
    drop(store);
    tx.commit()?;
    drop(host);
    let host = open_books(path)?;
    let tx = host.begin_immediate_write().await?;
    let mut store = storage(&tx, owner).await?;
    let lines = store
        .provenance(&f.source_fact_ref, f.cursor_seq, 5)
        .await?;
    assert_eq!(lines.len(), 2);
    for (group, line) in [(primary, first_line), (secondary, second_line)] {
        assert!(
            lines
                .iter()
                .any(|r| r["posting_group_id"] == group && r["line_id"] == line)
        );
    }
    Ok(())
}

async fn reject_unsealed(
    db: &Connection,
    store: &mut FinBridgeStore<impl TaxStorePort>,
    owner: &TenantCtx,
    fact: &aifina_bridges::finbridge::ValidatedFact,
) -> TestResult {
    let entry = JournalEntryId::generate();
    let sql = JournalFixture::new(
        owner.org_id.as_str(),
        owner.actor_id.as_str(),
        entry.as_str(),
        "2026-04-01",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    )
    .sql()?;
    db.execute_batch("SAVEPOINT pending_journal")?;
    db.execute_batch(&sql.headers)?;
    db.execute_batch(&sql.lines)?;
    let (group, line): (String,String) = db.query_row(
        "SELECT e.posting_group_id,l.id FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id WHERE e.org_id=?1 AND e.id=?2 AND l.line_no=1",
        params![owner.org_id.as_str(),entry.as_str()], |r| Ok((r.get(0)?,r.get(1)?)))?;
    assert!(
        store
            .bind_posting_group(fact, &posting_result(db, owner, &group)?)
            .await
            .is_err()
    );
    assert!(
        store
            .record_line(
                &fact.details().source_fact_ref,
                &line,
                None,
                fact.details().cursor_seq,
                1
            )
            .await
            .is_err()
    );
    db.execute_batch("ROLLBACK TO pending_journal; RELEASE pending_journal")?;
    Ok(())
}

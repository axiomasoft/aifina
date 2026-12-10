use super::super::upgrade_tests::{BASELINE, objects};
use super::*;
use crate::migration_cdc::{seed_sqlite_org_authority_and_epoch, verify_sqlite_foreign_keys};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use zeroize::Zeroizing;

mod installed;
mod posting_groups;
const REF: &str = "fact-for-replay";
const FIRST: &str = r#"{"vatHint":"first"}"#;
const SECOND: &str = r#"{"vatHint":"second"}"#;

fn recon(store: &FinBridgeStore<impl TaxStorePort>, cursor: i64) -> Reconciliation {
    Reconciliation {
        checkpoint: BalanceCheckpoint {
            scope: store.scope.clone(),
            cursor,
            open_ar: money(12).into(),
            unapplied_cash: money(1).into(),
        },
        gl_ar: 3,
        net_fx: 0,
        quarantine_ar: 9,
        gl_cash: 3,
        quarantine_cash: -2,
        delta_6201: 0,
        delta_6202: 0,
    }
}
fn observation<'a>(stream: &'a str, digest: &'a str) -> Quarantine<'a> {
    Quarantine {
        stream,
        cursor: 1,
        identity: QuarantineIdentity::Economic(REF, digest),
        envelope: FIRST,
        proof: "[11]",
        reason: "VAT_HINT_MISMATCH",
        adjustments: Some((CurrencyCode::RUB, 9, -2, "[9,-2]")),
        opened_ms: 100,
        version: 1,
    }
}
fn delivery<'a>(q: &Quarantine<'a>, key: &'a str) -> Delivery<'a> {
    Delivery {
        cursor: q.cursor,
        reference: match q.identity {
            QuarantineIdentity::Economic(r, _) => Some(r),
            QuarantineIdentity::Opaque => None,
        },
        envelope: q.envelope,
        proof: q.proof,
        outcome: "QUARANTINED",
        quarantine: Some(key),
    }
}
async fn link(
    store: &mut FinBridgeStore<impl TaxStorePort>,
    q: &Quarantine<'_>,
) -> TestResult<String> {
    let key = store.open_quarantine(q).await?;
    store.record_delivery(q.stream, &delivery(q, &key)).await?;
    Ok(key)
}
fn ids(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT count(*) FROM finbridge_economic_identity WHERE source_fact_ref=?1",
        [REF],
        |r| r.get(0),
    )
}

#[tokio::test]
async fn fresh_openings_keep_delivery_history_and_independent_subscribers() -> TestResult {
    exercise(false).await
}

#[tokio::test]
async fn deployed_receipts_deliveries_and_openings_survive_two_upgrades() -> TestResult {
    exercise(true).await
}

async fn exercise(upgrade: bool) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("quarantine.db");
    let open = || open_books(&path);
    let owner = ctx();
    let other = TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        ..ctx()
    };
    let stranger = ctx();
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(BASELINE)?;
    let cdc = crate::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
    fresh.execute_batch(cdc)?;
    let expected = objects(&fresh)?;

    let installed = if upgrade {
        let db = Connection::open_in_memory()?;
        db.execute_batch(&installed::deployed_ddl()?)?;
        let cdc = installed::predecessor_cdc(&db)?;
        // c1 had the same fenced columns on every existing table.
        let start = cdc
            .find(
                "CREATE TRIGGER IF NOT EXISTS trg_finbridge_economic_identity_write_admission_ins",
            )
            .unwrap();
        let end = cdc
            .find("CREATE TRIGGER IF NOT EXISTS trg_finbridge_quarantine_write_admission_ins")
            .unwrap();
        db.execute_batch(&format!("{}{}", &cdc[..start], &cdc[end..]))?;
        db
    } else {
        fresh
    };
    crate::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
        &installed,
        &path,
        &Zeroizing::new([61; 32]),
    )?;
    let (snapshot, original_fks) = {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for scope in [&owner, &other, &stranger] {
            organization(db, scope)?;
            seed_sqlite_org_authority_and_epoch(
                db,
                scope.org_id.as_str(),
                1,
                "local",
                "local",
                1,
                100,
            )?;
        }
        db.execute("UPDATE sys_org_local_epoch SET cdc_capture_on=1", [])?;
        if upgrade {
            installed::seed(&tx, &owner).await?;
        }
        let snapshot = (
            installed::data(db, &[])?,
            installed::foreign_keys(db, "finbridge_economic_identity")?,
        );
        tx.commit()?;
        snapshot
    };
    for _ in 0..2 {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        crate::adapters::apply_data_plane_migrations(db)?;
        assert_eq!(objects(db)?, expected);
        assert_eq!(installed::data(db, &[])?, snapshot);
        assert_eq!(
            installed::foreign_keys(db, "finbridge_economic_identity")?,
            original_fks
        );
        assert_eq!(db.query_row("SELECT count(*) FROM pragma_foreign_key_list('finbridge_quarantine') WHERE [table]='finbridge_economic_identity'", [], |r|r.get::<_,i64>(0))?, 4);
        verify_sqlite_foreign_keys(db)?;
        let identities: i64 = db.query_row(
            "SELECT count(*) FROM finbridge_economic_identity",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(identities, if upgrade { 2 } else { 0 });
        if upgrade {
            let matched:i64=db.query_row("SELECT count(*) FROM finbridge_economic_identity i JOIN finbridge_quarantine q USING (id,org_id,tenant_id,source_fact_ref,economic_content_sha256)",[],|r|r.get(0))?;
            assert_eq!(matched, 2);
        }
        tx.commit()?;
    }
    let digest = format!("sha256:{}", "a".repeat(64));
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    let mut store = storage(&tx, &owner).await?;
    let s = store
        .subscription(&StreamBinding {
            subscriber: "subscriber-a",
            ..binding()
        })
        .await?;
    let t = store
        .subscription(&StreamBinding {
            subscriber: "subscriber-b",
            ..binding()
        })
        .await?;
    let q = observation(&s, &digest);
    let a = link(&mut store, &q).await?;
    let second = Quarantine {
        cursor: 2,
        envelope: SECOND,
        proof: "[12]",
        ..q
    };
    assert_eq!(link(&mut store, &second).await?, a);
    let other_id = link(&mut store, &Quarantine { stream: &t, ..q }).await?;
    assert_ne!(other_id, a);
    let peer_start = store.progress(&t).await?.unwrap();
    store.set_progress(&t, &peer_start, 1, 1, 1).await?;
    let untouched = store.progress(&t).await?.unwrap();
    let initial = store.progress(&s).await?.unwrap();
    store.set_progress(&s, &initial, 2, 2, 2).await?;
    store.confirm_ack(&s, 1, "[42]").await?;
    store
        .record_reconciliation(&s, 2, &recon(&store, 2), money(0).into(), "[8]", 110)
        .await?;
    assert!(store.resolve_quarantine(&t, &a, 2, 3, 200).await.is_err());
    assert!(
        store
            .record_delivery(&t, &delivery(&second, &a))
            .await
            .is_err()
    );
    assert!(store.set_progress(&t, &untouched, 2, 2, 2).await.is_err());
    for foreign in [&other, &stranger] {
        let mut denied = storage(&tx, foreign).await?;
        assert!(denied.opening_deliveries(&s, &a).await?.is_empty());
        assert!(denied.open_quarantine(&q).await.is_err());
        assert!(denied.resolve_quarantine(&s, &a, 2, 3, 200).await.is_err());
        assert!(denied.record_delivery(&s, &delivery(&q, &a)).await.is_err());
        assert!(denied.set_progress(&s, &initial, 2, 2, 2).await.is_err());
    }
    assert!(store.opening_deliveries(&t, &a).await?.is_empty());
    let before = store.open_at(&s, 2, 2).await?;
    assert_eq!(before.len(), 1);
    let row = &before[0];
    for (field, expected) in [
        ("id", a.as_str()),
        ("quarantine_reason_code", "VAT_HINT_MISMATCH"),
        ("ar_delta_minor", "9"),
        ("cash_delta_minor", "-2"),
        ("currency", "RUB"),
        ("delta_basis_jcs", "[9,-2]"),
        ("raw_envelope_jcs", FIRST),
        ("signature_evidence_jcs", "[11]"),
    ] {
        assert_eq!(row[field], expected);
    }
    store.resolve_quarantine(&s, &a, 2, 3, 200).await?;
    assert!(store.resolve_quarantine(&s, &a, 2, 4, 201).await.is_err());
    assert!(store.open_at(&s, 2, 3).await?.is_empty());
    assert_eq!(store.open_at(&s, 1, 3).await?, before);
    assert_eq!(store.open_at(&s, 2, 2).await?, before);
    let third = Quarantine {
        cursor: 3,
        envelope: r#"{"vatHint":"third"}"#,
        proof: "[13]",
        version: 4,
        ..q
    };
    let b = link(&mut store, &third).await?;
    assert_ne!(a, b);
    let last = store.progress(&s).await?.unwrap();
    store.set_progress(&s, &last, 3, 3, 4).await?;
    assert_eq!(store.open_at(&s, 3, 4).await?[0]["id"], b);
    assert!(store.open_at(&s, 2, 4).await?.is_empty());
    assert!(store.open_at(&s, 3, 3).await?.is_empty());
    assert_eq!(ids(tx.conn()?)?, 1);
    assert_eq!(store.progress(&t).await?.unwrap(), untouched);
    assert_eq!(store.open_at(&t, 3, 4).await?[0]["id"], other_id);
    let progress = store.progress(&s).await?.unwrap();
    let original = store.delivery(&s, 1).await?.unwrap();
    assert!(
        store
            .record_delivery(
                &s,
                &Delivery {
                    cursor: 1,
                    ..delivery(&third, &b)
                }
            )
            .await
            .is_err()
    );
    assert_eq!(store.delivery(&s, 1).await?, Some(original));
    assert_eq!(progress, store.progress(&s).await?.unwrap());
    assert_eq!(
        (
            progress.pending,
            progress.confirmed,
            progress.ack_receipt.as_deref()
        ),
        (3, 1, Some("[42]"))
    );
    let linked = store.opening_deliveries(&s, &a).await?;
    assert_eq!(linked.len(), 2);
    for (r, (pos, env, proof)) in linked
        .iter()
        .zip([("1", FIRST, "[11]"), ("2", SECOND, "[12]")])
    {
        assert_eq!(
            (
                &r["cursor_seq"][..],
                &r["raw_envelope_jcs"][..],
                &r["signature_evidence_jcs"][..]
            ),
            (pos, env, proof)
        );
        assert_eq!(
            (&r["outcome"][..], &r["quarantine_id"][..]),
            ("QUARANTINED", a.as_str())
        );
    }
    let linked_b = store.opening_deliveries(&s, &b).await?;
    assert_eq!(linked_b, [store.delivery(&s, 3).await?.unwrap()]);
    assert_eq!(linked_b[0]["quarantine_id"], b);
    let opaque = Quarantine {
        cursor: 4,
        version: 5,
        identity: QuarantineIdentity::Opaque,
        adjustments: None,
        reason: "UNKNOWN_SCHEMA_VERSION",
        ..third
    };
    let unknown = link(&mut store, &opaque).await?;
    let r = store
        .open_at(&s, 4, 5)
        .await?
        .into_iter()
        .find(|r| r["id"] == unknown)
        .unwrap();
    assert_eq!(
        r["raw_bytes_sha256"],
        hex::encode(Sha256::digest(opaque.envelope))
    );
    for field in [
        "source_fact_ref",
        "economic_content_sha256",
        "currency",
        "ar_delta_minor",
        "cash_delta_minor",
        "delta_basis_jcs",
    ] {
        assert!(!r.contains_key(field));
    }
    let db = tx.conn()?;
    // The CDC importer upserts a complete new image on the existing primary key.
    db.execute(
        "CREATE TEMP TABLE replay_image AS SELECT * FROM finbridge_quarantine WHERE id=?1",
        [&other_id],
    )?;
    db.execute_batch("UPDATE replay_image SET status='REPLAYED_RESOLVED',resolved_cursor=2,resolved_version=2,resolved_at_utc_ms=201;
        INSERT INTO finbridge_quarantine SELECT * FROM replay_image WHERE true
        ON CONFLICT(org_id,id) DO UPDATE SET status=excluded.status,resolved_cursor=excluded.resolved_cursor,
        resolved_version=excluded.resolved_version,resolved_at_utc_ms=excluded.resolved_at_utc_ms")?;
    assert!(store.open_at(&t, 2, 2).await?.is_empty());
    assert_eq!(store.open_at(&t, 1, 1).await?[0]["id"], other_id);
    let missing_parent = db
        .execute(
            include_str!("../../../../sql/finbridge/open_quarantine.sql"),
            params![
                owner.tenant_id.as_str(),
                owner.org_id.as_str(),
                id()?,
                s,
                5,
                "different ref",
                digest,
                "",
                FIRST,
                "[1]",
                q.reason,
                "RUB",
                "9",
                "-2",
                "[9,-2]",
                100,
                5
            ],
        )
        .unwrap_err();
    assert_eq!(
        missing_parent.sqlite_extended_error_code(),
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
    );
    for sql in [
        "UPDATE finbridge_quarantine SET raw_envelope_jcs='[]' WHERE id=?1",
        "UPDATE finbridge_quarantine SET status='OPEN',resolved_cursor=NULL,resolved_version=NULL,resolved_at_utc_ms=NULL WHERE id=?1",
        "DELETE FROM finbridge_quarantine WHERE id=?1",
        "UPDATE finbridge_delivery SET signature_evidence_jcs='[]' WHERE quarantine_id=?1",
        "INSERT OR REPLACE INTO finbridge_delivery SELECT * FROM finbridge_delivery WHERE quarantine_id=?1",
        "UPDATE finbridge_economic_identity SET source_fact_ref='changed' WHERE source_fact_ref=?1",
        "DELETE FROM finbridge_economic_identity WHERE source_fact_ref=?1",
        "INSERT OR REPLACE INTO finbridge_economic_identity SELECT * FROM finbridge_economic_identity WHERE source_fact_ref=?1",
    ] {
        let parameter = if sql.contains("finbridge_economic_identity") {
            REF
        } else {
            &a
        };
        assert!(db.execute(sql, [parameter]).is_err(), "{sql}");
    }
    drop(store);
    tx.commit()?;
    drop(host);
    let host = open()?;
    {
        let tx = host.begin_immediate_write().await?;
        let mut store = storage(&tx, &owner).await?;
        assert_eq!(store.open_at(&s, 2, 2).await?, before);
        let checkpoint = store
            .reconciliation(&s, CurrencyCode::RUB, 2, 2)
            .await?
            .unwrap();
        assert_eq!(
            (
                &checkpoint["signed_checkpoint_jcs"][..],
                &checkpoint["quarantine_ar"][..],
                &checkpoint["quarantine_cash"][..]
            ),
            ("[8]", "9", "-2")
        );
        let failed = Quarantine {
            cursor: 5,
            identity: QuarantineIdentity::Economic("rolled-back", &digest),
            ..q
        };
        let key = store.open_quarantine(&failed).await?;
        assert!(
            store
                .record_delivery(&t, &delivery(&failed, &key))
                .await
                .is_err()
        );
        // Dropping the caller's writer on linkage failure rolls the opening and identity back.
    }
    let tx = host.begin_immediate_write().await?;
    let mut store = storage(&tx, &owner).await?;
    assert!(store.delivery(&s, 5).await?.is_none());
    assert_eq!(store.progress(&s).await?.unwrap(), progress);
    let residue: i64 = tx.conn()?.query_row(
        "SELECT count(*) FROM finbridge_economic_identity WHERE source_fact_ref='rolled-back'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(residue, 0);
    Ok(())
}

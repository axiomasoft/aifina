//! Keep the real keystore across host shutdowns. Inspect only while the bridge is closed.
use super::{OrgId, PASSWORD, PREDECESSOR, Records, Release, TestResult, evidence};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        ru_regimes::{self, SqliteAusnOutboxRelay},
    },
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
        verify_foreign_keys_barrier,
    },
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use rusqlite::Connection;
use std::{collections::BTreeMap, path::Path};
use zeroize::Zeroizing;

fn key(dir: &Path) -> TestResult<Zeroizing<[u8; 32]>> {
    let store = ThreeSlotKeystoreFile::read_from_file(&dir.join("standalone.aifina.keystore"))?;
    Ok(store
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing())
}

fn open(dir: &Path) -> TestResult<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        dir.join("standalone.aifina"),
        &key(dir)?,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

pub(super) async fn seed(dir: &Path, org: &OrgId, release: &Release) -> TestResult {
    let host = open(dir)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute_batch(super::CURRENCY)?;
    conn.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,
        org_kind,placement_epoch,write_fence_state,settings)
        VALUES (?1,1000,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    conn.execute_batch(&super::seed(org, release, false)?)?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    Ok(())
}

pub(super) async fn upgrade(dir: &Path, org: &OrgId) -> TestResult {
    let host = open(dir)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute_batch(&super::additional_units(org))?;
    conn.execute_batch(PREDECESSOR)?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    let host = open(dir)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM tax_filing_unit WHERE org_id=?1",
            [org.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        3
    );
    apply_data_plane_migrations(conn)?;
    ru_regimes::migrate(conn)?;
    foreign_keys(conn)?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    Ok(())
}

fn foreign_keys(conn: &Connection) -> TestResult {
    verify_foreign_keys_barrier(conn)?;
    assert_eq!(
        conn.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(
        conn.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    for name in evidence::TABLES {
        // Group by FK id before comparing. Two unrelated single-column keys must
        // never satisfy a required composite (org_id, filing_unit_id) reference.
        let mut stmt = conn.prepare(&format!("PRAGMA foreign_key_list({name})"))?;
        let mut rows = stmt.query([])?;
        let mut keys = BTreeMap::<i64, Vec<String>>::new();
        while let Some(row) = rows.next()? {
            let field = |i: usize| row.get::<_, String>(i);
            assert_eq!(field(6)?, "RESTRICT");
            assert_eq!(field(5)?, "NO ACTION");
            keys.entry(row.get(0)?).or_default().push(format!(
                "{}:{}:{}->{}",
                row.get::<_, i64>(1)?,
                field(2)?,
                field(3)?,
                field(4)?
            ));
        }
        let mut actual: Vec<_> = keys.values().map(|v| v.join(",")).collect();
        actual.sort();
        let mut expected = vec![
            "0:core_organization:org_id->id",
            "0:tax_filing_unit:org_id->org_id,1:tax_filing_unit:filing_unit_id->id",
        ];
        if name == "ru_tax_loss_pool" {
            expected.push(
                "0:tax_ledger_entry:org_id->org_id,1:tax_ledger_entry:source_ledger_entry_id->id",
            );
        }
        assert_eq!(actual, expected, "{name}");
    }
    Ok(())
}

fn check(conn: &Connection, org: &OrgId, r: &Records, status: &str) -> TestResult<String> {
    foreign_keys(conn)?;
    for (sql, expected) in evidence::BALANCES {
        let rows: Vec<String> = conn
            .prepare(sql)?
            .query_map([org.as_str()], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(rows, expected, "SQLite {sql}");
    }
    let id: String = conn.query_row(
        "SELECT json_extract(result_jcs,'$.outboxEventId') FROM local_cmd_receipt
        WHERE org_id=?1 AND cmd_receipt_id=?2",
        (org.as_str(), &r.markup.id),
        |row| row.get(0),
    )?;
    let events = conn
        .prepare(evidence::EVENTS)?
        .query_map([org.as_str()], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    evidence::check_event(r, events, &id, status)?;
    Ok(id)
}

pub(super) async fn inspect(
    dir: &Path,
    org: &OrgId,
    r: &Records,
    deliver: bool,
) -> TestResult<String> {
    let file = dir.join("standalone.aifina");
    let (conn, _guard) = open_hardened_connection(
        &file,
        &key(dir)?,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )?;
    let event = check(&conn, org, r, "PENDING")?;
    if deliver {
        assert!(conn.is_autocommit());
        evidence::relay(&mut SqliteAusnOutboxRelay::new(&conn), org, r, &event).await?;
        assert_eq!(check(&conn, org, r, "SENT")?, event);
    } else {
        drop((conn, _guard));
        let host = open(dir)?;
        let tx = host.begin_immediate_write().await?;
        ru_regimes::migrate(tx.conn()?)?;
        tx.commit()?;
        host.suspend_or_shutdown(true).await?;
        let plain = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let err = plain
            .query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
                row.get::<_, i64>(0)
            })
            .err()
            .ok_or("plaintext SQLite opened encrypted database")?;
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::NotADatabase)
        );
    }
    Ok(event)
}

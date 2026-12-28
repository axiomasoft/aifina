use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wal_busy_snapshot_zero_under_4_writers_8_readers() -> Result<(), String> {
    let dir = temp_dir("wal_concurrency")?;
    let db_path = dir.join("concurrent.aifina");
    let dek = fixed_dek(0x7A);

    let host = Arc::new(
        SqliteLifecycleHost::open(
            &db_path,
            &dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            8,
        )
        .map_err(|e| e.to_string())?,
    );
    assert_eq!(host.open_connection_count(), 9);

    {
        let tx = host
            .begin_immediate_write()
            .await
            .map_err(|e| e.to_string())?;
        tx.conn()
            .map_err(|e| e.to_string())?
            .execute_batch(
                "CREATE TABLE journal (id INTEGER PRIMARY KEY AUTOINCREMENT, writer_id INTEGER NOT NULL, seq INTEGER NOT NULL) STRICT;",
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    let mut handles = Vec::new();
    // 4 concurrent writers inserting 25 rows each via BEGIN IMMEDIATE -> 100 rows total, 0 SQLITE_BUSY_SNAPSHOT.
    for writer_id in 0..4i64 {
        let h = Arc::clone(&host);
        handles.push(tokio::spawn(async move {
            for seq in 0..25i64 {
                let tx = h.begin_immediate_write().await.map_err(|e| e.to_string())?;
                tx.conn()
                    .map_err(|e| e.to_string())?
                    .execute(
                        "INSERT INTO journal (writer_id, seq) VALUES (?1, ?2);",
                        rusqlite::params![writer_id, seq],
                    )
                    .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            Ok::<(), String>(())
        }));
    }

    // 8 concurrent RO readers polling counts while writers commit.
    for _ in 0..8 {
        let h = Arc::clone(&host);
        handles.push(tokio::spawn(async move {
            for _ in 0..20 {
                let count: i64 = h
                    .with_reader(|conn| {
                        conn.query_row("SELECT count(*) FROM journal;", [], |r| r.get(0))
                            .map_err(|e| SqliteOpenError::Backend(e.to_string()))
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                assert!((0..=100).contains(&count));
            }
            Ok::<(), String>(())
        }));
    }

    for jh in handles {
        jh.await.map_err(|e| e.to_string())??;
    }

    let total: i64 = host
        .with_reader(|conn| {
            conn.query_row("SELECT count(*) FROM journal;", [], |r| r.get(0))
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(total, 100, "zero writes may be lost under 4W+8R WAL load");

    let report = host
        .suspend_or_shutdown(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(report.busy, 0);
    assert_eq!(report.log, report.checkpointed);
    assert_eq!(report.open_connections, 0);
    assert_eq!(host.open_connection_count(), 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn suspend_storage_and_shutdown_graceful_zero_fds() -> Result<(), String> {
    let dir = temp_dir("suspend_resume")?;
    let db_path = dir.join("mobile.aifina");
    let dek = fixed_dek(0x2B);

    let host = SqliteLifecycleHost::open(
        &db_path,
        &dek,
        SyncProfile::StrictPowerLoss,
        DeviceProfile::Mobile,
        2,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(host.open_connection_count(), 3);

    {
        let tx = host
            .begin_immediate_write()
            .await
            .map_err(|e| e.to_string())?;
        tx.conn()
            .map_err(|e| e.to_string())?
            .execute_batch(
                "CREATE TABLE docs (id INTEGER PRIMARY KEY, num TEXT NOT NULL) STRICT;
                 INSERT INTO docs VALUES (1, 'UPD-0001');",
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    // Mobile suspend_storage (`close_permanently = false`) closes all FDs (`0xdead10cc` guard).
    let suspend_report = host
        .suspend_or_shutdown(false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(suspend_report.busy, 0);
    assert_eq!(suspend_report.log, suspend_report.checkpointed);
    assert_eq!(suspend_report.open_connections, 0);
    assert_eq!(host.open_connection_count(), 0);

    // Writes while suspended MUST return Unavailable (`aifina.runtime.shutting_down`).
    assert!(matches!(
        host.begin_immediate_write().await,
        Err(SqliteOpenError::Unavailable)
    ));

    // Resume reopens cleanly and preserves committed data.
    host.resume_storage(&dek, 2)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(host.open_connection_count(), 3);
    let doc_num: String = host
        .with_reader(|conn| {
            conn.query_row("SELECT num FROM docs WHERE id = 1;", [], |r| r.get(0))
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(doc_num, "UPD-0001");

    // Permanent shutdown forbids resume afterwards.
    let final_report = host
        .suspend_or_shutdown(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(final_report.open_connections, 0);
    assert!(matches!(
        host.resume_storage(&dek, 1).await,
        Err(SqliteOpenError::Unavailable)
    ));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

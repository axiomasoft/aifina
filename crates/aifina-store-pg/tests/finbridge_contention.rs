//! Exercise the data-plane runner on populated, released PostgreSQL layouts.
#![forbid(unsafe_code)]

#[path = "finbridge_upgrade/evidence.rs"]
mod evidence;
#[path = "support/finbridge_baseline.rs"]
#[expect(
    dead_code,
    reason = "The competing installers use the latest released predecessor"
)]
mod finbridge_baseline;
#[path = "support/pg_databases.rs"]
mod pg_databases;
#[path = "finbridge_upgrade/predecessor.rs"]
mod predecessor;
pub mod support;

include!("finbridge_upgrade/host.rs");

async fn claim(host: &Host) -> TestResult<bool> {
    let mut tx = host.write().await?;
    let result = storage(&mut tx, &host.owner)
        .await?
        .set_progress(STREAM, &initial(), 10406, 10406, 7)
        .await;
    if let Err(e) = result {
        assert_eq!(e.status, 500);
        rejected(Err(e));
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

// Hold a reader until the first installer queues its exclusive stream lock.
// The second installer waits on the advisory lock. Writers must yield to the DDL.
async fn contend(host: &Host) -> TestResult {
    let mut reader = host.write().await?;
    let version: i64 =
        sqlx::query_scalar("SELECT effect_version FROM finbridge_stream WHERE id=$1")
            .bind(STREAM)
            .fetch_one(reader.conn())
            .await?;
    assert_eq!(version, 6);
    let start = tokio::sync::Barrier::new(3);
    let installer = async || {
        start.wait().await;
        install_storage(&host.admin).await
    };
    let writers = async {
        start.wait().await;
        loop {
            let ready: bool = sqlx::query_scalar(
                "SELECT count(DISTINCT pid) FILTER (WHERE locktype='advisory')=2
                 AND count(*) FILTER (WHERE locktype='advisory' AND NOT granted)=1
                 AND bool_or(relation='finbridge_stream'::regclass AND NOT granted)
                 FROM pg_locks WHERE database=(SELECT oid FROM pg_database WHERE datname=current_database())
                 AND (locktype='relation' OR (locktype='advisory' AND objsubid=1
                     AND objid=hashtext('finbridge_storage_install')::oid))")
                .fetch_one(&host.admin).await?;
            if ready {
                break;
            }
            tokio::task::yield_now().await;
        }
        let blocked = async || -> TestResult {
            let mut tx = host.write().await?;
            let e = storage(&mut tx, &host.owner)
                .await
                .err()
                .ok_or("installer bypassed")?;
            assert_eq!(
                (e.status, e.code.as_str(), e.retryable),
                (503, "INFRA_RETRYABLE", true)
            );
            tx.rollback().await?;
            Ok(())
        };
        tokio::try_join!(blocked(), blocked())?;
        reader.commit().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let (a, b, w) = tokio::join!(installer(), installer(), writers);
    a?;
    b?;
    w?;
    let (one, two) = tokio::try_join!(claim(host), claim(host))?;
    assert_ne!(one, two);
    Ok(())
}

#[tokio::test]
async fn populated_install_serializes_with_stream_claims() -> TestResult {
    let mut host = Host::deployed("stream_claims", Installed::Receipts, false).await?;
    let before = rows(&host.admin).await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), contend(&host)).await??;
    host.reopen().await?;
    assert_eq!(&catalog(&host.admin).await?, fresh().await?);
    let after = rows(&host.admin).await?;
    for (name, data) in before {
        if !matches!(name.as_str(), "finbridge_stream" | "sys_migration_cdc_log") {
            assert_eq!(after[&name], data, "{name}");
        }
    }
    host.history(StreamProgress {
        version: 7,
        ..initial()
    })
    .await?;
    host.isolation(true).await?;
    let mut tx = host.write().await?;
    let actual: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT subledger_exposure_minor,subledger_open_ar_minor,subledger_unapplied_cash_minor
         FROM finbridge_acc62_recon",
    )
    .fetch_all(tx.conn())
    .await?;
    assert_eq!(actual, [(0, 12, 1)]);
    let groups: Vec<String> = sqlx::query_scalar(
        "SELECT posting_group_id FROM finbridge_fact_posting_group ORDER BY source_fact_ref",
    )
    .fetch_all(tx.conn())
    .await?;
    assert_eq!(
        groups,
        [&host.primary.group, &host.peer.group].map(String::as_str)
    );
    assert!(!groups.contains(&host.secondary.group));
    assert_eq!(subscriber(&mut tx, &host.owner, "main").await?, STREAM);
    let bad = sqlx::query(
        "INSERT INTO finbridge_delivery VALUES
        ('ext_01J00000000000000000000031',$1,$2,$3,10408,$4,'{}','[]',$5,'QUARANTINED')",
    )
    .bind(host.owner.org_id.as_str())
    .bind(host.owner.tenant_id.as_str())
    .bind(STREAM)
    .bind(REFUND)
    .bind("ext_01J00000000000000000000099")
    .execute(tx.conn())
    .await;
    state(bad, "23503");
    tx.rollback().await?;
    let log: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT op_kind,row_payload_jcs::jsonb->>'id',row_payload_jcs::jsonb->>'effect_version'
         FROM sys_migration_cdc_log WHERE table_name='finbridge_stream' ORDER BY cdc_seq",
    )
    .fetch_all(&host.admin)
    .await?;
    assert_eq!(
        log,
        [
            ("I".into(), STREAM.into(), "6".into()),
            ("U".into(), STREAM.into(), "7".into())
        ]
    );
    assert!(!claim(&host).await?);
    Ok(())
}

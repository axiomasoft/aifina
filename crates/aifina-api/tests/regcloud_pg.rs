//! Signed import against PostgreSQL with real idempotency leases and tenant fences.
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{PgPool, metadata_database as database};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    regcloud::{fault, filing::*, projections},
    tax_scenario::SEAL,
};
use sqlx::AssertSqlSafe;
use std::{sync::OnceLock, time::Duration};
use tokio::{sync::Barrier, time::timeout};
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/tax_predecessor.rs"]
mod predecessor;
#[path = "regcloud_pg/regcontent.rs"]
mod regcontent;
#[path = "support/role_tx.rs"]
mod scoped;
#[path = "regcloud_pg/upgrade.rs"]
mod upgrade;
use journal_host::*;
use scoped::role_tx;
type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "watch_output";

fn server() -> TestRes<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("watch", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}

async fn audit(pool: &PgPool, c: &TenantCtx) -> TestRes<Audit> {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let mut rows = Vec::new();
    for sql in projections(&c.org_id, true) {
        rows.push(
            sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(tx.conn())
                .await?,
        );
    }
    tx.rollback().await?;
    Ok(Audit::from_rows(rows)?)
}

fn envelope(call: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    }
}

// Only bootstrap touches cluster-wide roles. Scenarios use independent databases.
static BOOTSTRAP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[tokio::test]
async fn populated_evidence_and_signed_reinstallation() -> TestRes {
    let pg = server()?;
    let guard = BOOTSTRAP.lock().await;
    let c = ctx();
    let admin = initialize(pg, &[&c]).await?;
    sqlx::query("CREATE DATABASE watch_credit")
        .execute(&admin)
        .await?;
    let other = ctx();
    let credit = initialize_in(pg, &[&other], "watch_credit").await?;
    upgrade::upgrade(pg, &admin).await?;
    drop(guard);
    Box::pin(import(pg, admin, c, DB, false, None)).await?;
    Box::pin(import(pg, credit, other, "watch_credit", true, None)).await
}

async fn import(
    pg: &TestPg19,
    admin: PgPool,
    c: TenantCtx,
    db: &str,
    credit: bool,
    scopes: Option<(TenantCtx, TenantCtx)>,
) -> TestRes {
    let mut manager = c.clone();
    manager.active_role_id = "org_admin".into();
    let legacy;
    let batch;
    let (s, catalog) = if scopes.is_some() {
        let dir = tempfile::tempdir()?;
        let cas = aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter::new(
            dir.path().join("vault"),
            zeroize::Zeroizing::new([42; 32]),
        )?;
        batch = Some(
            Box::pin(aifina_testkit::regcloud_import::Series::issue(
                &c.org_id,
                dir.path(),
                &cas,
            ))
            .await?,
        );
        let b = batch.as_ref().ok_or("publication")?;
        (&b.scenario, b.catalog.clone())
    } else {
        batch = None;
        legacy = Scenario::new(jiff::Timestamp::now().as_second(), credit)?;
        (&legacy, legacy.catalog(&c.org_id)?)
    };
    let mut seed = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role=replica")
        .execute(&mut *seed)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(catalog))
        .execute(&mut *seed)
        .await?;
    seed.commit().await?;
    let connect = async || {
        let (pool, bus, reads) = if db != DB {
            open_in(pg, &[&c], db).await
        } else {
            open(pg, &[&c]).await
        }?;
        let bus = pg_session::SessionBus::new(bus, placement_in(&pool, &[&c], db))?;
        Ok::<_, String>((pool, bus, reads))
    };
    let (pool, bus, reads) = connect().await?;
    licensed_bus::activate_license(&bus, &c, 1).await?;
    let write = async |call: Call| {
        command(
            &bus,
            if call.key == "tax.install_pack" {
                &manager
            } else {
                &c
            },
            call,
        )
        .await
    };
    let filed = Box::pin(s.file(write, async |k: &str, v| query(&reads, &c, k, v).await)).await?;
    let mut tx = role_tx(&admin, &c, "axioma_app", true).await?;
    assert_eq!(
        sqlx::query(SEAL).execute(tx.conn()).await?.rows_affected(),
        1
    );
    tx.commit().await?;
    s.future(write).await?;
    let before = audit(&admin, &c).await?;
    s.baseline(&filed, &before)?;
    if let (Some(b), Some((sibling, foreign))) = (&batch, scopes) {
        for call in b.invalid()? {
            let e = bus
                .dispatch(&manager, envelope(call))
                .await
                .err()
                .ok_or("evidence refusal")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.tax.tuf_invalid"),
                "{e:?}"
            );
        }
        drop((bus, reads));
        pool.close().await;
        let replay = Box::pin(regcontent::exercise(pg, &admin, &c, b, &filed, &before)).await?;
        let (pool, bus, reads) = connect().await?;
        let saved = audit(&admin, &c).await?;
        let receipt = bus.dispatch(&c, envelope(replay)).await?;
        assert!(receipt.idempotency_replayed);
        assert!(before.archive.contains(&format!(
            "{}/{}",
            receipt.cmd_receipt_id,
            canonicalize_jcs_string(&receipt.data)?
        )));
        Box::pin(s.verify(
            &filed,
            &saved,
            async |call| command(&bus, &c, call).await,
            async |k: &str, v| query(&reads, &c, k, v).await,
        ))
        .await?;
        assert_eq!(audit(&admin, &c).await?, saved);
        regcontent::isolation(&admin, &c, &sibling, &foreign).await?;
        pool.close().await;
        admin.close().await;
        return Ok(());
    }
    sqlx::raw_sql(AssertSqlSafe(fault(true)))
        .execute(&admin)
        .await?;
    let mut mismatch = manager.clone();
    mismatch.tenant_id = aifina_core::TenantId::generate();
    for (who, call, status, code) in [
        (&c, s.invalid()?, 403, "aifina.authz.access_denied"),
        (&mismatch, s.apply("tenant"), 403, "SEAT_LEASE_INVALID"),
        (&manager, s.invalid()?, 422, "aifina.tax.tuf_invalid"),
        (&manager, s.apply("retry"), 500, "aifina.tax.storage_error"),
    ] {
        let e = bus
            .dispatch(who, envelope(call))
            .await
            .err()
            .ok_or("rejected import")?;
        assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
        if status == 500 {
            assert!(e.detail.contains("draft fault"), "{e:?}");
        }
    }
    assert_eq!(audit(&admin, &c).await?, before);
    sqlx::query("DROP TRIGGER reject_draft ON tax_return_snapshot")
        .execute(&admin)
        .await?;
    let (second, contender, _) = connect().await?;
    let barrier = Barrier::new(2);
    timeout(
        Duration::from_secs(30),
        race(s, async |call| {
            let writer = if barrier.wait().await.is_leader() {
                &bus
            } else {
                &contender
            };
            command(writer, &manager, call).await
        }),
    )
    .await??;
    let e = bus
        .dispatch(&manager, envelope(s.conflict()))
        .await
        .err()
        .ok_or("changed archive")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.tax.manifest_digest_conflict")
    );
    drop((bus, reads, contender));
    second.close().await;
    pool.close().await;
    let saved = audit(&admin, &c).await?;
    assert_eq!(saved.archive, before.archive);
    assert_eq!(saved.receipts.len(), if credit { 2 } else { 3 });
    admin.close().await;
    let (pool, bus, reads) = connect().await?;
    let (key, id, jcs) = saved.winner()?;
    let receipt = bus
        .dispatch(&manager, envelope(s.apply(key)))
        .await
        .map_err(|e| e.to_string())?;
    assert!(receipt.idempotency_replayed);
    assert_eq!(receipt.cmd_receipt_id.as_str(), id);
    assert_eq!(canonicalize_jcs_string(&receipt.data)?, jcs);
    Box::pin(s.verify(
        &filed,
        &saved,
        async |call| command(&bus, &c, call).await,
        async |k: &str, v| query(&reads, &c, k, v).await,
    ))
    .await?;
    let admin = PgPool::connect(&pg.dsn(db, "postgres", "metadata_admin")).await?;
    assert_eq!(audit(&admin, &c).await?, saved);
    pool.close().await;
    admin.close().await;
    Ok(())
}

//! PostgreSQL 19 contract using the tenant transaction and a new connection pool on reopen.
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_testkit::{TestPg19, document_scenario::Call, journal_scenario::exercise};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_store_pg::metadata_database as database;
use journal_host::*;
#[path = "journal_pg_restart/direct.rs"]
mod direct;
#[path = "journal_pg_restart/guards.rs"]
mod guards;
#[path = "journal_pg_restart/history.rs"]
mod history;
#[path = "journal_pg_restart/http.rs"]
mod http;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "journal_pg_restart/projections.rs"]
mod projections;
#[path = "journal_pg_restart/visibility.rs"]
mod visibility;
const DB: &str = "journal_restart";
#[tokio::test]
async fn journal_replay_isolation_and_concurrent_reversal() -> Result<(), String> {
    let instance = OnceLock::new();
    let pg = instance
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let other = ctx();
    let scoped = ctx();
    let admin = initialize(pg, &[&c, &other, &scoped]).await?;
    history::exercise(pg, &admin)
        .await
        .map_err(|e| e.to_string())?;
    let (pool, bus, reads) = open(pg, &[&c, &other, &scoped]).await?;
    let bus =
        pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&c, &other, &scoped]))?;
    let scenario = exercise(
        async |call| command(&bus, &c, call).await,
        async |key: &str, v| query(&reads, &c, key, v).await,
    )
    .await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&c, &other, &scoped]).await?;
    let bus =
        pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&c, &other, &scoped]))?;
    scenario
        .verify_restart(
            async |call| command(&bus, &c, call).await,
            async |key: &str, v| query(&reads, &c, key, v).await,
        )
        .await?;
    assert_eq!(
        query(
            &reads,
            &other,
            "fin.journal_entry",
            json!({"entryId":scenario.original})
        )
        .await?,
        Value::Null
    );
    let original = query(
        &reads,
        &c,
        "fin.journal_entry",
        json!({"entryId":scenario.original}),
    )
    .await?;
    direct::exercise(&pool, &c, &original)
        .await
        .map_err(|e| e.to_string())?;
    guards::exercise(&admin, &pool, &bus, &reads, &c, &other, &scenario)
        .await
        .map_err(|e| e.to_string())?;
    visibility::exercise(&admin, &bus, &reads, &scoped)
        .await
        .map_err(|e| e.to_string())?;
    admin.close().await;
    http::exercise(pg, &c, &scenario.manual).await?;
    let mut tasks = tokio::task::JoinSet::new();
    let bus = Arc::new(bus);
    for n in 0..10 {
        let bus = bus.clone();
        let ctx = c.clone();
        let entry = scenario.race_target.clone();
        tasks.spawn(async move {
            command(
                bus.as_ref(),
                &ctx,
                Call::new(
                    "ledger.red_storno",
                    &format!("race-{n}"),
                    json!({"entryId":entry,"occurredOn":"2026-03-06","reason":"duplicate"}),
                ),
            )
            .await
        });
    }
    let mut successes = 0;
    let mut conflicts = 0;
    while let Some(r) = tasks.join_next().await {
        match r.map_err(|e| e.to_string())? {
            Ok(_) => successes += 1,
            Err(e) if e.contains("storno_overflow") => conflicts += 1,
            Err(e) => return Err(e),
        }
    }
    assert_eq!((successes, conflicts), (1, 9));
    projections::exercise(pg, &pool, &c, &original)
        .await
        .map_err(|e| e.to_string())?;
    drop((bus, reads));
    pool.close().await;
    Ok(())
}

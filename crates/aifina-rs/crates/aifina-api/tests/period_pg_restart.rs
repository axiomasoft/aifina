//! Concurrent first close and journal posting, scoped override, and durable replay.
use aifina_testkit::{TestPg19, document_scenario::Call, journal_scenario, period_scenario};
use serde_json::{Value, json};
use std::sync::OnceLock;
#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
const DB: &str = "period_restart";
#[tokio::test]
async fn close_and_post_serialize_and_override_survives_restart() -> Result<(), String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = ctx();
    let admin = initialize(pg, &[&owner]).await?;
    let (pool, bus, reads) = open(pg, &[&owner]).await?;
    let data = journal_scenario::exercise(
        async |c| command(&bus, &owner, c).await,
        async |k: &str, v| query(&reads, &owner, k, v).await,
    )
    .await?;
    let receipt = command(&bus, &owner, period_scenario::close()).await?.0;
    let mut absent = period_scenario::close();
    absent.body["periodDate"] = json!("2026-04-01");
    absent.idempotency.push_str("-april");
    let mut post = data.manual.clone();
    post["occurredOn"] = json!("2026-04-01");
    let race = Call::new("ledger.post_manual_memo", "race-post", post.clone());
    let (close, raced) = tokio::join!(command(&bus, &owner, absent), command(&bus, &owner, race));
    close?;
    if let Err(error) = raced {
        assert!(error.contains("period_closed"), "{error}");
    }
    let after = Call::new("ledger.post_manual_memo", "after-close", post);
    assert!(command(&bus, &owner, after).await.is_err());
    let (http_pool, app) = http_host::host(pg, &owner).await?;
    let (status, _, body) = http_host::post(
        &app,
        "/api/v1/metadata/commands/ledger.post_soft_closed",
        "period-override-from-chief",
        &json!({"posting":data.manual,"reason":"signed correction"}),
    )
    .await?;
    assert!(status.is_success(), "{}", String::from_utf8_lossy(&body));
    let reply: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let id = reply["data"]["entryId"]
        .as_str()
        .ok_or("missing override entry")?;
    drop(app);
    http_pool.close().await;
    drop((reads, bus));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&owner]).await?;
    period_scenario::verify(
        &receipt,
        async |c| command(&bus, &owner, c).await,
        async |k: &str, v| query(&reads, &owner, k, v).await,
    )
    .await?;
    let group = query(&reads, &owner, "fin.journal_entry", json!({"entryId":id})).await?;
    assert_eq!(group["reason"], "signed correction");
    drop((bus, reads));
    pool.close().await;
    admin.close().await;
    Ok(())
}

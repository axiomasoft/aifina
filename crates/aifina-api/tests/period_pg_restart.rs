//! Concurrent first close and journal posting, scoped override, statutory routing,
//! UKD/ISF adjustments, delta costing, RLS isolation, and durable replay on PG 19.
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{DocumentId, TenantCtx};
use aifina_store_pg::{PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    journal_scenario,
    period_scenario::{self, exercise_statutory_and_adjustments, tax_pack_seed::seed_tax_pack_sql},
};
use serde_json::{Value, json};
use std::sync::OnceLock;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
use aifina_store_pg::metadata_database as database;
use authenticated_http::{http_post_as, open_http_host};
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const DB: &str = "period_restart";

fn shared_pg() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)
}

async fn ensure_schema_and_orgs(pg: &TestPg19, contexts: &[&TenantCtx]) -> Result<PgPool, String> {
    static SCHEMA_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    SCHEMA_READY
        .get_or_try_init(|| async {
            let boot = initialize(pg, &[]).await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(seed_tax_pack_sql()))
                .execute(&boot)
                .await
                .map_err(|e| e.to_string())?;
            boot.close().await;
            Ok::<(), String>(())
        })
        .await?;
    static SEED_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = SEED_LOCK.lock().await;
    for context in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            context.tenant_id.as_str(),
            context.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    Ok(admin)
}

/// Soft close is an owner/CFO transition (aifina-ledger ports/periods.rs) while the chart and
/// postings need the chief accountant that the shared ctx() acts as since 379ae9d0.
fn period_owner(chief: &TenantCtx) -> TenantCtx {
    TenantCtx {
        active_role_id: "owner".into(),
        ..chief.clone()
    }
}

async fn command_as(
    bus: &crate::pg_session::SessionBus,
    chief: &TenantCtx,
    owner: &TenantCtx,
    call: Call,
) -> Result<(String, bool), String> {
    let actor = if call.key == "ledger.period.soft_close" {
        owner
    } else {
        chief
    };
    command(bus, actor, call).await
}

#[tokio::test]
async fn close_and_post_serialize_and_override_survives_restart() -> Result<(), String> {
    let pg = shared_pg()?;
    let chief = ctx();
    let owner = period_owner(&chief);
    let admin = ensure_schema_and_orgs(pg, &[&chief]).await?;
    let (pool, bus, reads) = open(pg, &[&chief]).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&chief]))?;
    let data = journal_scenario::exercise(
        async |c| command_as(&bus, &chief, &owner, c).await,
        async |k: &str, v| query(&reads, &chief, k, v).await,
    )
    .await?;
    let receipt = command_as(&bus, &chief, &owner, period_scenario::close())
        .await?
        .0;
    let mut absent = period_scenario::close();
    absent.body["periodDate"] = json!("2026-04-01");
    absent.idempotency.push_str("-april");
    let mut post = data.manual.clone();
    post["occurredOn"] = json!("2026-04-01");
    let race = Call::new("ledger.post_manual_memo", "race-post", post.clone());
    let (close, raced) = tokio::join!(
        command_as(&bus, &chief, &owner, absent),
        command_as(&bus, &chief, &owner, race)
    );
    close?;
    if let Err(error) = raced {
        assert!(error.contains("period_closed"), "{error}");
    }
    let after = Call::new("ledger.post_manual_memo", "after-close", post);
    assert!(command_as(&bus, &chief, &owner, after).await.is_err());
    let (http_pool, app) = open_http_host(
        pg,
        DB,
        &chief,
        placement,
        |bus, _| Ok(bus),
        &[("chief", "chief_accountant"), ("cfo", "cfo")],
        |_| {},
    )
    .await?;
    let (status, _, body) = http_post_as(
        &app,
        "chief",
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
    let (conflict, _, body) = http_post_as(
        &app,
        "cfo",
        "/api/v1/metadata/commands/ledger.period.soft_close",
        "stale-http-epoch",
        &json!({"periodDate":"2026-03-31","bookCode":"RSBU","expectedEpoch":1,"reason":"stale epoch"}),
    ).await?;
    assert_eq!(conflict.as_u16(), 409, "{}", String::from_utf8_lossy(&body));
    let problem: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    assert_eq!(problem["code"], "aifina.ledger.invalid_period_transition");
    drop(app);
    http_pool.close().await;
    drop((reads, bus));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&chief]).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&chief]))?;
    period_scenario::verify(
        &receipt,
        async |c| command_as(&bus, &chief, &owner, c).await,
        async |k: &str, v| query(&reads, &chief, k, v).await,
    )
    .await?;
    let group = query(&reads, &chief, "fin.journal_entry", json!({"entryId":id})).await?;
    assert_eq!(group["reason"], "signed correction");
    drop((bus, reads));
    pool.close().await;
    admin.close().await;
    Ok(())
}

async fn assert_foreign_rls_zero(pool: &PgPool, foreign: &TenantCtx) -> Result<(), String> {
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(foreign, 1, false)
        .map_err(|e| e.to_string())?;
    let mut tx = TenantTx::begin(pool, TenantTxPrologue::read(prologue))
        .await
        .map_err(|e| e.to_string())?;
    for table in [
        "fin_period_lock",
        "fin_tax_period_lock",
        "fin_soft_post_admission",
        "fin_period_reopen_approval",
        "fin_statutory_policy_version",
        "fin_tax_amended_delta",
        "fin_tax_amended_snapshot_link",
        "fin_vat_buyer_consent",
        "fin_vat_register_entry",
        "fin_lot_lineage_edge",
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM public.{table}"
        )))
        .fetch_one(tx.conn())
        .await
        .map_err(|e| format!("{table}: {e}"))?;
        assert_eq!(count, 0, "foreign tenant must see 0 rows in {table}");
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn statutory_ukd_isf_and_cost_adjustment_survive_pg_restart() -> Result<(), String> {
    let pg = shared_pg()?;
    let chief = ctx();
    let owner = period_owner(&chief);
    let foreign = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&chief, &foreign]).await?;

    let (pool, bus, reads) = open(pg, &[&chief, &foreign]).await?;
    let bus =
        pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&chief, &foreign]))?;
    let scenario = exercise_statutory_and_adjustments(
        async |c| command_as(&bus, &chief, &owner, c).await,
        async |k: &str, v| query(&reads, &chief, k, v).await,
    )
    .await?;

    // Verify leased Axum HTTP route parity on statutory late-document posting.
    let http_doc = DocumentId::generate();
    command_as(
        &bus,
        &chief,
        &owner,
        Call::new(
            "doc.draft.create",
            "doc-http-late",
            json!({"docId":http_doc,"docType":"PRIMARY_ACT","directionId":scenario.direction_id,"economicDate":"2024-11-18","currency":"RUB"}),
        ),
    )
    .await?;
    let (http_pool, app) = open_http_host(
        pg,
        DB,
        &chief,
        placement,
        |bus, _| Ok(bus),
        &[("chief", "chief_accountant")],
        |_| {},
    )
    .await?;
    let (status, replayed, body) = http_post_as(
        &app,
        "chief",
        "/api/v1/metadata/commands/ledger.period.post_late_document",
        "http-late-doc-2024",
        &json!({
            "documentId": http_doc,
            "economicDate": "2024-11-18",
            "docSignedOn": "2024-11-18",
            "acceptedOn": "2024-11-18",
            "edoReceivedOn": "2026-05-18",
            "firstOpenDate": "2026-05-19",
            "netAmount": {"minor": "10000000", "currency": "RUB"},
            "vatAmount": {"minor": "2000000", "currency": "RUB"},
            "isBuyer": true,
            "hotSlots": scenario.hot_slots,
            "reason": "HTTP leased late statutory act"
        }),
    )
    .await?;
    assert!(status.is_success(), "{}", String::from_utf8_lossy(&body));
    assert!(!replayed);
    let reply: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    assert_eq!(reply["data"]["nuAmount"]["minor"], json!("0"));
    assert_eq!(reply["data"]["retroBfoRestatementYear"], json!(2024));
    assert!(reply["data"]["amendedDeltaId"].as_str().is_some());
    drop(app);
    http_pool.close().await;

    let available: i64 = sqlx::query_scalar(
        "SELECT MIN(recorded_at) FROM fin_statutory_policy_version WHERE org_id=$1",
    )
    .bind(chief.org_id.as_str())
    .fetch_one(&admin)
    .await
    .map_err(|e| e.to_string())?;
    for (at, visible) in [(available - 1, false), (available, true)] {
        let version: Option<String> = sqlx::query_scalar(include_str!(
            "../../aifina-store-pg/sql/periods/queries/read_policy.sql"
        ))
        .bind(chief.org_id.as_str())
        .bind("2026-05-19")
        .bind(at)
        .fetch_optional(&admin)
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(version.is_some(), visible);
    }
    // Cross-tenant RLS isolation on the period tables.
    assert_foreign_rls_zero(&pool, &foreign).await?;
    assert_eq!(
        query(
            &reads,
            &foreign,
            "fin.tax_amended_delta",
            json!({"sourceDocumentId": scenario.doc_sme_2024}),
        )
        .await?,
        json!([])
    );

    // Full pool shutdown & restart verification.
    drop((reads, bus));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&chief, &foreign]).await?;
    let bus =
        pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&chief, &foreign]))?;
    scenario
        .verify_restart(
            async |c| command_as(&bus, &chief, &owner, c).await,
            async |k: &str, v| query(&reads, &chief, k, v).await,
        )
        .await?;
    let http_deltas = query(
        &reads,
        &chief,
        "fin.tax_amended_delta",
        json!({"sourceDocumentId": http_doc}),
    )
    .await?;
    assert_eq!(http_deltas[0]["baseDelta"]["minor"], json!("-10000000"));
    assert_eq!(http_deltas[0]["taxDelta"]["minor"], json!("-2000000"));

    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}

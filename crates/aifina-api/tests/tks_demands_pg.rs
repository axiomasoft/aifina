//! Operator pages on the runtime role, including an API denial and a cold pool.
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    TenantPrologueCtx, begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{
    TestPg19,
    tks_history::{ORG, TENANT},
    tks_receipts::filing,
};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
#[path = "../../aifina-testkit/tests/support/tks_approval.rs"]
mod approval;
#[path = "../../aifina-testkit/tests/support/tks_demands.rs"]
mod demands;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use demands::*;
use journal_host::*;
use seat_client::license as licensed_bus;
const DB: &str = "demands";

#[tokio::test]
async fn poll_resume_and_answer() -> TestResult {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("demands", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let mut c = ctx();
    c.org_id = OrgId::parse(ORG)?;
    c.tenant_id = TenantId::parse(TENANT)?;
    let admin = initialize(pg, &[&c]).await?;
    let (global, rows) = filing(true)?;
    sqlx::raw_sql(AssertSqlSafe(global)).execute(&admin).await?;
    admin.close().await;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let mut tx = begin_write_tx(&pool, &prologue).await?;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &[&c]))?;
    licensed_bus::activate_license(&bus, &c, 1).await?;
    assert_eq!(
        query(&reads, &c, "ru.tks.outbox", json!({})).await?,
        json!([])
    );
    let cycle = async |bus: &crate::pg_session::SessionBus,
                       reads: &aifina_store_pg::PgSemanticQuery,
                       reopened| {
        exercise(
            reopened,
            async || Ok(query(reads, &c, VIEW, json!({})).await?),
            async |ops, g| {
                ops.poll(&c, bus, reads, g, None)
                    .await
                    .map_err(|e| (e.status, e.code))
            },
        )
        .await
    };
    let first = cycle(&bus, &reads, false).await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &[&c]))?;
    let ids = cycle(&bus, &reads, true).await?;
    assert_eq!(ids, first);
    let [desk, counter, archive] = &ids;
    let (http_pool, app) = http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        |bus, _| Ok(bus),
        &[("chief", "chief_accountant")],
        |_| {},
    )
    .await?;
    for (url, key, body, status, code) in [
        (
            format!("/api/v1/metadata/commands/{RECORD}"),
            "untrusted-page-001",
            json!({"digest":"caller"}),
            403,
            FORBIDDEN,
        ),
        (
            format!("/api/v1/tax/demands/{archive}/build-package"),
            "archive-branch-001",
            package(archive, false),
            422,
            INVALID,
        ),
    ] {
        let (actual, _, data) = http::http_post_as(&app, "chief", &url, key, &body).await?;
        let problem: Value = serde_json::from_slice(&data)?;
        assert_eq!(actual.as_u16(), status, "{problem}");
        assert_eq!(problem["code"], code, "{problem}");
        assert_eq!(problem["status"], status);
    }
    drop(app);
    http_pool.close().await;
    let dispatch = async |key: &str, tag: &str, payload: Value| {
        bus.dispatch(
            &c,
            CommandEnvelope {
                command_key: key.into(),
                idempotency_key: format!("demand-response-{tag}"),
                payload,
            },
        )
        .await
    };
    assert_eq!(
        dispatch(PACKAGE, "counter", package(counter, false))
            .await
            .err()
            .ok_or("wrong article")?
            .code,
        INVALID
    );
    for (tag, understated) in [("first", false), ("repeat", false), ("amend", true)] {
        let receipt = dispatch(PACKAGE, tag, package(desk, understated)).await?;
        let data = &receipt.data;
        verify_package(data.get("data").unwrap_or(data), desk, understated)?;
    }
    let links = async || -> TestResult<Vec<String>> {
        let mut tx = begin_read_tx(&pool, &prologue).await?;
        let links = sqlx::query_scalar(LINKS)
            .bind(ORG)
            .fetch_all(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(links)
    };
    assert!(links().await?.is_empty());
    let submit = async |tag: &str, response: Value| {
        let (approval, body) =
            approval::approved(&c, jiff::Timestamp::now().as_second(), Some(response))?;
        approval.run(dispatch("ru.tks.submit", tag, body)).await
    };
    for (tag, body) in [
        ("wrong", inventory(archive)),
        ("missing", json!({"demandId":desk,"itemCodes":["unknown"]})),
    ] {
        let e = submit(tag, body).await.err().ok_or("invalid response")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID));
        assert_eq!(
            query(&reads, &c, "ru.tks.outbox", json!({})).await?,
            json!([])
        );
    }
    for replay in [false, true] {
        let receipt = submit("approved", inventory(desk)).await?;
        assert_eq!(receipt.idempotency_replayed, replay);
        assert_eq!(links().await?, EXPECT);
    }
    let mut tx = begin_write_tx(&pool, &prologue).await?;
    let error = sqlx::query(
        "INSERT INTO ru_tks_demand_item_submission(org_id,id,demand_id,item_code,submission_id)
        SELECT org_id,'tax_01J00000000000000000000739',demand_id,item_code,submission_id
        FROM ru_tks_demand_item_submission WHERE org_id=$1 AND item_code='7'",
    )
    .bind(ORG)
    .execute(tx.conn())
    .await
    .err()
    .ok_or("duplicate item")?;
    let db = error.as_database_error().ok_or("not a database error")?;
    assert_eq!(db.code().as_deref(), Some("23505"));
    assert_eq!(db.constraint(), Some("ru_tks_demand_item_submission_uq"));
    tx.rollback().await?;
    pool.close().await;
    Ok(())
}

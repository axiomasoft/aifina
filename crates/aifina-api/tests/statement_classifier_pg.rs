//! Bank classification through authenticated Axum and the real PG19 tenant writer.
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/classifier_cases.rs"]
mod classifier_cases;
#[path = "support/classifier_sources.rs"]
mod classifier_sources;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
use aifina_core::{ActorId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{PgPool, metadata_database as database};
use aifina_store_sqlite::engines::bank::statement::{CATEGORIZE, TRANSACTIONS, model::Prediction};
use aifina_testkit::TestPg19;
use authenticated_http::{http_post_as, open_http_host};
use classifier_cases::*;
use classifier_sources::*;
use journal_host::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;

const DB: &str = "statement_classifier";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn http(pg: &TestPg19, c: &TenantCtx) -> Check<(PgPool, axum::Router)> {
    Ok(open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus::licensed_bus,
        &[
            ("writer", "chief_accountant"),
            ("auditor", "external_auditor"),
        ],
        |_| {},
    )
    .await?)
}

async fn post(app: &axum::Router, token: &str, n: u8, status: u16, replay: bool) -> Check<Value> {
    let path = format!("/api/v1/bank/transactions/{}/categorize", tx(n));
    let key = format!("statement-classifier-{n}");
    let (actual, replayed, raw) = http_post_as(app, token, &path, &key, &json!({})).await?;
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(actual.as_u16(), status, "case {n} {body}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&body)?);
    if status == 200 {
        assert_eq!(replayed, replay);
        check(n, &body["data"]["draft"])?;
    } else {
        assert_eq!(body["status"], status);
    }
    Ok(body)
}

async fn isolation(pool: &PgPool, c: &TenantCtx, peer: &TenantCtx) -> Check {
    let mut scoped = role_tx(pool, peer, "axioma_app", true).await?;
    let visible: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM bnk_cat_rule),(SELECT count(*) FROM bnk_statement_tx)",
    )
    .fetch_one(scoped.conn())
    .await?;
    assert_eq!(visible, (0, 0));
    assert_eq!(
        sqlx::query("UPDATE bnk_cat_rule SET account_code='99'")
            .execute(scoped.conn())
            .await?
            .rows_affected(),
        0
    );
    let error = sqlx::query(
        "INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code)
        VALUES($1,$2,'foreign',60,'{}','99')",
    )
    .bind(tx(245))
    .bind(c.org_id.as_str())
    .execute(scoped.conn())
    .await
    .err()
    .ok_or("foreign approval")?;
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501"),
        "{error}"
    );
    scoped.rollback().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn statement_classifier() -> Check {
    let Some(listener) = isolated().await? else {
        return Ok(());
    };
    let pg = PG
        .get_or_init(|| TestPg19::start("classifier", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = c.tenant_id.clone();
    let other = ctx();
    let contexts = [&c, &sibling, &other];
    let admin = initialize(pg, &contexts).await?;
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING")
        .execute(&admin).await?;
    let (sql, install) = seed(&c.org_id, true)?;
    let mut bootstrap = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(bootstrap.conn())
        .await?;
    bootstrap.commit().await?;
    admin.close().await;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    let mut author = c.clone();
    author.active_role_id = "org_admin".into();
    licensed_bus::activate_license(&bus, &author, 1).await?;
    command(&bus, &author, install).await?;
    let list = query(&reads, &c, TRANSACTIONS, json!({})).await?;
    assert_eq!(list.as_array().ok_or("list")?.len(), 47);
    for peer in [&other, &sibling] {
        isolation(&pool, &c, peer).await?;
    }
    let mut wrong = c.clone();
    wrong.tenant_id = other.tenant_id.clone();
    let mut limited = c.clone();
    limited.visible_direction_ids.clear();
    for (who, code) in [
        (&wrong, "SEAT_LEASE_INVALID"),
        (&limited, "aifina.authz.access_denied"),
    ] {
        let id = tx(13).parse()?;
        assert!(Prediction::request(&reads, who, &id).await.is_none());
        let denied = bus
            .dispatch(
                who,
                CommandEnvelope {
                    command_key: CATEGORIZE.into(),
                    idempotency_key: "classifier-denied-13".into(),
                    payload: json!({"txId":id}),
                },
            )
            .await
            .err()
            .ok_or("forbidden draft")?;
        assert_eq!(
            (denied.status, denied.code.as_str()),
            (403, code),
            "{denied}"
        );
    }
    quiet(&listener).await;
    // A valid prediction cannot be transplanted into another admitted command,
    // even if the classifier sees exactly the same bytes in both contexts.
    for n in 43..=45 {
        let mut preview = c.clone();
        let mut source = n;
        match n {
            43 => preview.actor_id = ActorId::generate(),
            44 => preview.policy_epoch = 2,
            _ => source = 46,
        }
        let id = tx(source).parse()?;
        let (prediction, server) = tokio::join!(
            Prediction::request(&reads, &preview, &id),
            serve(&listener, "fragmented", async { Ok(()) })
        );
        server?;
        let command = CommandEnvelope {
            command_key: CATEGORIZE.into(),
            idempotency_key: format!("classifier-binding-{n}"),
            payload: json!({"txId":tx(n)}),
        };
        let result = prediction
            .ok_or("no prediction")?
            .run(bus.dispatch(&c, command))
            .await?;
        check(n, &result.data["draft"])?;
    }
    drop((bus, reads));
    pool.close().await;
    let (pool, app) = http(pg, &c).await?;
    let denied = post(&app, "auditor", 13, 403, false).await?;
    assert_eq!(denied["code"], "aifina.auth.permission_denied", "{denied}");
    assert_eq!(denied["type"], "urn:axioma:problem:auth:permission-denied");
    for &(n, code) in REFUSALS {
        let error = post(&app, "writer", n, 422, false).await?;
        assert_eq!(error["code"], code, "{error}");
        assert_eq!(
            error["type"],
            if matches!(n, 10 | 12) {
                "urn:aifina:problem:treasury:earmarked-igk-violation"
            } else {
                "urn:axioma:problem:unknown:aifina:bank:invalid_request"
            },
            "{error}"
        );
    }
    for &(n, ..) in RULES {
        post(&app, "writer", n, 200, false).await?;
    }
    quiet(&listener).await;
    for &(n, name, _) in MODEL {
        let intervene = async {
            if n >= 39 {
                let mut writer = role_tx(&pool, &c, "axioma_app", true).await?;
                sqlx::raw_sql(AssertSqlSafe(change(&c.org_id, n)))
                    .execute(writer.conn())
                    .await?;
                writer.commit().await?;
            }
            Ok(())
        };
        let status = if n == 39 { 422 } else { 200 };
        let (response, server) = tokio::join!(
            post(&app, "writer", n, status, false),
            serve(&listener, name, intervene)
        );
        let body = response?;
        server?;
        if n == 39 {
            assert_eq!(body["code"], "aifina.treasury.earmarked_igk_violation");
            assert_eq!(
                body["type"],
                "urn:aifina:problem:treasury:earmarked-igk-violation"
            );
        }
    }
    quiet(&listener).await;
    drop(app);
    pool.close().await;
    let (pool, app) = http(pg, &c).await?;
    post(&app, "writer", 20, 200, true).await?;
    let mut reader = role_tx(&pool, &c, "axioma_app", false).await?;
    let counts: (i64, i64, i64, i64) = sqlx::query_as(COUNTS)
        .bind(c.org_id.as_str())
        .fetch_one(reader.conn())
        .await?;
    assert_eq!(counts, (34, 1, 0, 0));
    let drafts: Vec<(String, String)> = sqlx::query_as(
        "SELECT deal_fingerprint,proposed_fields FROM doc_draft_entry WHERE org_id=$1",
    )
    .bind(c.org_id.as_str())
    .fetch_all(reader.conn())
    .await?;
    assert_eq!(drafts.len(), 34);
    for (key, fields) in drafts {
        check(key[28..].parse()?, &serde_json::from_str(&fields)?)?;
    }
    reader.commit().await?;
    quiet(&listener).await;
    drop(app);
    pool.close().await;
    Ok(())
}

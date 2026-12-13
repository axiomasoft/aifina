//! Exercise admission, the PG lease and the actual publication rows after restart.
use super::{
    http::{http_post_as, open_http_host},
    *,
};
use aifina_core::TaxId;
use aifina_testkit::{
    regcloud::{TABLES, changes, insert},
    regcloud_import::{Series, evidence_sql},
};
use serde_json::Value;

pub(super) const DB_NAME: &str = "watch_publication";
const PATH: &str = "/api/v1/tax/regcontent/apply-bundle";
const KEY: &str = "metadata-contract-retry";
const ADMIN: &str = "manager";

// Poll each Axum request as an independent task, so the SQL and amendment
// futures don't share the test driver's stack during a concurrent delivery.
async fn post_bundle(
    app: &axum::Router,
    token: &str,
    key: &str,
    body: &Value,
) -> TestRes<(axum::http::StatusCode, bool, axum::body::Bytes)> {
    let (app, token, key, body) = (app.clone(), token.to_owned(), key.to_owned(), body.clone());
    Ok(tokio::spawn(async move { http_post_as(&app, &token, PATH, &key, &body).await }).await??)
}

#[tokio::test]
async fn authenticated_publication_after_restart() -> TestRes {
    let pg = server()?;
    let guard = BOOTSTRAP.lock().await;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::query("CREATE DATABASE watch_publication")
        .execute(&admin)
        .await?;
    let mut owner = ctx();
    owner.org_id = aifina_core::OrgId::from_parts(1, 0, 77);
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let foreign = ctx();
    let publication = initialize_in(pg, &[&owner, &sibling, &foreign], DB_NAME).await?;
    drop(guard);
    Box::pin(import(
        pg,
        publication,
        owner,
        DB_NAME,
        false,
        Some((sibling, foreign)),
    ))
    .await
}

async fn check(pool: &PgPool, c: &TenantCtx, batch: &Series, n: usize) -> TestRes {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let mut rows = Vec::new();
    for sql in evidence_sql(&c.org_id, true) {
        rows.push(
            sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(tx.conn())
                .await?,
        );
    }
    tx.rollback().await?;
    batch.check(rows, n)
}

pub(super) async fn exercise(
    pg: &TestPg19,
    admin: &PgPool,
    c: &TenantCtx,
    b: &Series,
    file: &Filed,
    before: &Audit,
) -> TestRes<Call> {
    let connect = async || {
        open_http_host(
            pg,
            DB_NAME,
            c,
            |p, orgs| placement_in(p, orgs, DB_NAME),
            licensed_bus::licensed_bus,
            &[(ADMIN, "org_admin"), ("viewer", "external_auditor")],
            |_| {},
        )
        .await
    };
    let (pool, app) = connect().await?;
    let body = b.call(0, "retry").body;
    let post = async |token: &str, key: &str| post_bundle(&app, token, key, &body).await;
    for (token, status, code) in [
        ("absent", 401, "aifina.auth.unauthenticated"),
        ("viewer", 403, "aifina.auth.permission_denied"),
    ] {
        let (st, _, bytes) = post(token, KEY).await?;
        assert_eq!(st.as_u16(), status, "{bytes:?}");
        assert_eq!(serde_json::from_slice::<Value>(&bytes)?["code"], code);
    }
    sqlx::raw_sql("CREATE FUNCTION stop_publication() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'ceremony fault'; END $$; CREATE TRIGGER reject_proof BEFORE INSERT ON regcloud_tuf_ceremony FOR EACH ROW EXECUTE FUNCTION stop_publication()").execute(admin).await?;
    let (st, _, raw) = post(ADMIN, KEY).await?;
    assert_eq!(st.as_u16(), 500, "{raw:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.tax.storage_error"
    );
    assert_eq!(&audit(admin, c).await?, before);
    check(admin, c, b, 0).await?;
    sqlx::query("DROP TRIGGER reject_proof ON regcloud_tuf_ceremony")
        .execute(admin)
        .await?;
    let barrier = Barrier::new(2);
    let send = async || {
        barrier.wait().await;
        post(ADMIN, KEY).await
    };
    let (one, two) = timeout(Duration::from_secs(30), async {
        tokio::join!(send(), send())
    })
    .await?;
    let (mut win, mut retry) = (one?, two?);
    if win.1 || win.0 == 409 {
        std::mem::swap(&mut win, &mut retry);
    }
    assert_eq!((win.0.as_u16(), win.1), (201, false), "{:?}", win.2);
    if retry.0 == 409 {
        assert_eq!(
            serde_json::from_slice::<Value>(&retry.2)?["code"],
            "aifina.idempotency.command_in_progress"
        );
        retry = post(ADMIN, KEY).await?;
    }
    assert_eq!((retry.0.as_u16(), retry.1), (201, true));
    assert_eq!(win.2, retry.2);
    let receipt: Value = serde_json::from_slice(&win.2)?;
    assert_eq!(receipt["data"]["outcome"], "Activated");
    let id = TaxId::parse(receipt["data"]["aggregateId"].as_str().ok_or("aggregate")?)?;
    assert_eq!(post("viewer", KEY).await?.0, 403);
    let (st, _, raw) = post_bundle(&app, ADMIN, KEY, &b.call(1, "other").body).await?;
    assert_eq!(st, 422);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.idempotency.fingerprint_mismatch"
    );
    let (st, dup, raw) = post(ADMIN, "metadata-contract-copy").await?;
    assert_eq!((st.as_u16(), dup), (201, false));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["data"],
        serde_json::json!({"aggregateId":id,"outcome":"NoopAlreadyInstalled"})
    );
    drop(app);
    pool.close().await;
    let (pool, app) = connect().await?;
    let (st, dup, raw) = post_bundle(&app, ADMIN, KEY, &body).await?;
    assert_eq!((st.as_u16(), dup), (201, true));
    assert_eq!(raw, win.2);
    let saved = audit(admin, c).await?;
    let mut tx = role_tx(admin, c, "axioma_app", false).await?;
    let stored:Vec<(String,String,String)>=sqlx::query_as("SELECT idempotency_key,id,result_json FROM cmd_receipt
        WHERE org_id=$1 AND idempotency_key IN ($2,'metadata-contract-copy') AND status='COMPLETED' AND status_code=201 ORDER BY idempotency_key")
        .bind(c.org_id.as_str()).bind(KEY).fetch_all(tx.conn()).await?;
    tx.rollback().await?;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].0, "metadata-contract-copy");
    assert_eq!(
        serde_json::from_str::<Value>(&stored[0].2)?["data"]["outcome"],
        "NoopAlreadyInstalled"
    );
    assert_eq!(stored[1].0, KEY);
    assert_eq!(stored[1].1, receipt["meta"]["cmdReceiptId"]);
    assert_eq!(stored[1].2.as_bytes(), raw.as_ref());
    assert_eq!(saved.counts, "2/2/1/2");
    b.correction(file, before, &saved)?;
    check(admin, c, b, 1).await?;
    let short = b.short_quorum()?;
    let (st, _, raw) = post_bundle(&app, ADMIN, &short.idempotency, &short.body).await?;
    assert_eq!(st, 422);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.tax.tuf_invalid"
    );
    check(admin, c, b, 1).await?;
    for i in 1..8 {
        let call = b.call(i, &format!("feed-{i}"));
        let (st, dup, raw) = post_bundle(&app, ADMIN, &call.idempotency, &call.body).await?;
        let result = serde_json::from_slice::<Value>(&raw)?;
        if i == 7 {
            assert_eq!((st.as_u16(), dup), (422, false), "{raw:?}");
            assert_eq!(result["code"], "aifina.tax.atcp_golden_dry_run_failed");
            continue;
        }
        assert_eq!((st.as_u16(), dup), (201, false), "{raw:?}");
        assert_eq!(result["data"]["outcome"], "Activated");
        if i == 1 {
            let (st, dup, raw) =
                post_bundle(&app, ADMIN, "metadata-contract-root-replay", &call.body).await?;
            assert_eq!((st.as_u16(), dup), (201, false), "{raw:?}");
            let noop = serde_json::from_slice::<Value>(&raw)?;
            assert_eq!(noop["data"]["outcome"], "NoopAlreadyInstalled");
            assert_eq!(noop["data"]["aggregateId"], result["data"]["aggregateId"]);
        }
    }
    drop(app);
    pool.close().await;
    let (pool, app) = connect().await?;
    for call in b.regressions()? {
        let (st, _, raw) = post_bundle(&app, ADMIN, &call.idempotency, &call.body).await?;
        assert_eq!(st, 409);
        assert_eq!(
            serde_json::from_slice::<Value>(&raw)?["code"],
            "aifina.tax.tuf_rollback_detected"
        );
    }
    check(admin, c, b, 7).await?;
    let after = audit(admin, c).await?;
    assert_eq!(after.counts, "8/8/1/2");
    assert_eq!(saved.drafts, after.drafts);
    pool.close().await;
    b.correction(file, before, &after)
}

pub(super) async fn isolation(
    pool: &PgPool,
    owner: &TenantCtx,
    sibling: &TenantCtx,
    foreign: &TenantCtx,
) -> TestRes {
    upgrade::catalog(pool).await?;
    let org = owner.org_id.as_str();
    let mut parent = TaxId::generate();
    for (i, table) in TABLES[..7].iter().enumerate() {
        for who in [owner, sibling, foreign] {
            let mut tx = role_tx(pool, who, "axioma_app", true).await?;
            let ids: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT id FROM {table} WHERE org_id=$1 ORDER BY id"
            )))
            .bind(org)
            .fetch_all(tx.conn())
            .await?;
            tx.rollback().await?;
            if who.org_id == owner.org_id {
                assert_eq!(ids.len(), if i == 0 { 6 } else { 7 });
                if i > 0 {
                    for sql in changes(table, org) {
                        upgrade::deny(pool, owner, "axioma_app", sql, "42501", "permission denied")
                            .await?;
                    }
                    upgrade::deny(
                        pool,
                        sibling,
                        "axioma_app",
                        insert(
                            true,
                            i,
                            sibling.org_id.as_str(),
                            &TaxId::generate(),
                            &parent,
                        ),
                        "23503",
                        "foreign key",
                    )
                    .await?;
                }
                parent = TaxId::parse(&ids[0])?;
            } else {
                assert!(ids.is_empty());
                upgrade::deny(
                    pool,
                    who,
                    "axioma_app",
                    insert(true, i, org, &TaxId::generate(), &parent),
                    "42501",
                    "row-level security",
                )
                .await?;
            }
        }
    }
    Ok(())
}

//! Primary graphs through runtime-role PG19, independent sessions and the HTTP lease.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
include!("support/primary_pg.rs");
const DB: &str = "primary_posting";

async fn isolation(owner: &Runtime<'_>, peers: &[&TenantCtx]) -> Res {
    let before = owner.rows(GRAPH).await?;
    for peer in peers {
        let rival = Runtime::start(peer).await?;
        let repo = CqrsRepository {
            commands: &rival.bus,
            queries: &rival.reads,
        };
        assert_eq!(owner.get().await?["header"]["id"], DOC);
        assert!(repo.get(peer, &DocumentId::parse(DOC)?).await?.is_none());
        let mut tx = begin_write_tx(&rival.pool, &scope(peer)?).await?;
        for table in [
            "doc_primary_header",
            "doc_primary_line",
            "doc_primary_cash",
            "doc_advance_invoice_link",
            "doc_line_marking_trace",
        ] {
            let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT count(*) FROM {table} WHERE org_id=$1"
            )))
            .bind(owner.actor.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
            assert_eq!(count, 0);
        }
        let sql="INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
         VALUES($1,$2,'UPD_503','2026-04-15','2026-04-15','RUB',2,1,0,1)";
        assert_eq!(
            sqlx::query(sql)
                .bind(peer.org_id.as_str())
                .bind("doc_00000000000000000000000099")
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        let denied = sqlx::query(sql)
            .bind(owner.actor.org_id.as_str())
            .bind("doc_00000000000000000000000005")
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign insert bypassed RLS")?;
        assert_eq!(
            denied.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        assert!(rival.rows(GRAPH).await?.is_empty());
        assert_eq!(owner.rows(GRAPH).await?, before);
        rival.pool.close().await;
    }
    let mut tx = begin_write_tx(&owner.pool, &scope(owner.actor)?).await?;
    let err=sqlx::query("INSERT INTO doc_primary_cash(org_id,id,agreement_id) VALUES($1,$2,'ctr_00000000000000000000000099')")
     .bind(owner.actor.org_id.as_str()).bind(DOC).execute(tx.conn()).await.err().ok_or("foreign contract admitted")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23503")
    );
    tx.rollback().await?;
    Ok(())
}

async fn http(c: &TenantCtx) -> Res {
    use http_host::{host, post};
    let (pool, app) = host(pg()?, c).await?;
    let root = "/api/v1/docs/primary";
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let lookup = || {
        Request::get(format!("{root}/{DOC}"))
            .header("Authorization", "Bearer metadata-session")
            .body(Body::empty())
    };
    let absent = app.clone().oneshot(lookup()?).await?;
    assert_eq!(absent.status(), 404);
    let create = draft()?.body;
    let (status, replay, bytes) = post(&app, root, "http-primary-create", &create).await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    assert!(!replay);
    let path = format!("{root}/{DOC}/post");
    let mut body = stock()?.body;
    body.as_object_mut().ok_or("object")?.remove("docId");
    let mut missing = body.clone();
    missing["resources"]["lin_00000000000000000000000002"]["scopeKind"] = json!("CASH_DESK_50");
    let (status, _, err) = post(&app, &path, "http-primary-missing", &missing).await?;
    let problem: Value = serde_json::from_slice(&err)?;
    assert_eq!(status, 422, "{problem}");
    assert_eq!(problem["status"], 422);
    assert_eq!(problem["code"], "aifina.validation.invalid_payload");
    assert_eq!(
        problem["type"],
        "urn:axioma:problem:validation:invalid-payload"
    );
    let (status, replay, bytes) = post(&app, &path, "http-primary-post", &body).await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert!(!replay);
    drop(app);
    pool.close().await;
    let (pool, app) = host(pg()?, c).await?;
    let (status, replay, again) = post(&app, &path, "http-primary-post", &body).await?;
    assert_eq!((status.as_u16(), replay, again), (200, true, bytes));
    let (status, _, err) = post(&app, &path, "http-primary-conflict", &body).await?;
    let p: Value = serde_json::from_slice(&err)?;
    assert_eq!(status, 409, "{p}");
    assert_eq!(p["status"], 409);
    assert_eq!(p["code"], "aifina.ledger.draft_revision_conflict");
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn primary_runtime_upgrade_and_replay() -> Res {
    let (a, mut b, c, serial, web) = (ctx(), ctx(), ctx(), ctx(), ctx());
    b.tenant_id = a.tenant_id.clone();
    let admin = initialize(pg()?, &[&a, &b, &c, &serial, &web]).await?;

    for owner in [&a, &serial, &web] {
        fixture(
            &admin,
            owner,
            format!(
                "{} UPDATE core_organization SET functional_currency='RUB' WHERE id='{}';",
                seed(&owner.org_id),
                owner.org_id
            ),
        )
        .await?;
    }
    for peer in [&b, &c] {
        fixture(&admin, peer, foreign(&peer.org_id)).await?;
    }
    http(&web).await?;
    let prior = upgrade(&admin, &a).await?;
    admin.close().await;
    let mut runtime = Runtime::start(&a).await?;
    assert_eq!(catalog(&runtime.pool).await?, prior);
    let raced = exercise(&mut runtime, None).await?;
    isolation(&runtime, &[&b, &c]).await?;
    runtime.pool.close().await;
    let mut clean = Runtime::start(&serial).await?;
    let reference = exercise(&mut clean, Some(raced.0)).await?;
    assert_eq!(reference, raced);
    eprintln!("PG19 serial = concurrent {raced:?}");
    clean.pool.close().await;
    Ok(())
}

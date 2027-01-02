//! Same HTTP lifecycle scenario on disk SQLite and the non-superuser PG19 pool.
#![forbid(unsafe_code)]

use super::sdk_claim::{check_balances, send_json, tenant};
use aifina_api::{ApiState, BearerSession};
use aifina_core::{BusinessDate, EventEnvelope, OrgId};
use aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec;
use aifina_store_sqlite::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) async fn exercise(
    app: &axum::Router,
    state: &ApiState,
    owner: &BearerSession,
    jwt: &str,
) -> TestResult<String> {
    let key_prefix = "meta-e2e-claim-";
    let request = |method: &str, uri: &str, key: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", format!("{key_prefix}{key}"))
            .body(Body::from(body.to_string()))
    };
    let create = "/api/v1/sdk/objects/ext.goods_claim";
    for (key, body) in [
        ("no-date", json!({})),
        ("bad-date", json!({"economicDate":"2026-02-29"})),
    ] {
        let (status, problem, _) = send_json(app, request("POST", create, key, body)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(problem["code"], "aifina.validation.invalid_date");
    }
    let invalid = request(
        "POST",
        create,
        "no-vendor",
        json!({"economicDate":"2026-06-01"}),
    )?;
    let (_, record, _) = send_json(app, invalid).await?;
    let id = record["data"]["id"].as_str().ok_or("missing draft")?;
    let url = format!("/api/v1/sdk/documents/ext.goods_claim/{id}/validate");
    let req = request("POST", &url, "hook", json!({"expectedVersion":1}))?;
    let (status, problem, _) = send_json(app, req).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["code"], "ext.claim.vendor_required");

    let body = json!({
        "economicDate": "2026-06-01",
        "fields": { "vendor": "ACME", "title": "Claim 1" },
        "lines": [{ "sku": "SKU-1", "qty": "1000000", "amount": {"minor":"50000","currency":"RUB"} }]
    });
    let (status, created, _) = send_json(app, request("POST", create, "create", body)?).await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let doc_id = created["data"]["id"].as_str().ok_or("missing doc id")?;
    let object_url = format!("/api/v1/sdk/objects/ext.goods_claim/{doc_id}");
    let base = format!("/api/v1/sdk/documents/ext.goods_claim/{doc_id}");
    let validate = format!("{base}/validate");
    let post = format!("{base}/post");
    let unpost = format!("{base}/unpost");
    let wrong = format!("/api/v1/sdk/documents/enterprise.sales_order/{doc_id}/post");
    let catalog = format!("/api/v1/sdk/documents/ext.vendor_group/{doc_id}/validate");
    let draft = json!({"expectedVersion": 1});
    for (method, uri, key, body, expected) in [
        (
            "PATCH",
            &object_url,
            "missing",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "DELETE",
            &object_url,
            "unversioned",
            json!({}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            &catalog,
            "catalog",
            draft.clone(),
            StatusCode::NOT_FOUND,
        ),
        ("POST", &post, "draft", draft.clone(), StatusCode::CONFLICT),
        (
            "POST",
            &post,
            "illegal",
            json!({"expectedVersion":1,"expectedStatus":"validated"}),
            StatusCode::CONFLICT,
        ),
        (
            "POST",
            &wrong,
            "wrong-kind",
            draft.clone(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, problem, _) = send_json(app, request(method, uri, key, body)?).await?;
        assert_eq!(status, expected, "{key}: {problem}");
    }
    let mut no_key = request("POST", &post, "unused", draft.clone())?;
    no_key.headers_mut().remove("Idempotency-Key");
    let (status, problem, _) = send_json(app, no_key).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "aifina.idempotency.key_missing");

    state
        .sdk_runtime
        .set_object_permission(ObjectPermissionSpec {
            object_key: "ext.goods_claim".to_owned(),
            update: Some("ext.claim.update".to_owned()),
            post: Some("ext.claim.post".to_owned()),
            unpost: Some("ext.claim.unpost".to_owned()),
            ..ObjectPermissionSpec::default()
        });
    for (op, uri, ability) in [
        ("validate", &validate, "ext.claim.update"),
        ("post", &post, "ext.claim.post"),
        ("unpost", &unpost, "ext.claim.unpost"),
    ] {
        let denied = request("POST", uri, &format!("{op}-denied"), json!({}))?;
        let (status, problem, _) = send_json(app, denied).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{op}: {problem}");
        assert_eq!(problem["code"], "aifina.authz.forbidden");
        state.sdk_runtime.policy_resolver.grant_module_ability(
            owner.org_id.as_str(),
            owner.actor_id.as_str(),
            ability,
        );
        for (key, body) in [
            ("missing", json!({})),
            ("zero", json!({"expectedVersion":0})),
            ("string", json!({"expectedVersion":"1"})),
            ("overflow", json!({"expectedVersion":4294967296_u64})),
        ] {
            let req = request("POST", uri, &format!("{op}-{key}"), body)?;
            let (status, problem, _) = send_json(app, req).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{op}-{key}: {problem}");
            assert_eq!(problem["code"], "aifina.validation.invalid_version");
        }
        for (key, deltas) in [
            ("null", Value::Null),
            ("empty", json!([])),
            ("input", json!([{}])),
        ] {
            let body = json!({"expectedVersion":1, "accumulationDeltas":deltas});
            let req = request("POST", uri, &format!("{op}-{key}"), body)?;
            let (status, problem, _) = send_json(app, req).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{op}-{key}: {problem}");
            assert_eq!(
                problem["code"],
                "aifina.validation.client_movements_forbidden"
            );
        }
    }

    let (status, validated, _) =
        send_json(app, request("POST", &validate, "validate", draft.clone())?).await?;
    assert_eq!(status, StatusCode::OK, "{validated}");
    assert_eq!(validated["data"]["status"], "validated");
    assert_eq!(validated["data"]["version"], 2);
    let (status, stale, _) = send_json(app, request("POST", &post, "stale", draft)?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stale["code"], "aifina.concurrency.version_conflict");

    let post_key = "p".repeat(128 - key_prefix.len());
    let post_body = json!({"expectedVersion":2, "economicDate":"2032-01-01"});
    let (status, posted, _) =
        send_json(app, request("POST", &post, &post_key, post_body.clone())?).await?;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["data"]["document"]["version"], 3);
    assert_eq!(posted["data"]["document"]["status"], "posted");
    assert!(posted["data"]["journalEntryId"].is_string());
    assert_eq!(posted["data"]["accumulationDeltaCount"], 1);
    let (status, replay, headers) =
        send_json(app, request("POST", &post, &post_key, post_body)?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-idempotency-replayed"], "true");
    assert_eq!(replay["data"], posted["data"]);
    let ctx = tenant(owner);
    check_balances(
        state,
        &ctx,
        BusinessDate::parse("2026-06-01")?,
        50_000,
        1_000_000,
    )
    .await?;

    let delete_url = format!("{object_url}?expectedVersion=3");
    for (method, uri) in [("PATCH", &object_url), ("DELETE", &delete_url)] {
        let req = request(method, uri, method, json!({"expectedVersion": 3}))?;
        let (status, problem, _) = send_json(app, req).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "aifina.documents.immutable");
    }
    for (key, body) in [
        ("missing-reversal", json!({"expectedVersion":3})),
        (
            "invalid-reversal",
            json!({"expectedVersion":3,"reversalDate":"2026-06-31"}),
        ),
    ] {
        let (status, problem, _) = send_json(app, request("POST", &unpost, key, body)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(problem["code"], "aifina.validation.invalid_date");
    }
    if let Some(pg) = state.sdk_runtime.pg_domain_bundle() {
        pg.close_period_with_hooks(&ctx, "2032-03", true, None, &[])
            .await?;
    } else {
        let sqlite = state
            .sdk_runtime
            .sqlite_domain_bundle()
            .ok_or("missing bundle")?;
        sqlite
            .close_period_with_hooks(&ctx, "2032-03", true, None, &[])
            .await?;
    }
    let body = json!({"expectedVersion":3, "reversalDate":"2032-03-01"});
    let (status, problem, _) = send_json(app, request("POST", &unpost, "closed", body)?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "aifina.ledger.period_closed");

    let body = json!({"expectedVersion":3, "reversalDate":"2026-06-02"});
    let (status, reversed, _) = send_json(app, request("POST", &unpost, "unpost", body)?).await?;
    assert_eq!(status, StatusCode::OK, "{reversed}");
    assert_eq!(reversed["data"]["document"]["version"], 4);
    assert_eq!(reversed["data"]["document"]["status"], "reversed");
    assert!(reversed["data"]["journalEntryId"].is_string());
    assert_ne!(
        reversed["data"]["journalEntryId"],
        posted["data"]["journalEntryId"]
    );
    check_balances(state, &ctx, BusinessDate::parse("2026-06-02")?, 0, 0).await?;
    Ok(doc_id.to_owned())
}

pub(super) async fn check_events(
    host: &SqliteLifecycleHost,
    org: &OrgId,
    doc_id: &str,
) -> TestResult<()> {
    let oid = org.to_string();
    let rows = host
        .with_reader(move |conn| {
            let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
            let mut stmt = conn
                .prepare("SELECT event_json FROM sdk_outbox WHERE org_id = ?1")
                .map_err(backend)?;
            stmt.query_map([oid], |row| row.get::<_, String>(0))
                .map_err(backend)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(backend)
        })
        .await?;
    let mut topics = Vec::new();
    for row in rows {
        let event: EventEnvelope = serde_json::from_str(&row)?;
        if event.payload["documentId"] == doc_id {
            assert_eq!(event.meta.producer, "aifina-sdk-workflow");
            assert_eq!(event.meta.occurred_at_utc_ms, 1_800_000_000_000);
            topics.push(event.meta.event_type);
        }
    }
    topics.sort();
    assert_eq!(
        topics,
        [
            "aifina.document.posted",
            "aifina.document.reversed",
            "aifina.document.validated"
        ]
    );
    Ok(())
}

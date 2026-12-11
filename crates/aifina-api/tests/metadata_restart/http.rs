//! HTTP round-trip of a leased draft command.
use super::http_host::{host, post};
use aifina_core::{DocumentId, PrefixedUlid, TenantCtx};
use aifina_testkit::TestPg19;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
pub(super) async fn exercise(pg: &TestPg19, c: &TenantCtx) -> Result<(), String> {
    let id = DocumentId::generate();
    let mut payload = json!({"docId":id,"docType":"REGISTER_MOVEMENT","directionId":PrefixedUlid::generate("dir").map_err(|e|e.to_string())?,"economicDate":"2026-03-02","currency":"USD"});
    let (pool, app) = host(pg, c).await?;
    let (status, replayed, original) = post(
        &app,
        "/api/v1/metadata/commands/doc.draft.create",
        "metadata-http-create",
        &payload,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&original)
    );
    assert!(!replayed);
    drop(app);
    pool.close().await;
    let (pool, app) = host(pg, c).await?;
    let (status, replayed, bytes) = post(
        &app,
        "/api/v1/metadata/commands/doc.draft.create",
        "metadata-http-create",
        &payload,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert!(replayed);
    assert_eq!(bytes, original);
    let req = Request::get(format!(
        "/api/v1/metadata/views/doc.header?filters=%7B%22docId%22%3A%22{id}%22%7D"
    ))
    .header("Authorization", "Bearer metadata-session")
    .body(Body::empty())
    .map_err(|e| e.to_string())?;
    let read = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    assert_eq!(read.status(), StatusCode::OK);
    let value: Value = serde_json::from_slice(
        &read
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes(),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(value["data"]["status"], "DRAFT");
    payload["currency"] = json!("EUR");
    assert_eq!(
        post(
            &app,
            "/api/v1/metadata/commands/doc.draft.create",
            "metadata-http-create",
            &payload
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    drop(app);
    pool.close().await;
    Ok(())
}

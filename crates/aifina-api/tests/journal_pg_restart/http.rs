//! Authoritative entry and reversal IDs in the leased HTTP transaction.
use super::http_host::{host, post};
use aifina_core::{JournalEntryId, TenantCtx};
use aifina_testkit::TestPg19;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
pub(super) async fn exercise(pg: &TestPg19, ctx: &TenantCtx, manual: &Value) -> Result<(), String> {
    let (pool, app) = host(pg, ctx).await?;
    let path = "/api/v1/ledger/manual-operations";
    let (status, replay, bytes) = post(&app, path, "journal-http-manual", manual).await?;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(!replay);
    let response: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let target = response["data"]["entryId"]
        .as_str()
        .ok_or("missing entry ID")?;
    let reverse_path = format!("/api/v1/ledger/entries/{target}/red-storno");
    let mut command = json!({"occurredOn":"2026-03-06","reason":"duplicate"});
    let (status, _, reversed) = post(&app, &reverse_path, "journal-http-reverse", &command).await?;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&reversed)
    );
    drop(app);
    pool.close().await;
    let (pool, app) = host(pg, ctx).await?;
    assert_eq!(
        post(&app, path, "journal-http-manual", manual).await?,
        (StatusCode::CREATED, true, bytes)
    );
    assert_eq!(
        post(&app, &reverse_path, "journal-http-reverse", &command).await?,
        (StatusCode::CREATED, true, reversed.clone())
    );
    let wire: Value = serde_json::from_slice(&reversed).map_err(|e| e.to_string())?;
    let id = wire["data"]["stornoEntryId"]
        .as_str()
        .ok_or("missing stored reversal")?;
    let url = format!(
        "/api/v1/metadata/views/fin.journal_entry?filters=%7B%22entryId%22%3A%22{id}%22%7D"
    );
    let req = Request::get(url)
        .header("Authorization", "Bearer metadata-session")
        .body(Body::empty())
        .map_err(|e| e.to_string())?;
    let response = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    assert_eq!(value["data"]["identities"][0]["id"], json!(id));
    command["entryId"] = json!(JournalEntryId::generate());
    assert_eq!(
        post(&app, &reverse_path, "journal-http-conflict", &command)
            .await?
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    drop(app);
    pool.close().await;
    Ok(())
}

//! `PROP-P3.4-02` (F01 concurrent double-clearing race) and real Axum HTTP pre-admitted route checks.

use std::sync::Arc;

use aifina_core::TenantCtx;
use aifina_store_pg::PgSemanticQuery;
use aifina_testkit::{TestPg19, settlement_scenario::SettlementScenario};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::http_host::{host, post};
use super::{command, query};

pub(super) async fn verify_concurrent_double_clearing_race(
    bus: Arc<crate::pg_session::SessionBus>,
    reads: &PgSemanticQuery,
    c: &TenantCtx,
    scenario: &SettlementScenario,
) -> Result<(), String> {
    // 20 concurrent Tokio tasks posting 20 invoices of 1_000_000 minor against ONE 12_200_000 advance!
    // ContractAdvisoryLock serializes them with 0 deadlocks, 0 negative balances, and exact:
    // - open_advance_amount = 0
    // - open_advance_vat = 0
    // - open_obligation_amount = 20_000_000 - 12_200_000 = 7_800_000!
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..20 {
        let bus = bus.clone();
        let ctx = c.clone();
        let call = scenario.race_invoice_call(i);
        tasks.spawn(async move { command(&bus, &ctx, call).await });
    }
    let mut succeeded = 0usize;
    while let Some(res) = tasks.join_next().await {
        match res.map_err(|e| e.to_string())? {
            Ok(_) => succeeded += 1,
            Err(e) => return Err(format!("concurrent invoice failed (deadlock/race): {e}")),
        }
    }
    if succeeded != 20 {
        return Err(format!(
            "expected all 20 concurrent invoices to commit, got {succeeded}"
        ));
    }

    let items = query(
        reads,
        c,
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": scenario.race_party, "contractId": scenario.race_contract}),
    )
    .await?;
    let arr = items.as_array().ok_or("expected fin.open_items array")?;
    let mut open_adv = 0_i64;
    let mut open_vat = 0_i64;
    let mut open_obl = 0_i64;
    let mut cleared_total = 0_i64;
    for item in arr {
        let oa: i64 = item["openAmount"]["minor"]
            .as_str()
            .ok_or("openAmount")?
            .parse()
            .map_err(|e: std::num::ParseIntError| e.to_string())?;
        let orig: i64 = item["origAmount"]["minor"]
            .as_str()
            .ok_or("origAmount")?
            .parse()
            .map_err(|e: std::num::ParseIntError| e.to_string())?;
        let ov: i64 = item["openVat"]["minor"]
            .as_str()
            .ok_or("openVat")?
            .parse()
            .map_err(|e: std::num::ParseIntError| e.to_string())?;
        if oa < 0 || ov < 0 {
            return Err(format!("negative balance after race: {item}"));
        }
        match item["itemKind"].as_str() {
            Some("AR_ADVANCE") => {
                open_adv += oa;
                open_vat += ov;
            }
            Some("AR_INVOICE") => {
                open_obl += oa;
                cleared_total += orig - oa;
            }
            _ => {}
        }
    }
    if open_adv != 0 || open_vat != 0 || cleared_total != 12_200_000 || open_obl != 7_800_000 {
        return Err(format!(
            "PROP-P3.4-02 mismatch: open_adv={open_adv} open_vat={open_vat} cleared={cleared_total} open_obl={open_obl}"
        ));
    }
    Ok(())
}

pub(super) async fn verify_http_pre_admitted_route(
    pg: &TestPg19,
    c: &TenantCtx,
    scenario: &SettlementScenario,
) -> Result<(), String> {
    let (pool, app) = host(pg, c).await?;
    let path = "/api/v1/metadata/commands/settlement.invoice.post";
    let payload = scenario.http_invoice_payload();
    let (status, replay, bytes) = post(&app, path, "settle-http-inv-1", &payload).await?;
    if status != StatusCode::CREATED || replay {
        return Err(format!(
            "HTTP settlement.post_invoice failed: status={status} replay={replay} body={}",
            String::from_utf8_lossy(&bytes)
        ));
    }
    let wire: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let entry_id = wire["entryId"]
        .as_str()
        .or_else(|| wire["data"]["entryId"].as_str())
        .ok_or_else(|| format!("missing entryId in HTTP settlement receipt: {wire}"))?;
    let _ = entry_id;

    // Close pool and verify byte-identical replay after HTTP host restart!
    drop(app);
    pool.close().await;

    let (pool, app) = host(pg, c).await?;
    let (r_status, r_replay, r_bytes) = post(&app, path, "settle-http-inv-1", &payload).await?;
    if r_status != StatusCode::CREATED || !r_replay || r_bytes != bytes {
        return Err(format!(
            "HTTP replay mismatch: status={r_status} replay={r_replay}"
        ));
    }

    // Verify HTTP semantic query view read (`fin.open_items`)!
    let url = format!(
        "/api/v1/metadata/views/fin.open_items?filters=%7B%22bookCode%22%3A%22RSBU%22%2C%22partyId%22%3A%22{}%22%2C%22contractId%22%3A%22{}%22%7D",
        scenario.rc_party, scenario.rc_contract
    );
    let req = Request::get(url)
        .header("Authorization", "Bearer metadata-session")
        .body(Body::empty())
        .map_err(|e| e.to_string())?;
    let resp = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    if resp.status() != StatusCode::OK {
        return Err(format!(
            "HTTP view fin.open_items returned {}",
            resp.status()
        ));
    }
    let body_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let v: Value = serde_json::from_slice(&body_bytes).map_err(|e| e.to_string())?;
    if !v["data"].is_array() || v["data"].as_array().is_none_or(Vec::is_empty) {
        return Err(format!(
            "expected non-empty fin.open_items array via HTTP, got {v}"
        ));
    }

    drop(app);
    pool.close().await;
    Ok(())
}

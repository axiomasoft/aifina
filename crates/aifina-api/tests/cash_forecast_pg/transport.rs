//! GET selects an existing immutable projection. POST creates one durable HTTP receipt.
use super::*;
use aifina_core::canonicalize_jcs_bytes;
use authenticated_http::{http_post_as, open_http_host};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PATH: &str = "/api/v1/treasury/forecast";
async fn get(app: &Router, case: Case, currency: &str, status: u16) -> Check<Value> {
    let path = format!(
        "{PATH}?asOfDay={}&currency={currency}&horizonDays={}",
        case.day, case.days
    );
    let response = app
        .clone()
        .oneshot(
            Request::get(path)
                .header("Authorization", "Bearer finance")
                .body(Body::empty())?,
        )
        .await?;
    let actual = response.status().as_u16();
    let raw = response.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(actual, status, "{body}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&body)?);
    Ok(body)
}

pub(super) async fn exercise(pg: &TestPg19, c: &TenantCtx, saved: &[Saved]) -> Check {
    let (pool, app) = open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus::licensed_bus,
        &[("finance", "cfo")],
        |_| {},
    )
    .await?;
    for (case, row) in EXPECT.iter().zip(saved) {
        for _ in 0..2 {
            let v = get(&app, *case, "RUB", 200).await?;
            case.view(&v["data"], &row.id)?;
        }
    }
    let missing = get(&app, EXPECT[4], "USD", 404).await?;
    assert_eq!(missing["code"], "aifina.treasury.forecast_missing");
    assert_eq!(missing["status"], 404);
    assert_eq!(
        missing["type"],
        "urn:axioma:problem:unknown:aifina:treasury:forecast_missing"
    );
    assert_eq!(persisted(&pool, c, 6).await?, saved);

    let key = "forecast-http-repeat-2026";
    let case = EXPECT[4];
    let (status, replay, raw) = http_post_as(&app, "finance", PATH, key, &case.filters()).await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    assert!(!replay);
    let receipt: Value = serde_json::from_slice(&raw)?;
    let id = receipt["data"]["aggregateId"]
        .as_str()
        .ok_or("HTTP aggregate")?;
    assert_ne!(id, saved[4].id);
    let (status, replay, again) = http_post_as(&app, "finance", PATH, key, &case.filters()).await?;
    assert_eq!(status, 201);
    assert!(replay);
    assert_eq!(raw, again);
    // Barrier 9 records the HTTP method and route template as the receipt command type.
    let mut tx = role_tx(&pool, c, "axioma_app", false).await?;
    let (receipt_id,body):(String,String)=sqlx::query_as(
        "SELECT id,result_json FROM cmd_receipt WHERE idempotency_key=$1
        AND command_type='POST /api/v1/treasury/forecast' AND status='COMPLETED' AND status_code=201")
        .bind(key).fetch_one(tx.conn()).await?;
    assert_eq!(receipt_id, receipt["meta"]["cmdReceiptId"]);
    assert_eq!(body.as_bytes(), raw.as_ref());
    tx.commit().await?;
    let (status, _, raw) = http_post_as(&app, "finance", PATH, key, &EXPECT[5].filters()).await?;
    let conflict: Value = serde_json::from_slice(&raw)?;
    assert_eq!(status, 422, "{conflict}");
    assert_eq!(conflict["status"], 422);
    assert_eq!(conflict["code"], "aifina.idempotency.fingerprint_mismatch");
    assert_eq!(
        conflict["type"],
        "urn:axioma:problem:idempotency:fingerprint-mismatch"
    );
    case.view(&get(&app, case, "RUB", 200).await?["data"], id)?;
    counts(&pool, c, 7).await?;
    drop(app);
    pool.close().await;
    coherent_sources(pg, c, saved).await
}

async fn coherent_sources(pg: &TestPg19, c: &TenantCtx, saved: &[Saved]) -> Check {
    let (pool, bus, q) = open(pg, &[c]).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &[c]))?;
    let case = EXPECT[4];
    for i in 0..6 {
        let barrier = tokio::sync::Barrier::new(2);
        let update = async {
            let mut tx = role_tx(&pool, c, "axioma_app", true).await?;
            let (cash, tax) = if i % 2 == 0 {
                (62_000_000_i64, 81_000_000_i64)
            } else {
                (60_000_000, 80_000_000)
            };
            let balance=sqlx::query("UPDATE bnk_daily_balance SET opening_minor=$1,closing_minor=$1,gl_closing_minor=$1 WHERE account_id=$2 AND balance_date=$3")
                .bind(cash).bind(CASH).bind(DECEMBER).execute(tx.conn()).await?;
            assert_eq!(balance.rows_affected(), 1);
            barrier.wait().await;
            let obligation = sqlx::query("UPDATE tax_obligation SET amount_minor=$1 WHERE id=$2")
                .bind(tax)
                .bind(YEAR_END)
                .execute(tx.conn())
                .await?;
            assert_eq!(obligation.rows_affected(), 1);
            tx.commit().await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let project = async {
            barrier.wait().await;
            Ok::<_, Box<dyn std::error::Error>>(
                send(
                    &bus,
                    c,
                    Call::new(GENERATE, &format!("concurrent-{i}"), case.filters()),
                )
                .await?,
            )
        };
        let (_, receipt) = tokio::try_join!(update, project)?;
        assert!(!receipt.idempotency_replayed);
        let v = read(&q, c, case.filters()).await?;
        assert_eq!(v["id"], receipt.data["aggregateId"]);
        if v["freeCashB0"] == money(35_000_000) {
            case.view(
                &v,
                receipt.data["aggregateId"].as_str().ok_or("projection")?,
            )?;
        } else {
            assert_eq!(v["freeCashB0"], money(37_000_000));
            assert_eq!(v["ensUpcomingReserve"], money(66_000_000));
            assert_eq!(v["minBalance"], quantiles(-29_000_000));
            assert_eq!(
                v["firstGapDays"],
                json!(["2026-12-30", "2026-12-30", "2026-12-30"])
            );
            assert_eq!(v["dailySeries"][27]["p50"], money(37_000_000));
            assert_eq!(v["dailySeries"][28]["p50"], money(-29_000_000));
        }
    }
    counts(&pool, c, 13).await?;
    drop((bus, q));
    pool.close().await;
    let (pool, bus, q) = open(pg, &[c]).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &[c]))?;
    let replay = send(&bus, c, case.call()).await?;
    assert!(replay.idempotency_replayed);
    saved[4].check(&replay);
    let mut tx = role_tx(&pool, c, "axioma_app", false).await?;
    let (series,trace,plan):(String,String,String)=sqlx::query_as(
        "SELECT daily_series_jcs,drilldown_trace_jcs,gap_cover_plan_jcs FROM trs_cash_forecast_snap WHERE id=$1")
        .bind(&saved[4].id).fetch_one(tx.conn()).await?;
    case.stored(&series, &trace, &plan)?;
    tx.commit().await?;
    counts(&pool, c, 13).await?;
    drop((bus, q));
    pool.close().await;
    Ok(())
}

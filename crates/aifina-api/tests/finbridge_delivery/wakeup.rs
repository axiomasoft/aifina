use super::*;
use aifina_api::{WireSignatureInput, build_router};
use aifina_store_pg::{PgStoreError, with_pg_tx_hook};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;

const PATH: &str = "/api/v1/seams/finbridge/wakeup";
const NOW: i64 = 1_800_000_000;
const UNAUTH: &str = "aifina.auth.unauthenticated";

#[derive(Clone, Copy, PartialEq)]
enum Hint {
    Rollback,
    Initial,
    Retry,
    Seller,
    Subscriber,
    BodyOnly,
    WrongKey,
    WrongTarget,
    Bearer,
    Stale,
    Ambiguous,
    Disabled,
    OtherSigner,
}
use Hint::*;

async fn call(
    w: &Worker,
    wire: &Value,
    hint: Hint,
    expected: u16,
    code: &str,
) -> TestResult<Value> {
    let n = hint as u8;
    let bytes = canonicalize_jcs_bytes(wire)?;
    let target = if hint == WrongTarget {
        "/api/v1/seams/finbridge/wakeup?other=1"
    } else {
        PATH
    };
    let mut signature = WireSignatureInput {
        method: "POST",
        target,
        timestamp_secs: NOW + i64::from(n),
        nonce: &format!("delivery-nonce-{n:04}"),
        jcs_body: &bytes,
    }
    .header_value(
        if hint == OtherSigner {
            "other"
        } else {
            "billing"
        },
        &signer(),
    );
    if hint == BodyOnly {
        signature = signed_payload(&signer(), 0, wire)["signature"]
            .as_str()
            .unwrap()
            .into();
    }
    let key = if hint == WrongKey {
        "0".repeat(64)
    } else {
        jcs_sha256_hex(wire)?
    };
    let mut req = Request::post(PATH)
        .header("content-type", "application/json")
        .header(SIG, signature)
        .header("idempotency-key", key);
    if hint == Bearer {
        req = req.header("authorization", "Bearer user");
    }
    let resp = build_router(w.state.clone())
        .oneshot(req.body(Body::from(bytes))?)
        .await?;
    let status = resp.status().as_u16();
    let media = resp.headers()["content-type"].to_str()?.to_owned();
    let raw = to_bytes(resp.into_body(), 65536).await?;
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(status, expected, "{body}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&body)?);
    if expected == 202 {
        assert_eq!(
            body["data"],
            json!({"aggregateId":w.ctx.org_id,"status":"QUEUED"})
        );
    } else {
        assert_eq!(media, "application/problem+json; charset=utf-8");
        assert_eq!(body["status"], expected);
        assert_eq!(body["code"], code, "{body}");
    }
    Ok(body)
}

async fn hints(h: &Host, expected: (i64, i64, i64)) -> TestResult {
    let counts = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT
        (SELECT count(*) FROM cmd_receipt WHERE status='COMPLETED' AND status_code=202),
        (SELECT count(*) FROM sys_outbox WHERE topic='seams.finbridge.wakeup'),
        (SELECT count(*) FROM org_setting WHERE key LIKE 'finbridge.tail.%' AND value='10450')",
    )
    .fetch_one(&h.owner)
    .await?;
    assert_eq!(counts, expected);
    Ok(())
}

#[tokio::test]
async fn signed_hint_is_atomic_and_authorized_before_replaying_http_receipt() -> TestResult {
    let (h, mut w) = open("wakeup").await?;
    Arc::get_mut(&mut w.state)
        .unwrap()
        .wire_verifying_keys
        .insert("other".into(), signer().verifying_key());
    w.state.set_clock_override_epoch_secs(Some(NOW));
    let mut wire = w.envelope("finbridge.accounting.wakeup.v1");
    wire["cursorSeq"] = json!("10450");
    let rollback: aifina_store_pg::PgTx2Hook = Arc::new(|_| {
        Box::pin(async {
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code(STORAGE, "injected Tx2 rollback").with_status(500),
            ))
        })
    });
    with_pg_tx_hook(rollback, call(&w, &wire, Rollback, 500, STORAGE)).await?;
    hints(&h, (0, 0, 0)).await?;
    let original = call(&w, &wire, Initial, 202, "").await?;
    call(&w, &wire, Initial, 401, UNAUTH).await?;
    let retry = call(&w, &wire, Retry, 202, "").await?;
    assert_eq!(
        retry["meta"]["cmdReceiptId"],
        original["meta"]["cmdReceiptId"]
    );
    let receipt: String = sqlx::query_scalar(
        "SELECT id FROM cmd_receipt WHERE status='COMPLETED' AND status_code=202",
    )
    .fetch_one(&h.owner)
    .await?;
    assert_eq!(retry["meta"]["cmdReceiptId"], receipt);
    for (n, field) in [(Seller, "sellerRef"), (Subscriber, "subscriberRef")] {
        let mut other = wire.clone();
        other[field] = json!("foreign");
        call(&w, &other, n, 403, DENIED).await?;
    }
    for (n, status, code) in [
        (BodyOnly, 401, UNAUTH),
        (WrongKey, 403, DENIED),
        (WrongTarget, 401, UNAUTH),
        (Bearer, 403, DENIED),
        (OtherSigner, 403, DENIED),
    ] {
        call(&w, &wire, n, status, code).await?;
    }
    w.state.set_policy_epoch(&w.ctx.org_id, 2);
    call(&w, &wire, Stale, 403, DENIED).await?;
    w.state.set_policy_epoch(&w.ctx.org_id, 1);
    Arc::get_mut(&mut w.state)
        .unwrap()
        .finbridge
        .push(w.sub.clone());
    call(&w, &wire, Ambiguous, 403, DENIED).await?;
    Arc::get_mut(&mut w.state).unwrap().finbridge.clear();
    call(&w, &wire, Disabled, 403, DENIED).await?;
    check(w.tick().await.unwrap_err(), 403, DENIED);
    hints(&h, (1, 1, 1)).await?;
    w.prefix((0, 0, 0)).await?;
    let data = w.svc.inspect(&h.query, &w.ctx, json!({})).await?.data;
    assert_eq!(data["effectVersion"], "0");
    Ok(())
}

#[tokio::test]
async fn periodic_poll_and_ordered_shutdown_preserve_unconfirmed_posting_and_noop() -> TestResult {
    let (h, _, _) = signed_setup::seed("shutdown", Case::Osno).await?;
    let w = Worker::new(&h.runtime, &h.ctx)?;
    w.svc.revoke();
    w.sub.prepare(&w.state).await?;
    let capture = |cursor: &str| -> TestResult<Value> {
        let signed = delivery(&signer(), 0, |f| {
            f["money"]["amount"] = json!("0.01");
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            f["cursorSeq"] = json!(cursor);
        });
        Ok(serde_json::from_str(signed["body"].as_str().unwrap())?)
    };
    w.get(
        0,
        &[capture("2")?, capture("8")?, member(&signer(), 19, false)],
    );
    w.post(19, None);
    // No HTTP hint. The first interval alone must poll and commit the page.
    let stop = CancellationToken::new();
    let (sub, state, token) = (w.sub.clone(), w.state.clone(), stop.clone());
    let run = tokio::spawn(async move { sub.run(&state, Duration::from_secs(3600), token).await });
    timeout(WAIT, async {
        while w.queued() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    stop.cancel();
    timeout(WAIT, run).await???;
    w.prefix((19, 19, 0)).await?;
    let outcomes: Vec<(i64, String)> =
        sqlx::query_as("SELECT cursor_seq,outcome FROM finbridge_delivery ORDER BY 1")
            .fetch_all(&h.owner)
            .await?;
    assert_eq!(
        outcomes,
        [
            (2, "POSTED".into()),
            (8, "DUPLICATE".into()),
            (19, "QUARANTINED".into())
        ]
    );
    let stop = CancellationToken::new();
    stop.cancel();
    let joined = aifina_api::workers::finbridge::start_finbridge(w.state.clone(), stop).await;
    timeout(WAIT, joined).await??;
    check(w.tick().await.unwrap_err(), 403, DENIED);
    w.prefix((19, 19, 0)).await?;
    let (h, w) = restart(h, w).await?;
    w.svc.revoke();
    w.sub.prepare(&w.state).await?;
    w.ack(19);
    w.get(19, &[]);
    w.tick().await?;
    assert_eq!(w.queued(), 0);
    w.prefix((19, 19, 19)).await?;
    let rows:Vec<(i64,i64,String)>=sqlx::query_as("SELECT orig_amount_minor,open_amount_minor,currency FROM fin_open_item WHERE item_kind='AR_ADVANCE'").fetch_all(&h.owner).await?;
    assert_eq!(rows, [(1, 1, "RUB".into())]);
    Ok(())
}

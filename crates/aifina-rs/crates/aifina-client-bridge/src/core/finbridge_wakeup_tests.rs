use super::*;
use aifina_api::{WireSignatureInput, build_router};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;
const TARGET: &str = "/api/v1/seams/finbridge/wakeup";
const NOW: i64 = 1_800_000_000;

async fn call(
    state: Arc<ApiState>,
    target: &str,
    body: &str,
    sig: &str,
    key: &str,
    bearer: bool,
) -> TestResult<(u16, Value)> {
    let mut req = Request::post(target)
        .header("content-type", "application/json")
        .header("X-Axioma-Wire-Signature", sig)
        .header("Idempotency-Key", key);
    if bearer {
        req = req.header("authorization", "Bearer user");
    }
    let resp = build_router(state)
        .oneshot(req.body(Body::from(body.to_owned()))?)
        .await?;
    Ok((
        resp.status().as_u16(),
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 16).await?)?,
    ))
}

#[tokio::test]
async fn bound_donor_golden_enqueues_once_and_rechecks_before_cached_accepted() -> TestResult {
    let (_dir, _, _, _, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = seed(engine).await?;
    let signer = SigningKey::from_bytes(&[2; 32]);
    let golden: Value = serde_json::from_str(include_str!("finbridge_wakeup.json"))?;
    let body = golden["canonicalBody"].as_str().unwrap();
    let value: Value = serde_json::from_str(body)?;
    let mut svc = service(&ctx, &signer);
    let source = &mut Arc::get_mut(&mut svc).unwrap().source;
    source.tenant_ref = value["tenantRef"].as_str().unwrap().into();
    source.subscriber_ref = value["subscriberRef"].as_str().unwrap().into();
    source.source.installation_ref = value["installationRef"].as_str().unwrap().into();
    source.source.seller_ref = value["sellerRef"].as_str().unwrap().into();
    source.source.environment = value["environment"].as_str().unwrap().into();
    source.source.keys = [("key".into(), signer.verifying_key())].into();
    let gateway = Arc::new(Gateway::default());
    let (mut state, sub) = host(engine, &svc, &ctx, &gateway)?;
    state.wire_verifying_keys = [
        ("key".into(), signer.verifying_key()),
        (
            "other".into(),
            SigningKey::from_bytes(&[4; 32]).verifying_key(),
        ),
    ]
    .into();
    svc.revoke();
    assert!(sub.prepare(&state).await.is_err());
    assert_eq!(sub.tick(&state).await.unwrap_err().status, 403);
    super::super::matrix_native::provision(engine).await?;
    sub.prepare(&state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    let mut state = Arc::new(state);
    let key = golden["idempotencyKey"].as_str().unwrap();
    let sig = golden["signatureHeader"].as_str().unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(signer.verifying_key().as_bytes()),
        golden["publicKey"]
    );
    let fresh = |n: u8, b: &str, kid: &str, sk: &SigningKey, target: &str| {
        WireSignatureInput {
            method: "POST",
            target,
            timestamp_secs: NOW + i64::from(n % 2),
            nonce: &format!("delivery-nonce-{n:04}"),
            jcs_body: b.as_bytes(),
        }
        .header_value(kid, sk)
    };
    // Start the periodic worker, consume its initial poll, then hold the timer well
    // beyond the test. A failed enqueue must leave it idle until the successful hint.
    let period = std::time::Duration::from_secs(3600);
    let cancel = CancellationToken::new();
    gateway.expect(&svc, 0, Some(&[]), None, &signer);
    let runner = {
        let state = state.clone();
        let sub = sub.clone();
        let stop = cancel.clone();
        tokio::spawn(async move { sub.run(&state, period, stop).await })
    };
    let polled = async || {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !gateway.0.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
    };
    polled().await?;
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("CREATE TRIGGER reject_hint BEFORE INSERT ON local_cmd_receipt WHEN NEW.command_type='seams.finbridge.wakeup' BEGIN SELECT RAISE(ABORT,'enqueue rollback'); END;")?;
    tx.commit()?;
    let mut next = value.clone();
    next["cursorSeq"] = json!("10451");
    let bytes = canonicalize_jcs_string(&next)?;
    let bad = fresh(11, &bytes, "key", &signer, TARGET);
    let (code, _) = call(
        state.clone(),
        TARGET,
        &bytes,
        &bad,
        &jcs_sha256_hex(&next)?,
        false,
    )
    .await?;
    assert!(code >= 400);
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE command_type=?1",
            [WAKEUP],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    tx.conn()?.execute_batch("DROP TRIGGER reject_hint")?;
    tx.commit()?;
    gateway.expect(&svc, 0, Some(&[]), None, &signer);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), polled())
            .await
            .is_err()
    );
    let (code, res) = call(state.clone(), TARGET, body, sig, key, false).await?;
    assert_eq!(code, 202, "{res}");
    polled().await?;
    cancel.cancel();
    runner.await??;
    assert_eq!(res["data"], json!({"status":"QUEUED"}));
    assert_eq!(
        call(state.clone(), TARGET, body, sig, key, false).await?.0,
        401
    );
    let retry = fresh(1, body, "key", &signer, TARGET);
    assert_eq!(
        call(state.clone(), TARGET, body, &retry, key, false).await?,
        (202, res)
    );
    let fail = async |n, b: &str, k: &str, bearer, target: &str| {
        let sig = fresh(n, b, "key", &signer, target);
        call(state.clone(), target, b, &sig, k, bearer).await
    };
    assert_eq!(
        fail(2, body, "incorrect-content-hash", false, TARGET)
            .await?
            .0,
        403
    );
    assert_eq!(fail(3, body, key, true, TARGET).await?.0, 403);
    let query = format!("{TARGET}?x=1");
    assert_eq!(fail(4, body, key, false, &query).await?.0, 403);
    for (n, field) in [(5, "sellerRef"), (6, "subscriberRef")] {
        let mut other = value.clone();
        other[field] = json!("other");
        assert_eq!(
            fail(
                n,
                &canonicalize_jcs_string(&other)?,
                &jcs_sha256_hex(&other)?,
                false,
                TARGET
            )
            .await?
            .0,
            403
        );
    }
    let sig = fresh(7, body, "other", &SigningKey::from_bytes(&[4; 32]), TARGET);
    assert_eq!(
        call(state.clone(), TARGET, body, &sig, key, false).await?.0,
        403
    );
    let legacy = signed_payload(&signer, 0, &value);
    assert_eq!(
        call(
            state.clone(),
            TARGET,
            body,
            legacy["signature"].as_str().unwrap(),
            key,
            false
        )
        .await?
        .0,
        401
    );
    state.set_policy_epoch(&ctx.org_id, 2);
    assert_eq!(fail(8, body, key, false, TARGET).await?.0, 403);
    state.set_policy_epoch(&ctx.org_id, 1);
    Arc::get_mut(&mut state)
        .unwrap()
        .finbridge
        .push(sub.clone());
    assert_eq!(
        call(
            state.clone(),
            TARGET,
            body,
            &fresh(9, body, "key", &signer, TARGET),
            key,
            false
        )
        .await?
        .0,
        403
    );
    Arc::get_mut(&mut state).unwrap().finbridge.clear();
    assert_eq!(
        call(
            state.clone(),
            TARGET,
            body,
            &fresh(10, body, "key", &signer, TARGET),
            key,
            false
        )
        .await?
        .0,
        403
    );
    assert_eq!(sub.tick(&state).await.unwrap_err().status, 403);
    assert_eq!(
        svc.prefix(state.semantic_query.as_ref(), &ctx)
            .await?
            .processed,
        0
    );
    let tx = engine.host.begin_immediate_write().await?;
    let count: i64 = tx.conn()?.query_row(
        "SELECT count(*) FROM local_cmd_receipt WHERE command_type=?1",
        [WAKEUP],
        |r| r.get(0),
    )?;
    assert_eq!(count, 1);
    tx.commit()?;
    Ok(())
}

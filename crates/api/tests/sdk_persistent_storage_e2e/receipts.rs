//! Receipt scope and cancellation through the real HTTP pipeline.
#![forbid(unsafe_code)]

use super::*;
use tokio::time::{Duration, timeout};
use tower::ServiceExt;

pub(super) async fn scope_mismatch(reader: &Replica, user: &BearerSession, post: &str) -> Result {
    for session in [
        session_for(user.org_id.clone(), 3, 1),
        session_for(user.org_id.clone(), 1, 2),
    ] {
        reader
            .state
            .set_policy_epoch(&session.org_id, session.policy_epoch);
        let jwt = make_jwt(&reader.state, &session);
        let request = Request::post(post)
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "sdk-persist-claim-post-000001")
            .body(Body::from(canonicalize_jcs_bytes(&json!({"expectedVersion":2}))?))?;
        let (status, problem, _) = send_json(&reader.app, request).await?;
        assert_eq!(status.as_u16(), 422, "{problem}");
        assert_eq!(problem["code"], "aifina.idempotency.fingerprint_mismatch");
    }
    Ok(())
}

async fn wait_for_receipt(pod: &Pod, user: &BearerSession, key: &str, status: &str) -> Result {
    timeout(Duration::from_secs(5), async {
        loop {
            let found: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2 AND status=$3)",
            )
            .bind(user.org_id.as_str())
            .bind(key)
            .bind(status)
            .fetch_one(&pod.admin)
            .await?;
            if found {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await??;
    Ok(())
}

pub(super) async fn cancel_after_begin_commit(
    replica: &Replica,
    pod: &Pod,
    user: &BearerSession,
) -> Result {
    let key = "claims-cancel-committing-001";
    let request = Request::post(CREATE)
        .header(header::AUTHORIZATION, format!("Bearer {}", replica.jwt))
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", key)
        .body(Body::from(canonicalize_jcs_bytes(&json!({
            "economicDate":"2026-06-01", "fields":{"vendor":"ACME"}
        }))?))?;
    // Block the document write without blocking either receipt transaction.
    let mut lock = pod.admin.begin().await?;
    sqlx::query("LOCK TABLE sdk_documents IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await?;
    tokio::select! {
        result = replica.app.clone().oneshot(request) => {
            return Err(format!("request completed before cancellation: {:?}", result?.status()).into());
        }
        observed = wait_for_receipt(pod, user, key, "COMMITTING") => observed?,
    }
    lock.rollback().await?;
    wait_for_receipt(pod, user, key, "AMBIGUOUS").await
}

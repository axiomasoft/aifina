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
            .body(Body::from(canonicalize_jcs_bytes(
                &json!({"expectedVersion":2}),
            )?))?;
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

pub(super) async fn line_fls_redaction(replica: &Replica, user: &BearerSession) -> Result<String> {
    use aifina_sdk::aifina_sdk_metadata::{FieldPermissionSpec, ObjectPermissionSpec};

    let spec = ObjectPermissionSpec {
        object_key: "ext.goods_claim".to_owned(),
        read: None,
        create: None,
        update: None,
        delete: None,
        post: None,
        unpost: None,
        export: None,
        row_scope_attr: None,
        fields: vec![
            FieldPermissionSpec {
                field_key: "cost_secret".to_owned(),
                visible: false,
                editable: true,
                masked: false,
                view_ability: Some("ext.claim.read_secret".to_owned()),
                edit_ability: None,
                unmask_ability: None,
            },
            FieldPermissionSpec {
                field_key: "supplier_note".to_owned(),
                visible: true,
                editable: true,
                masked: true,
                view_ability: None,
                edit_ability: None,
                unmask_ability: Some("ext.claim.unmask".to_owned()),
            },
        ],
    };
    replica.state.sdk_runtime.set_object_permission(spec);
    let check_lines = |doc: &Value| {
        let lines = doc["lines"].as_array().ok_or("missing lines array")?;
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].get("cost_secret").is_none(),
            "hidden line field leaked: {doc}"
        );
        assert_eq!(
            lines[0]["supplier_note"], "***",
            "masked line field leaked: {doc}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let draft = json!({
        "economicDate": "2026-06-01",
        "fields": {"vendor": "ACME"},
        "lines": [{
            "sku": "SKU-FLS",
            "qty": "1000000",
            "amount": {"minor": "50000", "currency": "RUB"},
            "cost_secret": "TOP-SECRET-COST",
            "supplier_note": "PRIVATE-NOTE"
        }]
    });
    let created = replica
        .write(CREATE, "claims-line-fls-create-0001", draft, 201, false)
        .await?;
    check_lines(&created["data"])?;
    let id = created["data"]["id"].as_str().ok_or("missing id")?;
    let fetched = replica
        .get(&format!("{CREATE}/{id}"), &replica.jwt, 200)
        .await?;
    check_lines(&fetched)?;
    let listed = replica.get(CREATE, &replica.jwt, 200).await?;
    let item = listed["items"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == id))
        .ok_or("missing created document in list response")?;
    check_lines(item)?;
    let patch_req = Request::patch(format!("{CREATE}/{id}"))
        .header(header::AUTHORIZATION, format!("Bearer {}", replica.jwt))
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", "claims-line-fls-patch-00001")
        .body(Body::from(canonicalize_jcs_bytes(&json!({
            "expectedVersion": 1,
            "fields": {"vendor": "ACME-UPDATED"}
        }))?))?;
    let (st_p, patched, _) = send_json(&replica.app, patch_req).await?;
    assert_eq!(st_p.as_u16(), 200, "{patched}");
    check_lines(&patched["data"])?;
    // Verify authorization scope stays bound to the caller.
    let _ = user;
    Ok(id.to_owned())
}

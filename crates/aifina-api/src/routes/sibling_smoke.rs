use crate::wire::sibling_host;
use crate::{
    ApiConfig, ApiState, build_router,
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, sibling_test_token},
};
use aifina_bridges::sibling::deal::InvoiceRow;
use aifina_core::{CurrencyCode, DocumentId, WireMoney};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
const NOW: i64 = 1_800_000_000;
const ORG: &str = "org_01J00000000000000000000001";
const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";
const FOREIGN: &str = "01963a80-7c10-7000-8000-0000000000db";
type Error = Box<dyn std::error::Error>;

async fn call(
    app: &Router,
    deal: &str,
    body: Option<&Value>,
    jti: &str,
) -> Result<(u16, Value), Error> {
    let (token, _) = sibling_test_token(NOW, NOW + 45, |c| {
        c["active_role_id"] = json!("role_chief_accountant");
        c["jti"] = json!(jti);
    });
    let path = super::sibling_deals::PATH.replace("{dealUuid}", deal);
    let mut req = if body.is_some() {
        Request::post(path)
    } else {
        Request::get(path)
    }
    .header("X-Sibling-Token", token)
    .header("Idempotency-Key", "sibling-invoice-smoke")
    .header("Content-Type", "application/json");
    if body.is_some() {
        let admission = crate::production::WriteAdmissionRequest {
            leader_mode: crate::production::LeaderMode::Command,
            delegation_ref: None,
            expected_aifina_policy_epoch: 1,
            expected_seat_epoch: 6,
            expected_placement_epoch: 7,
            attempt_key: "1857c4c8f4e30617dd393e9a564e25849fef61d7284134dd7bc6dab9346a66cb"
                .to_owned(),
            body_digest_sha256: "aa03ae6ee21bebf39f60b65e62db757415fb3965fff8af59e0af985cdec7510a"
                .to_owned(),
            operation_id: format!("op-{jti}"),
        };
        let grant = aifina_ports::licensing::seat_lease::SeatLeaseGrant {
            lease_id: aifina_core::PrefixedUlid::parse_with_prefix(
                "lse",
                "lse_01J00000000000000000000001",
            )?,
            lease_token: "tok-smoke".to_owned(),
            fencing_seq: 1,
            pool_epoch: 6,
            placement_epoch: 7,
            heartbeat_after_sec: 30,
            expires_at_secs: NOW + 300,
        };
        req = req
            .header(
                crate::production::sibling_write_guard::WRITE_ADMISSION_HEADER,
                aifina_core::canonicalize_jcs_string(&admission)?,
            )
            .header(
                crate::production::sibling_write_guard::SEAT_GRANT_HEADER,
                aifina_core::canonicalize_jcs_string(&grant)?,
            );
    }
    let req = req.body(Body::from(
        body.map(aifina_core::canonicalize_jcs_bytes)
            .transpose()?
            .unwrap_or_default(),
    ))?;
    let response = app.clone().oneshot(req).await?;
    Ok((
        response.status().as_u16(),
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?,
    ))
}
#[tokio::test]
async fn create_then_list_visible_invoice() -> Result<(), Error> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    state.authz.with_lock(|s| {
        s.direction_scopes.insert(
            (ORG.into(), "usr_01J00000000000000000000001".into()),
            vec!["dir_00000000000000000000000006".into()],
        );
        Ok(())
    })?;
    state
        .sibling_write_guard()
        .upsert_seat_lease(crate::production::LiveSeatLease {
            lease_id: "lse_01J00000000000000000000001".to_owned(),
            tenant_id: "ten_01J00000000000000000000001".to_owned(),
            org_id: ORG.to_owned(),
            holder_actor_id: aifina_core::ActorId::parse("usr_01J00000000000000000000001")?,
            fencing_seq: 1,
            pool_epoch: 6,
            placement_epoch: 7,
            expires_at_secs: NOW + 300,
            revoked: false,
        })?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG),
    )?;
    tx.commit()?;
    let state = Arc::new(state);
    let app = build_router(state.clone());
    let form = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let (status, empty) = call(&app, DEAL, None, "empty").await?;
    assert_eq!(status, 200, "{empty}");
    assert_eq!(empty["data"]["invoices"], json!([]));
    let (status, created) = call(&app, DEAL, Some(&form), "first").await?;
    assert_eq!(status, 201, "{created}");
    assert_eq!(
        created["data"]["invoiceId"],
        form["document"]["header"]["id"]
    );
    assert!(
        created["meta"]["cmdReceiptId"]
            .as_str()
            .is_some_and(|s| s.starts_with("cmd_"))
    );
    assert_eq!(
        call(&app, DEAL, Some(&form), "retry").await?,
        (201, created)
    );
    let mut conflicting = form.clone();
    conflicting["renderData"]["form"] = json!("invoice");
    assert_eq!(
        call(&app, DEAL, Some(&conflicting), "conflict").await?.0,
        409
    );
    assert_eq!(
        call(&app, FOREIGN, Some(&form), "foreign-write").await?.0,
        404
    );
    let (status, list) = call(&app, DEAL, None, "list").await?;
    assert_eq!(status, 200, "{list}");
    let rows = list["data"]["invoices"].as_array().ok_or("register")?;
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(r["totalGross"], json!({"minor":"14884","currency":"RUB"}));
    assert_eq!(r["vat"]["minor"], "2684");
    assert_eq!(r["paid"]["minor"], "0");
    assert_eq!(r["status"], "DRAFT");
    assert_eq!(call(&app, FOREIGN, None, "foreign").await?.0, 404);
    let tx = host.begin_immediate_write().await?;
    let counts:(i64,i64,i64,i64,i64)=tx.conn()?.query_row("SELECT (SELECT COUNT(*) FROM doc_primary_header),(SELECT COUNT(*) FROM ext_identity_link WHERE entity_kind='deal_document'),(SELECT COUNT(*) FROM cmd_receipt),(SELECT COUNT(*) FROM sync_outbox),(SELECT COUNT(*) FROM sys_outbox)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    assert_eq!(counts, (1, 1, 1, 1, 1));
    tx.commit()?;
    state.authz.with_lock(|s| {
        s.direction_scopes.clear();
        Ok(())
    })?;
    let (status, page) = call(&app, DEAL, None, "restricted").await?;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["data"]["invoices"], json!([]));
    assert_eq!(
        call(&app, DEAL, Some(&form), "restricted-retry").await?.0,
        404
    );
    Ok(())
}

#[tokio::test]
async fn deal_slot_wire_contract() -> Result<(), Error> {
    let spec: Value = serde_json::from_str(&crate::build_canonical_openapi_jcs())?;
    let ops = &spec["paths"][super::sibling_deals::PATH];
    for method in ["get", "post"] {
        assert_eq!(ops[method]["security"], json!([{"siblingToken":[]}]))
    }
    assert!(
        ops["post"]["parameters"]
            .as_array()
            .ok_or("parameters")?
            .iter()
            .any(|p| p["name"] == "Idempotency-Key"
                && p["in"] == "header"
                && p["required"] == true)
    );
    let amount = WireMoney::new(9_007_199_254_740_993, CurrencyCode::parse("RUB")?);
    let row = InvoiceRow {
        invoice_id: DocumentId::generate(),
        number: "42".into(),
        kind: "INVOICE".into(),
        status: "POSTED".into(),
        total_gross: amount,
        vat: WireMoney::new(0, amount.currency),
        paid: WireMoney::new(0, amount.currency),
        vaulter_ref: None,
        sbp_qr_payload: None,
    };
    let response = jcs_json_response(
        StatusCode::OK,
        &SuccessEnvelope {
            data: row,
            meta: ResponseMeta {
                request_id: "wire".into(),
                cmd_receipt_id: None,
                idempotency_replayed: false,
                policy_epoch: 1,
                next_cursor: None,
            },
        },
        &[],
    );
    let bytes = to_bytes(response.into_body(), 8192).await?;
    assert!(std::str::from_utf8(&bytes)?.contains(r#""minor":"9007199254740993""#));
    Ok(())
}

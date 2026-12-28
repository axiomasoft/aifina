//! Unit and HTTP regression tests for C49a exact sibling draft receipt v2 (`Z288`, `Z291`, N-1).
//!
//! Note: Upstream C48b PG `dispatch_deal_v2_in_tx` is on parallel branch `flexcrm-c48b`
//! (not an ancestor of base `78fc1df9`); these tests synthesize C48b-exact `receiptV2` JSON
//! payloads (marked as local substitutes) to verify `sibling_deals.rs` and `authorized.rs`
//! wire behavior, replay-flag parity, conflict rejection, and N-1 compatibility.

use super::*;
use crate::{
    ApiConfig, ApiState, build_router,
    production::{BackgroundAuthorProfile, LeaderMode, LiveSeatLease, WriteAdmissionRequest},
    routes::sibling_deals::{command_response, receipt_response},
    wire::{sibling_host, sibling_test_token},
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, PrefixedUlid, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandReceipt, licensing::seat_lease::SeatLeaseGrant};
use axum::body::{Body, to_bytes};
use axum::http::Request;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const TENANT: &str = "ten_01J00000000000000000000001";
const ORG: &str = "org_01J00000000000000000000001";
const USER: &str = "usr_01J00000000000000000000001";
const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";
const DIR: &str = "dir_00000000000000000000000006";
const DOC_P3: &str = "doc_00000000000000000000000003";
const DOC_P4: &str = "doc_00000000000000000000000004";
const LEASE_1: &str = "lse_01J00000000000000000000001";

fn ctx_with_epoch(epoch: u64) -> TestResult<TenantCtx> {
    let mut ctx = aifina_testkit::human_ctx("builtin.chief_accountant");
    ctx.tenant_id = TENANT.parse()?;
    ctx.org_id = OrgId::parse(ORG)?;
    ctx.actor_id = ActorId::parse(USER)?;
    ctx.actor_kind = ActorKind::Human;
    ctx.active_role_id = "builtin.chief_accountant".to_owned();
    ctx.policy_epoch = epoch;
    ctx.visible_direction_ids = DIR.to_owned();
    Ok(ctx)
}

fn basis_and_digest(
    source_id: &str,
    part: &str,
    revision: i64,
    line2_minor: &str,
    gross_minor: &str,
) -> TestResult<(String, String, String)> {
    let basis = jcs_sha256_hex(&json!({
        "orgId": ORG,
        "dealId": DEAL,
        "sourceKind": "commerce.invoice",
        "sourceId": source_id,
        "targetKind": "commercial_invoice_draft",
        "settlementPartId": part,
    }))?;
    let body_digest = jcs_sha256_hex(&json!({
        "dealId": DEAL,
        "revision": revision,
        "lines": [
            {"minor": "10000", "currency": "RUB"},
            {"minor": line2_minor, "currency": "RUB"},
        ],
        "totalGross": {"minor": gross_minor, "currency": "RUB"},
    }))?;
    let attempt_key = jcs_sha256_hex(&json!({
        "basisKeySha256": basis,
        "operation": "sibling.deal.create_invoice",
        "revision": revision,
    }))?;
    Ok((basis, body_digest, attempt_key))
}

fn receipt_v2_data(
    basis: &str,
    attempt_key: &str,
    digest: &str,
    doc_id: &str,
    rcp_id: &CommandReceiptId,
    replayed: bool,
) -> Value {
    json!({
        "schemaVersion": "2.0",
        "basisKeySha256": basis,
        "dealId": DEAL,
        "attemptKey": attempt_key,
        "bodyDigestSha256": digest,
        "state": "DRAFT",
        "documentVersion": 1,
        "invoiceId": doc_id,
        "cmdReceiptId": rcp_id.to_string(),
        "idempotencyReplayed": replayed,
    })
}

async fn read_response(resp: axum::response::Response) -> TestResult<(u16, Option<String>, Value)> {
    let status = resp.status().as_u16();
    let hdr = resp
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(resp.into_body(), 1 << 20).await?;
    let val: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(bytes.as_ref(), canonicalize_jcs_string(&val)?.as_bytes());
    Ok((status, hdr, val))
}

#[tokio::test]
async fn z288_receipt_v2_primary_and_replay_sync_flags_and_preserve_ids() -> TestResult {
    let ctx = ctx_with_epoch(7)?;
    let (basis, digest, k4) = basis_and_digest("X", "P3", 4, "24050", "34050")?;
    let q4 = CommandReceiptId::generate();

    // Primary commit: header=false, meta=false, data=false, all 10 v2 fields intact.
    let primary = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false),
    };
    let (status, hdr, body) = read_response(receipt_response(&ctx, primary)).await?;
    assert_eq!(status, 201);
    assert_eq!(hdr.as_deref(), Some("false"));
    assert_eq!(body["meta"]["idempotencyReplayed"], json!(false));
    assert_eq!(body["data"]["idempotencyReplayed"], json!(false));
    assert_eq!(body["data"]["schemaVersion"], json!("2.0"));
    assert_eq!(body["data"]["basisKeySha256"], json!(basis));
    assert_eq!(body["data"]["dealId"], json!(DEAL));
    assert_eq!(body["data"]["attemptKey"], json!(k4));
    assert_eq!(body["data"]["bodyDigestSha256"], json!(digest));
    assert_eq!(body["data"]["state"], json!("DRAFT"));
    assert_eq!(body["data"]["documentVersion"], json!(1));
    assert_eq!(body["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(body["data"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(body["meta"]["cmdReceiptId"], json!(q4.to_string()));

    // Exact replay (same k4, different eventId / fresh jti): stored primary JSON still had
    // idempotencyReplayed=false, yet header, meta, and data MUST ALL become true with same d & q4.
    let replay = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: true,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false),
    };
    let (r_status, r_hdr, r_body) = read_response(receipt_response(&ctx, replay)).await?;
    assert_eq!(r_status, 201);
    assert_eq!(r_hdr.as_deref(), Some("true"));
    assert_eq!(r_body["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(r_body["data"]["idempotencyReplayed"], json!(true));
    assert_eq!(r_body["data"]["invoiceId"], body["data"]["invoiceId"]);
    assert_eq!(r_body["data"]["cmdReceiptId"], body["data"]["cmdReceiptId"]);
    assert_eq!(
        r_body["data"]["basisKeySha256"],
        body["data"]["basisKeySha256"]
    );
    assert_eq!(
        r_body["data"]["bodyDigestSha256"],
        body["data"]["bodyDigestSha256"]
    );

    // Direct command_response also synchronizes v2 flags.
    let direct_replay = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: true,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false),
    };
    let (d_status, d_hdr, d_body) = read_response(command_response(&ctx, direct_replay)).await?;
    assert_eq!(d_status, 201);
    assert_eq!(d_hdr.as_deref(), Some("true"));
    assert_eq!(d_body["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(d_body["data"]["idempotencyReplayed"], json!(true));

    // PG replay rewriter handles both SuccessEnvelope and bare C48b receiptV2 JSON.
    let env_jcs = canonicalize_jcs_string(&body)?;
    let rewritten_env: Value = serde_json::from_str(&rewrite_replayed_jcs_if_v2(&env_jcs)?)?;
    assert_eq!(rewritten_env["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(rewritten_env["data"]["idempotencyReplayed"], json!(true));
    assert_eq!(rewritten_env["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(rewritten_env["data"]["cmdReceiptId"], json!(q4.to_string()));

    let bare_jcs =
        canonicalize_jcs_string(&receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false))?;
    let rewritten_bare: Value = serde_json::from_str(&rewrite_replayed_jcs_if_v2(&bare_jcs)?)?;
    assert_eq!(rewritten_bare["idempotencyReplayed"], json!(true));
    assert_eq!(rewritten_bare["invoiceId"], json!(DOC_P3));
    assert_eq!(rewritten_bare["cmdReceiptId"], json!(q4.to_string()));

    // Separate basis Y for P4 in D produces its own distinct receipt & document IDs.
    let (basis_p4, digest_p4, k4_p4) = basis_and_digest("Y", "P4", 1, "24050", "34050")?;
    assert_ne!(basis_p4, basis);
    let q4_p4 = CommandReceiptId::generate();
    let p4 = CommandReceipt {
        cmd_receipt_id: q4_p4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: receipt_v2_data(&basis_p4, &k4_p4, &digest_p4, DOC_P4, &q4_p4, false),
    };
    let (p4_status, _, p4_body) = read_response(receipt_response(&ctx, p4)).await?;
    assert_eq!(p4_status, 201);
    assert_eq!(p4_body["data"]["invoiceId"], json!(DOC_P4));
    assert_ne!(
        p4_body["data"]["cmdReceiptId"],
        body["data"]["cmdReceiptId"]
    );
    Ok(())
}

#[tokio::test]
async fn z288_event_mode_without_delegation_denied_before_receipt() -> TestResult {
    let state = ApiState::new(ApiConfig::default(), Default::default());
    state.set_clock_override_epoch_secs(Some(NOW));
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-z288".into(),
            org_id: OrgId::parse(ORG)?,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c49a".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    let guard = state.sibling_write_guard();
    guard.upsert_seat_lease(LiveSeatLease {
        lease_id: LEASE_1.to_owned(),
        tenant_id: TENANT.to_owned(),
        org_id: ORG.to_owned(),
        holder_actor_id: ActorId::parse(USER)?,
        fencing_seq: 1,
        pool_epoch: 6,
        placement_epoch: 7,
        expires_at_secs: NOW + 300,
        revoked: false,
    })?;
    let grant = SeatLeaseGrant {
        lease_id: PrefixedUlid::parse_with_prefix("lse", LEASE_1)?,
        lease_token: "tok-local".to_owned(),
        fencing_seq: 1,
        pool_epoch: 6,
        placement_epoch: 7,
        heartbeat_after_sec: 30,
        expires_at_secs: NOW + 300,
    };
    let (basis, digest, k4) = basis_and_digest("X", "P3", 4, "24050", "34050")?;
    let _ = basis;
    let ctx = ctx_with_epoch(7)?;
    let unapproved_event = WriteAdmissionRequest {
        leader_mode: LeaderMode::Event,
        delegation_ref: None,
        expected_aifina_policy_epoch: 7,
        expected_seat_epoch: 6,
        expected_placement_epoch: 7,
        attempt_key: k4.clone(),
        body_digest_sha256: digest.clone(),
        operation_id: "01940000-0000-7000-8000-0000000000e1".to_owned(),
    };
    let err = guard
        .verify_write_admission(&state, &ctx, &unapproved_event, Some(&grant), NOW, "entry")
        .err()
        .ok_or("event without delegation must be denied")?;
    assert_eq!(err.status, 403);
    assert!(
        err.hint
            .as_deref()
            .unwrap_or("")
            .contains("\"drafts_written\":0")
    );

    guard.upsert_background_profile(BackgroundAuthorProfile {
        delegation_ref: "dlg_c49a".to_owned(),
        tenant_id: TENANT.to_owned(),
        org_id: ORG.to_owned(),
        original_actor_id: ActorId::parse(USER)?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        expires_at_secs: NOW + 300,
        approved: true,
        revoked: false,
    })?;
    let approved_event = WriteAdmissionRequest {
        delegation_ref: Some("dlg_c49a".to_owned()),
        ..unapproved_event
    };
    guard.verify_write_admission(&state, &ctx, &approved_event, Some(&grant), NOW, "entry")?;
    Ok(())
}

#[tokio::test]
async fn z291_corrupted_or_mismatched_v2_receipt_fails_closed_and_never_looks_like_success()
-> TestResult {
    let ctx = ctx_with_epoch(7)?;
    let (basis, digest, k4) = basis_and_digest("X", "P3", 4, "24050", "34050")?;
    let (_, altered_digest, _) = basis_and_digest("X", "P3", 4, "23550", "33550")?;
    assert_ne!(digest, altered_digest);

    let q4 = CommandReceiptId::generate();
    let other_q4 = CommandReceiptId::generate();

    // 1. Envelope cmdReceiptId != data.cmdReceiptId -> 409 receipt_mismatch.
    let bad_rcp = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &other_q4, false),
    };
    let (status, _, body) = read_response(receipt_response(&ctx, bad_rcp)).await?;
    assert_eq!(status, 409);
    assert_eq!(body["code"], json!("aifina.sibling.receipt_mismatch"));

    // 2. Primary receipt claiming idempotencyReplayed=true -> 409 receipt_mismatch.
    let lying_primary = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, true),
    };
    let (status, _, body) = read_response(receipt_response(&ctx, lying_primary)).await?;
    assert_eq!(status, 409);
    assert_eq!(body["code"], json!("aifina.sibling.receipt_mismatch"));

    // 3. Unknown extra field (violates additionalProperties: false) -> 409.
    let mut extra = receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false);
    extra["unexpected"] = json!("leak");
    let extra_rcp = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: extra,
    };
    let (status, _, _) = read_response(receipt_response(&ctx, extra_rcp)).await?;
    assert_eq!(status, 409);

    // 4. Non-hex digest / documentVersion 0 -> 409.
    let mut bad_ver = receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false);
    bad_ver["documentVersion"] = json!(0);
    let (status, _, _) = read_response(receipt_response(
        &ctx,
        CommandReceipt {
            cmd_receipt_id: q4.clone(),
            status_code: 201,
            idempotency_replayed: false,
            data: bad_ver,
        },
    ))
    .await?;
    assert_eq!(status, 409);

    let mut bad_digest = receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false);
    bad_digest["bodyDigestSha256"] = json!("NOT_HEX");
    let (status, _, _) = read_response(receipt_response(
        &ctx,
        CommandReceipt {
            cmd_receipt_id: q4.clone(),
            status_code: 201,
            idempotency_replayed: false,
            data: bad_digest,
        },
    ))
    .await?;
    assert_eq!(status, 409);

    // 5. Unsupported schemaVersion -> 422 (no silent downgrade to v1).
    let mut v3 = receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false);
    v3["schemaVersion"] = json!("3.0");
    let (status, _, body) = read_response(receipt_response(
        &ctx,
        CommandReceipt {
            cmd_receipt_id: q4.clone(),
            status_code: 201,
            idempotency_replayed: false,
            data: v3,
        },
    ))
    .await?;
    assert_eq!(status, 422);
    assert_eq!(
        body["code"],
        json!("aifina.studio.unsupported_schema_version")
    );

    // 6. Legacy N-1 (no schemaVersion): preserves exact v1 payload and meta.idempotencyReplayed=false.
    let legacy = CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: true,
        data: json!({"invoiceId": DocumentId::parse(DOC_P3)?, "aggregateId": DOC_P3}),
    };
    let (l_status, l_hdr, l_body) = read_response(receipt_response(&ctx, legacy)).await?;
    assert_eq!(l_status, 201);
    assert_eq!(l_hdr.as_deref(), Some("true"));
    assert_eq!(l_body["data"], json!({"invoiceId": DOC_P3}));
    assert_eq!(l_body["meta"]["idempotencyReplayed"], json!(false));

    let legacy_jcs = canonicalize_jcs_string(&l_body)?;
    assert_eq!(rewrite_replayed_jcs_if_v2(&legacy_jcs)?, legacy_jcs);
    Ok(())
}

#[tokio::test]
async fn z291_http_sqlite_replay_and_body_conflict_preserve_single_draft_and_receipt() -> TestResult
{
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    state.authz.with_lock(|s| {
        s.direction_scopes
            .insert((ORG.into(), USER.into()), vec![DIR.into()]);
        Ok(())
    })?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG),
    )?;
    tx.commit()?;
    let app = build_router(Arc::new(state));

    let mut form: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let line_template = form["document"]["lines"][0].clone();
    let mut line1 = line_template.clone();
    line1["id"] = json!("lin_00000000000000000000000002");
    line1["qty_scaled_11"] = json!("100000000000");
    line1["price_scaled_11"] = json!("10000000000000");
    line1["vat_rate"] = json!({"num": 0, "den": 1});
    line1["totals"] = json!({
        "net": {"currency": "RUB", "minor": "10000"},
        "vat": {"currency": "RUB", "minor": "0"},
        "gross": {"currency": "RUB", "minor": "10000"}
    });
    let mut line2 = line_template;
    line2["id"] = json!("lin_00000000000000000000000012");
    line2["qty_scaled_11"] = json!("100000000000");
    line2["price_scaled_11"] = json!("24050000000000");
    line2["vat_rate"] = json!({"num": 0, "den": 1});
    line2["traces"][0]["id"] = json!("trc_00000000000000000000000013");
    line2["totals"] = json!({
        "net": {"currency": "RUB", "minor": "24050"},
        "vat": {"currency": "RUB", "minor": "0"},
        "gross": {"currency": "RUB", "minor": "24050"}
    });
    form["document"]["lines"] = json!([line1, line2]);
    form["document"]["header"]["totals"] = json!({
        "net": {"currency": "RUB", "minor": "34050"},
        "vat": {"currency": "RUB", "minor": "0"},
        "gross": {"currency": "RUB", "minor": "34050"}
    });
    let path = crate::routes::sibling_deals::PATH.replace("{dealUuid}", DEAL);

    let send = |body: &Value, jti: &str| {
        let (tok, _) = sibling_test_token(NOW, NOW + 45, |c| {
            c["active_role_id"] = json!("role_chief_accountant");
            c["jti"] = json!(jti);
        });
        let app = app.clone();
        let path = path.clone();
        let bytes = aifina_core::canonicalize_jcs_bytes(body).unwrap_or_default();
        async move {
            let req = Request::post(path)
                .header("X-Sibling-Token", tok)
                .header("Idempotency-Key", "k4-c49a-http-test")
                .header("Content-Type", "application/json")
                .body(Body::from(bytes))?;
            let resp = app.oneshot(req).await?;
            read_response(resp).await
        }
    };

    let (s1, h1, b1) = send(&form, "jti-1").await?;
    assert_eq!(s1, 201, "{b1}");
    assert_eq!(h1.as_deref(), Some("false"));
    let doc_id = b1["data"]["invoiceId"]
        .as_str()
        .ok_or("invoiceId")?
        .to_owned();
    let rcp_id = b1["meta"]["cmdReceiptId"]
        .as_str()
        .ok_or("cmdReceiptId")?
        .to_owned();

    // Replay with fresh jti returns exact same d and q4, X-Idempotency-Replayed: true.
    let (s2, h2, b2) = send(&form, "jti-2").await?;
    assert_eq!(s2, 201, "{b2}");
    assert_eq!(h2.as_deref(), Some("true"));
    assert_eq!(b2["data"]["invoiceId"], json!(doc_id));
    assert_eq!(b2["meta"]["cmdReceiptId"], json!(rcp_id));

    // Mutate second line (24050 -> 23550, total 34050 -> 33550) with same Idempotency-Key
    // -> 409 conflict, zero extra rows, original 34050 draft preserved.
    let mut conflict_form = form.clone();
    conflict_form["document"]["lines"][1]["price_scaled_11"] = json!("23550000000000");
    conflict_form["document"]["lines"][1]["totals"]["net"]["minor"] = json!("23550");
    conflict_form["document"]["lines"][1]["totals"]["gross"]["minor"] = json!("23550");
    conflict_form["document"]["header"]["totals"]["net"]["minor"] = json!("33550");
    conflict_form["document"]["header"]["totals"]["gross"]["minor"] = json!("33550");
    let (s3, _, b3) = send(&conflict_form, "jti-3").await?;
    assert_eq!(s3, 409, "{b3}");
    assert_eq!(b3["code"], json!("aifina.idempotency.fingerprint_mismatch"));

    let tx = host.begin_immediate_write().await?;
    let counts: (i64, i64, i64, i64, i64) = tx.conn()?.query_row(
        "SELECT (SELECT COUNT(*) FROM doc_primary_header),
                (SELECT COUNT(*) FROM ext_identity_link WHERE entity_kind='deal_document'),
                (SELECT COUNT(*) FROM cmd_receipt),
                (SELECT COUNT(*) FROM sys_outbox),
                (SELECT gross_minor FROM doc_primary_header WHERE id = ?1)",
        [&doc_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    assert_eq!(counts, (1, 1, 1, 1, 34050));
    tx.commit()?;
    Ok(())
}

/// Explicit local `CommandBus` substitute simulating C48b v2 receipt responses on the non-SQLite
/// HTTP path (`sqlite == None`) so `C49A-B1` and `C49A-B2` are verified through `build_router`.
struct StubDealV2CommandBus {
    receipt: std::sync::Mutex<Option<CommandReceipt>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl StubDealV2CommandBus {
    fn new(receipt: CommandReceipt) -> Self {
        Self {
            receipt: std::sync::Mutex::new(Some(receipt)),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl aifina_ports::CommandBus for StubDealV2CommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: aifina_ports::CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(cmd.command_key, aifina_bridges::sibling::deal::CREATE);
        let res = self
            .receipt
            .lock()
            .map_err(|_| receipt_mismatch("stub lock poisoned"))
            .and_then(|g| {
                g.clone()
                    .ok_or_else(|| receipt_mismatch("stub receipt missing"))
            });
        Box::pin(async move { res })
    }
}

struct NoopSemanticQuery;
impl aifina_ports::SemanticQuery for NoopSemanticQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _q: aifina_ports::QueryRequest,
    ) -> aifina_ports::BoxFuture<'a, Result<aifina_ports::QueryPage, ProblemDetails>> {
        Box::pin(async { Err(aifina_bridges::sibling::unavailable("unused in POST test")) })
    }
}

/// Builds an Axum router mounting the real `authorized::dispatch` middleware and
/// `sibling_deals::create` handler with `sqlite == None` and `placement_router == None`.
/// Authn Barrier 3 (`X-Sibling-Token` -> `state.admit`) is bypassed explicitly because
/// `production/sibling.rs` requires PG or SQLite for external identity resolution;
/// all Barriers 6..9 (fingerprint, replay probe, lease claim, `CommandBus`, `receiptV2`
/// validation, and idempotency commit) run verbatim.
fn non_sqlite_v2_app(
    bus: Arc<dyn aifina_ports::CommandBus>,
) -> TestResult<(axum::Router, Arc<ApiState>)> {
    let state = ApiState::with_inner_cqrs(
        ApiConfig::default(),
        bus,
        Arc::new(NoopSemanticQuery),
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW));
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c49a-non-sqlite".into(),
            org_id: OrgId::parse(ORG)?,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c49a".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.authz.with_lock(|s| {
        s.direction_scopes
            .insert((ORG.into(), USER.into()), vec![DIR.into()]);
        Ok(())
    })?;
    let state = Arc::new(state);
    let mw_state = Arc::clone(&state);
    let app = axum::Router::new()
        .route(
            crate::routes::sibling_deals::PATH,
            axum::routing::post(crate::routes::sibling_deals::create),
        )
        .layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let st = Arc::clone(&mw_state);
                async move {
                    let (parts, body) = req.into_parts();
                    let bytes = match to_bytes(body, 1 << 20).await {
                        Ok(b) => b,
                        Err(_) => {
                            return crate::wire::jcs_problem_response(&receipt_mismatch(
                                "failed to read test body",
                            ));
                        }
                    };
                    let parsed_body: Value = if bytes.is_empty() {
                        Value::Null
                    } else {
                        match serde_json::from_slice(&bytes) {
                            Ok(v) => v,
                            Err(_) => {
                                return crate::wire::jcs_problem_response(&receipt_mismatch(
                                    "invalid test json body",
                                ));
                            }
                        }
                    };
                    let ctx = match ctx_with_epoch(7) {
                        Ok(c) => c,
                        Err(_) => {
                            return crate::wire::jcs_problem_response(&receipt_mismatch(
                                "failed to construct test ctx",
                            ));
                        }
                    };
                    let rls_prologue = match crate::build_validated_8guc_prologue(&ctx, false, 1) {
                        Ok(p) => p,
                        Err(e) => return crate::wire::jcs_problem_response(&e),
                    };
                    let pctx = crate::middleware::PipelineRequestContext {
                        tenant_ctx: ctx,
                        rls_prologue,
                        parsed_body,
                        traceparent: String::new(),
                        idempotency_claim: None,
                        human_actor_proof: None,
                        held_shared_pod_permit: false,
                        partner_binding: None,
                        partner_context: None,
                        distributed_epochs: None,
                    };
                    let rebuilt = axum::extract::Request::from_parts(parts, Body::from(bytes));
                    crate::middleware::dispatch_authorized_for_test(
                        st,
                        rebuilt,
                        next,
                        pctx,
                        crate::routes::sibling_deals::PATH.to_owned(),
                        None,
                        NOW,
                    )
                    .await
                }
            },
        ))
        .with_state(Arc::clone(&state));
    Ok((app, state))
}

fn v2_request_body(
    basis: &str,
    k4: &str,
    digest: &str,
    line2_minor: &str,
    gross_minor: &str,
    event_id: &str,
) -> Value {
    json!({
        "schemaVersion": "2.0",
        "eventId": event_id,
        "basisKeySha256": basis,
        "attempt": {
            "operation": "commerce.invoice.create_draft",
            "snapshotRevision": 4,
            "attemptKey": k4,
            "bodyDigestSha256": digest,
            "leaderMode": "event",
        },
        "document": {
            "dealId": DEAL,
            "directionId": DIR,
            "lines": [
                {"minor": "10000", "currency": "RUB"},
                {"minor": line2_minor, "currency": "RUB"},
            ],
            "totals": {
                "gross": {"minor": gross_minor, "currency": "RUB"},
                "vat": {"minor": "0", "currency": "RUB"},
            },
        },
    })
}

async fn send_v2_http(
    app: &axum::Router,
    k4: &str,
    body: &Value,
    jti: &str,
) -> TestResult<(u16, Option<String>, Value)> {
    let (tok, _) = sibling_test_token(NOW, NOW + 45, |c| {
        c["active_role_id"] = json!("role_chief_accountant");
        c["jti"] = json!(jti);
    });
    let path = crate::routes::sibling_deals::PATH.replace("{dealUuid}", DEAL);
    let bytes = aifina_core::canonicalize_jcs_bytes(body)?;
    let req = Request::post(path)
        .header("X-Sibling-Token", tok)
        .header("Idempotency-Key", k4)
        .header("Content-Type", "application/json")
        .body(Body::from(bytes))?;
    let resp = app.clone().oneshot(req).await?;
    read_response(resp).await
}

#[tokio::test]
async fn z288_non_sqlite_http_v2_primary_replay_new_event_id_and_conflict() -> TestResult {
    let (basis, digest, k4) = basis_and_digest("X", "P3", 4, "24050", "34050")?;
    let (_, altered_digest, _) = basis_and_digest("X", "P3", 4, "23550", "33550")?;
    let q4 = CommandReceiptId::generate();
    let bus = Arc::new(StubDealV2CommandBus::new(CommandReceipt {
        cmd_receipt_id: q4.clone(),
        status_code: 201,
        idempotency_replayed: false,
        data: receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false),
    }));
    let (app, state) = non_sqlite_v2_app(bus.clone())?;
    assert!(state.sibling.sqlite.is_none());

    // Primary v2 write through non-SQLite router: 201, false/false/false, all 10 fields.
    let body_ev1 = v2_request_body(&basis, &k4, &digest, "24050", "34050", "evt_z288_001");
    let (s1, h1, b1) = send_v2_http(&app, &k4, &body_ev1, "jti-v2-1").await?;
    assert_eq!(s1, 201, "{b1}");
    assert_eq!(h1.as_deref(), Some("false"));
    assert_eq!(b1["meta"]["idempotencyReplayed"], json!(false));
    assert_eq!(b1["data"]["idempotencyReplayed"], json!(false));
    assert_eq!(b1["data"]["schemaVersion"], json!("2.0"));
    assert_eq!(b1["data"]["basisKeySha256"], json!(basis));
    assert_eq!(b1["data"]["dealId"], json!(DEAL));
    assert_eq!(b1["data"]["attemptKey"], json!(k4));
    assert_eq!(b1["data"]["bodyDigestSha256"], json!(digest));
    assert_eq!(b1["data"]["state"], json!("DRAFT"));
    assert_eq!(b1["data"]["documentVersion"], json!(1));
    assert_eq!(b1["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(b1["data"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(b1["meta"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(
        b1["data"].as_object().map(serde_json::Map::len),
        Some(RECEIPT_V2_FIELDS.len())
    );
    assert_eq!(bus.calls(), 1);

    // Z288 replay: SAME k4/B/h4/document, DIFFERENT eventId and FRESH jti -> 201, true/true/true,
    // exact same d & q4, and CommandBus is NOT called a second time.
    let body_ev2 = v2_request_body(&basis, &k4, &digest, "24050", "34050", "evt_z288_002");
    let (s2, h2, b2) = send_v2_http(&app, &k4, &body_ev2, "jti-v2-2").await?;
    assert_eq!(s2, 201, "{b2}");
    assert_eq!(h2.as_deref(), Some("true"));
    assert_eq!(b2["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(b2["data"]["idempotencyReplayed"], json!(true));
    assert_eq!(b2["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(b2["data"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(b2["meta"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(bus.calls(), 1);

    // Z291 conflict: mutate line 2 (24050 -> 23550, total 34050 -> 33550) -> 409 mismatch.
    let body_conflict = v2_request_body(
        &basis,
        &k4,
        &altered_digest,
        "23550",
        "33550",
        "evt_z288_003",
    );
    let (s3, _, b3) = send_v2_http(&app, &k4, &body_conflict, "jti-v2-3").await?;
    assert_eq!(s3, 409, "{b3}");
    assert_eq!(b3["code"], json!("aifina.idempotency.fingerprint_mismatch"));
    assert_eq!(bus.calls(), 1);

    // Also verify normalize_http_receipt_jcs_if_v2 wraps bare C48b receiptV2 into SuccessEnvelope.
    let ctx = ctx_with_epoch(7)?;
    let bare = canonicalize_jcs_string(&receipt_v2_data(&basis, &k4, &digest, DOC_P3, &q4, false))?;
    let wrapped_primary: Value =
        serde_json::from_str(&normalize_http_receipt_jcs_if_v2(&ctx, 201, &bare, false)?)?;
    assert_eq!(wrapped_primary["meta"]["idempotencyReplayed"], json!(false));
    assert_eq!(wrapped_primary["data"]["idempotencyReplayed"], json!(false));
    assert_eq!(wrapped_primary["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(
        wrapped_primary["meta"]["cmdReceiptId"],
        json!(q4.to_string())
    );
    let wrapped_replay: Value =
        serde_json::from_str(&normalize_http_receipt_jcs_if_v2(&ctx, 201, &bare, true)?)?;
    assert_eq!(wrapped_replay["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(wrapped_replay["data"]["idempotencyReplayed"], json!(true));
    assert_eq!(wrapped_replay["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(
        wrapped_replay["meta"]["cmdReceiptId"],
        json!(q4.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn z291_non_sqlite_http_v2_corrupted_receipt_returns_409() -> TestResult {
    let (basis, digest, k4) = basis_and_digest("X", "P3", 4, "24050", "34050")?;
    let q4 = CommandReceiptId::generate();
    let other_q4 = CommandReceiptId::generate();
    let mut bad_data = receipt_v2_data(&basis, &k4, &digest, DOC_P3, &other_q4, false);
    bad_data["unexpected"] = json!("leak");
    let bus = Arc::new(StubDealV2CommandBus::new(CommandReceipt {
        cmd_receipt_id: q4,
        status_code: 201,
        idempotency_replayed: false,
        data: bad_data,
    }));
    let (app, _state) = non_sqlite_v2_app(bus)?;
    let body = v2_request_body(&basis, &k4, &digest, "24050", "34050", "evt_bad_001");
    let (status, _, resp_body) = send_v2_http(&app, &k4, &body, "jti-bad-1").await?;
    assert_eq!(status, 409, "{resp_body}");
    assert_eq!(resp_body["code"], json!("aifina.sibling.receipt_mismatch"));
    Ok(())
}

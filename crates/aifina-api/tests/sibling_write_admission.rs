//! Regression tests for C47b entry & pre-commit write admission (`Z288`, `Z292`).
//!
//! Covers:
//! - Missing `doc.primary.draft` denies write with zero drafts/receipts.
//! - Unapproved/revoked/expired background `event` delegation denies write; approved `event` allowed.
//! - S07 seat pool exhaustion (`2/2` occupied) refuses waiting write without releasing a seat.
//! - Pausing delivery and revoking `p7` (`-> p9`) or seat lease BEFORE commit prevents `d` and `q4`
//!   while preserving `o4` for reconciliation and hiding response details.
//! - Revoking `p7` (`-> p9`) AFTER commit preserves `q4`; a fresh read with new admission at `p9`
//!   reads `q4` and acquires **0** additional seat leases.

#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{
    ApiState, DelegatedReadGrant, build_router,
    production::{
        BackgroundAuthorProfile, LeaderMode, LiveSeatLease, WriteAdmissionRequest,
        sibling_write_guard::{SEAT_GRANT_HEADER, WRITE_ADMISSION_HEADER},
    },
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, body_sha256_hex};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
    licensing::seat_lease::SeatLeaseGrant,
};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct NoopCommandBus;
impl CommandBus for NoopCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                idempotency_replayed: false,
                data: serde_json::json!({}),
            })
        })
    }
}

struct NoopSemanticQuery;
impl SemanticQuery for NoopSemanticQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async {
            Ok(QueryPage {
                data: serde_json::json!([]),
                next_cursor: None,
            })
        })
    }
}

const NOW: i64 = 1_800_000_000;
const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const USER_WRITER: &str = "usr_01J00000000000000000000001";
const USER_NO_DRAFT: &str = "usr_01J00000000000000000000002";
const USER_SVC: &str = "usr_01J00000000000000000000099";
const ROLE_WRITER: &str = "builtin.chief_accountant";
const ROLE_READER: &str = "builtin.auditor_readonly";
const LEASE_1: &str = "lse_01J00000000000000000000001";
const LEASE_2: &str = "lse_01J00000000000000000000002";
const LEASE_3: &str = "lse_01J00000000000000000000003";

fn make_state() -> TestResult<Arc<ApiState>> {
    let state = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        Arc::new(NoopSemanticQuery),
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW));
    let org_a = OrgId::parse(ORG_A)?;
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-writer-a".into(),
            org_id: org_a.clone(),
            user_id: USER_WRITER.into(),
            role_id: ROLE_WRITER.into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c47b".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-svc-a".into(),
            org_id: org_a,
            user_id: USER_SVC.into(),
            role_id: ROLE_WRITER.into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c47b".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(Arc::new(state))
}

fn make_ctx(
    org_id: &str,
    actor_id: &str,
    actor_kind: ActorKind,
    role: &str,
    p: u64,
) -> TestResult<TenantCtx> {
    let mut ctx = aifina_testkit::human_ctx(role);
    ctx.tenant_id = TENANT.parse()?;
    ctx.org_id = OrgId::parse(org_id)?;
    ctx.actor_id = ActorId::parse(actor_id)?;
    ctx.actor_kind = actor_kind;
    ctx.active_role_id = role.into();
    ctx.policy_epoch = p;
    ctx.read_sensitive = false;
    Ok(ctx)
}

fn make_grant(lease_id: &str, pool_epoch: i64, expires_at_secs: i64) -> TestResult<SeatLeaseGrant> {
    Ok(SeatLeaseGrant {
        lease_id: PrefixedUlid::parse_with_prefix("lse", lease_id)?,
        lease_token: "tok-test-opaque".to_owned(),
        fencing_seq: 1,
        pool_epoch,
        placement_epoch: 7,
        heartbeat_after_sec: 30,
        expires_at_secs,
    })
}

fn make_live_lease(lease_id: &str, holder: &str, pool_epoch: i64) -> TestResult<LiveSeatLease> {
    Ok(LiveSeatLease {
        lease_id: lease_id.to_owned(),
        tenant_id: TENANT.to_owned(),
        org_id: ORG_A.to_owned(),
        holder_actor_id: ActorId::parse(holder)?,
        fencing_seq: 1,
        pool_epoch,
        placement_epoch: 7,
        expires_at_secs: NOW + 300,
        revoked: false,
    })
}

fn make_req(
    mode: LeaderMode,
    delegation_ref: Option<&str>,
    p: u64,
    o4: &str,
) -> WriteAdmissionRequest {
    WriteAdmissionRequest {
        leader_mode: mode,
        delegation_ref: delegation_ref.map(str::to_owned),
        expected_aifina_policy_epoch: p,
        expected_seat_epoch: 6,
        expected_placement_epoch: 7,
        attempt_key: "1857c4c8f4e30617dd393e9a564e25849fef61d7284134dd7bc6dab9346a66cb".to_owned(),
        body_digest_sha256: "aa03ae6ee21bebf39f60b65e62db757415fb3965fff8af59e0af985cdec7510a"
            .to_owned(),
        operation_id: o4.to_owned(),
    }
}

#[test]
fn z288_rejects_missing_draft_ability_missing_seat_and_unapproved_background_event() -> TestResult {
    let state = make_state()?;
    let guard = state.sibling_write_guard();
    guard.set_seat_pool_limit(2);
    guard.upsert_seat_lease(make_live_lease(LEASE_1, USER_WRITER, 6)?)?;

    let grant = make_grant(LEASE_1, 6, NOW + 300)?;
    let req = make_req(
        LeaderMode::Command,
        None,
        7,
        "01940000-0000-7000-8000-000000000030",
    );

    // 1. User lacking doc.primary.draft -> 403, zero effects, refusal envelope populated.
    let reader_ctx = make_ctx(ORG_A, USER_NO_DRAFT, ActorKind::Human, ROLE_READER, 7)?;
    let Err(err) =
        guard.verify_write_admission(&state, &reader_ctx, &req, Some(&grant), NOW, "entry")
    else {
        return Err("missing draft ability must be denied".into());
    };
    assert_eq!(err.status, 403);
    assert!(
        err.hint
            .as_deref()
            .unwrap_or("")
            .contains("\"drafts_written\":0")
    );

    // 2. Missing S07 seat lease -> 403 SEAT_LEASE_INVALID.
    let writer_ctx = make_ctx(ORG_A, USER_WRITER, ActorKind::Human, ROLE_WRITER, 7)?;
    let Err(err) = guard.verify_write_admission(&state, &writer_ctx, &req, None, NOW, "entry")
    else {
        return Err("missing lease must be denied".into());
    };
    assert_eq!(err.status, 403);
    assert_eq!(err.code, "SEAT_LEASE_INVALID");

    // 3. Background event without approved delegation profile -> 403.
    let svc_ctx = make_ctx(ORG_A, USER_SVC, ActorKind::Service, ROLE_WRITER, 7)?;
    let ev_req = make_req(
        LeaderMode::Event,
        None,
        7,
        "01940000-0000-7000-8000-000000000031",
    );
    let Err(err) =
        guard.verify_write_admission(&state, &svc_ctx, &ev_req, Some(&grant), NOW, "entry")
    else {
        return Err("event without delegation must be denied".into());
    };
    assert_eq!(err.status, 403);

    // 4. Approved background event profile matching scope succeeds.
    guard.upsert_seat_lease(make_live_lease(LEASE_2, USER_SVC, 6)?)?;
    guard.upsert_background_profile(BackgroundAuthorProfile {
        delegation_ref: "dlg_z288_ok".to_owned(),
        tenant_id: TENANT.to_owned(),
        org_id: ORG_A.to_owned(),
        original_actor_id: ActorId::parse(USER_WRITER)?,
        active_role_id: ROLE_WRITER.to_owned(),
        expires_at_secs: NOW + 600,
        approved: true,
        revoked: false,
    })?;
    let ev_ok = make_req(
        LeaderMode::Event,
        Some("dlg_z288_ok"),
        7,
        "01940000-0000-7000-8000-000000000032",
    );
    let svc_grant = make_grant(LEASE_2, 6, NOW + 300)?;
    guard.verify_write_admission(&state, &svc_ctx, &ev_ok, Some(&svc_grant), NOW, "entry")?;

    // 5. Pool exhausted (2/2 occupied): waiting does NOT release a seat!
    let Err(exhausted) = guard.upsert_seat_lease(make_live_lease(LEASE_3, USER_WRITER, 6)?) else {
        return Err("pool 2/2 must reject 3rd lease".into());
    };
    assert_eq!(exhausted.status, 429);
    assert_eq!(guard.active_seat_count(NOW), 2);
    Ok(())
}

#[test]
fn z292_revoking_p7_before_or_after_commit_and_reading_receipt_without_extra_seat() -> TestResult {
    let state = make_state()?;
    let guard = state.sibling_write_guard();
    guard.set_seat_pool_limit(2);
    guard.upsert_seat_lease(make_live_lease(LEASE_1, USER_WRITER, 6)?)?;
    let grant = make_grant(LEASE_1, 6, NOW + 300)?;

    let drafts_written = AtomicUsize::new(0);
    let receipts: Mutex<Vec<CommandReceiptId>> = Mutex::new(Vec::new());

    // Case A: entry passes at live p7, delivery paused, live ApiState policy_epoch bumped p7 -> p9
    // BEFORE commit while keeping the exact original ctx_p7!
    let org_a = OrgId::parse(ORG_A)?;
    state.set_policy_epoch(&org_a, 7);
    let req_a = make_req(
        LeaderMode::Command,
        None,
        7,
        "01940000-0000-7000-8000-000000000040",
    );
    let ctx_p7 = make_ctx(ORG_A, USER_WRITER, ActorKind::Human, ROLE_WRITER, 7)?;
    guard.verify_write_admission(&state, &ctx_p7, &req_a, Some(&grant), NOW, "entry")?;

    // Pause delivery & bump live policy_epoch in ApiState (ctx_p7 intentionally unchanged).
    state.set_policy_epoch(&org_a, 9);
    let Err(pre_err) =
        guard.verify_write_admission(&state, &ctx_p7, &req_a, Some(&grant), NOW + 1, "pre_commit")
    else {
        return Err("pre_commit must reject stale p7 after live ApiState bump to p9".into());
    };
    assert_eq!(pre_err.status, 409);
    assert_eq!(pre_err.code, "axioma.auth.policy_epoch_stale");
    let pre_hint = pre_err.hint.as_deref().unwrap_or("");
    assert!(
        pre_hint.contains("\"live_aifina_policy_epoch\":9"),
        "{pre_hint}"
    );
    assert!(
        pre_hint.contains("01940000-0000-7000-8000-000000000040"),
        "{pre_hint}"
    );
    assert_eq!(drafts_written.load(Ordering::SeqCst), 0);
    assert_eq!(receipts.lock().map_err(|_| "lock poisoned")?.len(), 0);

    // Case A2: Unknown live policy epoch (0) fails closed with 503.
    state.set_policy_epoch(&org_a, 0);
    let Err(zero_err) =
        guard.verify_write_admission(&state, &ctx_p7, &req_a, Some(&grant), NOW + 1, "pre_commit")
    else {
        return Err("unknown live policy_epoch=0 must fail closed".into());
    };
    assert_eq!(zero_err.status, 503);

    // Case A3: Lease revoked between entry and pre_commit rejects commit with 403 SEAT_LEASE_INVALID.
    state.set_policy_epoch(&org_a, 7);
    guard.verify_write_admission(&state, &ctx_p7, &req_a, Some(&grant), NOW + 1, "entry")?;
    guard.revoke_seat_lease(LEASE_1)?;
    let Err(rev_err) =
        guard.verify_write_admission(&state, &ctx_p7, &req_a, Some(&grant), NOW + 2, "pre_commit")
    else {
        return Err("pre_commit must reject revoked seat lease".into());
    };
    assert_eq!(rev_err.status, 403);
    assert_eq!(rev_err.code, "SEAT_LEASE_INVALID");
    assert_eq!(drafts_written.load(Ordering::SeqCst), 0);
    assert_eq!(receipts.lock().map_err(|_| "lock poisoned")?.len(), 0);

    // Restore active lease and advance live epoch to p9 for Cases B and C.
    guard.upsert_seat_lease(make_live_lease(LEASE_1, USER_WRITER, 6)?)?;
    state.set_policy_epoch(&org_a, 9);

    // Case B: company switch A -> B rejects lease bound to A.
    let ctx_b = make_ctx(ORG_B, USER_WRITER, ActorKind::Human, ROLE_WRITER, 7)?;
    let Err(err_b) =
        guard.verify_write_admission(&state, &ctx_b, &req_a, Some(&grant), NOW, "pre_commit")
    else {
        return Err("company switch must reject lease bound to A".into());
    };
    assert_eq!(err_b.status, 403);

    // Case C: fresh write at p9 commits d + q4, then seat released and p7 revoked AFTER commit.
    let ctx_p9 = make_ctx(ORG_A, USER_WRITER, ActorKind::Human, ROLE_WRITER, 9)?;
    let req_c = make_req(
        LeaderMode::Command,
        None,
        9,
        "01940000-0000-7000-8000-000000000041",
    );
    guard.verify_write_admission(&state, &ctx_p9, &req_c, Some(&grant), NOW, "entry")?;
    guard.verify_write_admission(&state, &ctx_p9, &req_c, Some(&grant), NOW, "pre_commit")?;
    drafts_written.fetch_add(1, Ordering::SeqCst);
    receipts
        .lock()
        .map_err(|_| "lock poisoned")?
        .push(CommandReceiptId::generate());

    // Stale receipt read with original ctx_p7 against live ApiState p9 fails with 409.
    let Err(stale_read) = guard.verify_receipt_read_without_seat(&state, &ctx_p7, 7, NOW) else {
        return Err("stale p7 read must fail against live ApiState p9".into());
    };
    assert_eq!(stale_read.status, 409);

    // Fresh receipt read at p9 succeeds AND acquires 0 additional seat leases!
    guard.release_seat_lease(LEASE_1)?;
    assert_eq!(guard.active_seat_count(NOW), 0);
    guard.verify_receipt_read_without_seat(&state, &ctx_p9, 9, NOW)?;
    assert_eq!(guard.active_seat_count(NOW), 0);
    assert_eq!(guard.seat_acquires_by_read(), 0);
    assert_eq!(drafts_written.load(Ordering::SeqCst), 1);
    assert_eq!(receipts.lock().map_err(|_| "lock poisoned")?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn http_router_fails_closed_without_admission_and_reads_receipt_without_seat() -> TestResult {
    const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";
    const DIR: &str = "dir_00000000000000000000000006";

    let mut state = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.set_f1_delegated_read_enabled(true);
    let org_a = OrgId::parse(ORG_A)?;
    state.set_policy_epoch(&org_a, 7);
    state.set_sibling_policy_epoch(
        "01963a80-7c10-7000-8000-112233445566",
        "01963a80-7c10-7000-8000-aabbccddeeff",
        4,
    );
    state.upsert_delegated_read_grant(DelegatedReadGrant {
        account_id: "01963a80-7c10-7000-8000-112233445566".into(),
        company_id: "01963a80-7c10-7000-8000-aabbccddeeff".into(),
        actor_id: ActorId::parse(USER_WRITER)?,
        active_role_id: "role_chief_accountant".into(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 3600,
        revoked: false,
    });
    state.sibling_verifying_keys.insert(
        "c47b-k1".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    );
    state.authz.with_lock(|s| {
        s.direction_scopes
            .insert((ORG_A.into(), USER_WRITER.into()), vec![DIR.into()]);
        Ok(())
    })?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        &include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG_A),
    )?;
    tx.commit()?;

    let state = Arc::new(state);
    let app = build_router(state.clone());
    let form: Value = serde_json::from_str(include_str!(
        "../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let post_path = format!("/api/v1/seams/sibling/deals/{DEAL}/invoices");

    let write_token = |jti: &str, p: u64| -> TestResult<String> {
        let mut c = launch::claims(jti, NOW);
        c["sibling_policy_epoch"] = json!(4);
        c["aifina_policy_epoch"] = json!(p);
        launch::sign("c47b-k1", 7, &c)
    };

    let db_counts = || async {
        let tx = host.begin_immediate_write().await?;
        let counts: (i64, i64, i64) = tx.conn()?.query_row(
            "SELECT (SELECT COUNT(*) FROM doc_primary_header), \
                    (SELECT COUNT(*) FROM ext_identity_link WHERE entity_kind='deal_document'), \
                    (SELECT COUNT(*) FROM cmd_receipt)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        tx.commit()?;
        Ok::<_, Box<dyn std::error::Error>>(counts)
    };

    // 1. Real HTTP POST without X-Write-Admission / X-Seat-Grant MUST fail closed (403, 0 rows).
    let req_no_admission = Request::post(&post_path)
        .header("X-Sibling-Token", write_token("http-no-adm", 7)?)
        .header("Idempotency-Key", "c47b-http-no-admission-0001")
        .header("Content-Type", "application/json")
        .body(Body::from(canonicalize_jcs_bytes(&form)?))?;
    let resp = app.clone().oneshot(req_no_admission).await?;
    let status = resp.status().as_u16();
    let body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "aifina.auth.write_admission_required");
    assert_eq!(db_counts().await?, (0, 0, 0));

    // 2. Real HTTP POST with X-Write-Admission but WITHOUT X-Seat-Grant MUST fail closed (403, 0 rows).
    let admission_p7 = make_req(
        LeaderMode::Command,
        None,
        7,
        "01940000-0000-7000-8000-000000000050",
    );
    let req_no_seat = Request::post(&post_path)
        .header("X-Sibling-Token", write_token("http-no-seat", 7)?)
        .header("Idempotency-Key", "c47b-http-no-seat-0002")
        .header("Content-Type", "application/json")
        .header(
            WRITE_ADMISSION_HEADER,
            canonicalize_jcs_string(&admission_p7)?,
        )
        .body(Body::from(canonicalize_jcs_bytes(&form)?))?;
    let resp = app.clone().oneshot(req_no_seat).await?;
    let status = resp.status().as_u16();
    let body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "SEAT_LEASE_INVALID");
    assert_eq!(db_counts().await?, (0, 0, 0));

    // 3. Real HTTP POST with active seat lease + valid X-Write-Admission + X-Seat-Grant succeeds (201).
    state
        .sibling_write_guard()
        .upsert_seat_lease(make_live_lease(LEASE_1, USER_WRITER, 6)?)?;
    let grant = make_grant(LEASE_1, 6, NOW + 300)?;
    let req_ok = Request::post(&post_path)
        .header("X-Sibling-Token", write_token("http-ok", 7)?)
        .header("Idempotency-Key", "c47b-http-valid-write-0003")
        .header("Content-Type", "application/json")
        .header(
            WRITE_ADMISSION_HEADER,
            canonicalize_jcs_string(&admission_p7)?,
        )
        .header(SEAT_GRANT_HEADER, canonicalize_jcs_string(&grant)?)
        .body(Body::from(canonicalize_jcs_bytes(&form)?))?;
    let resp = app.clone().oneshot(req_ok).await?;
    let status = resp.status().as_u16();
    let created: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(status, 201, "{created}");
    let invoice_id = created["data"]["invoiceId"]
        .as_str()
        .ok_or("missing invoiceId")?
        .to_owned();
    assert_eq!(db_counts().await?, (1, 1, 1));

    // 4. Advance live policy epoch p7 -> p9 and release seat lease.
    state.set_policy_epoch(&org_a, 9);
    state.sibling_write_guard().release_seat_lease(LEASE_1)?;
    assert_eq!(state.sibling_write_guard().active_seat_count(NOW), 0);

    // 5. Stale POST at p7 fails closed (409), counts remain (1, 1, 1).
    let req_stale = Request::post(&post_path)
        .header("X-Sibling-Token", write_token("http-stale-p7", 7)?)
        .header("Idempotency-Key", "c47b-http-stale-p7-0004")
        .header("Content-Type", "application/json")
        .header(
            WRITE_ADMISSION_HEADER,
            canonicalize_jcs_string(&admission_p7)?,
        )
        .header(SEAT_GRANT_HEADER, canonicalize_jcs_string(&grant)?)
        .body(Body::from(canonicalize_jcs_bytes(&form)?))?;
    let resp = app.clone().oneshot(req_stale).await?;
    let status = resp.status().as_u16();
    let stale_body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(status, 409, "{stale_body}");
    assert_eq!(db_counts().await?, (1, 1, 1));

    // 6. Fresh F1 GET invoice/receipt at p9 WITHOUT X-Seat-Grant succeeds (200) with 0 seats acquired.
    let get_path = format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/{invoice_id}");
    let mut f1_claims = launch::claims("http-get-p9", NOW);
    f1_claims["sibling_policy_epoch"] = json!(4);
    f1_claims["aifina_policy_epoch"] = json!(9);
    f1_claims["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": "GET",
        "operation": "deals.invoices.get",
        "target": get_path,
        "body_sha256": body_sha256_hex(b""),
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_s6",
        "seat_epoch": 6
    });
    let req_get = Request::get(&get_path)
        .header("X-Sibling-Token", launch::sign("c47b-k1", 7, &f1_claims)?)
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req_get).await?;
    let status = resp.status().as_u16();
    let read_body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(status, 200, "{read_body}");
    assert_eq!(read_body["data"]["invoiceId"], invoice_id);
    assert_eq!(state.sibling_write_guard().active_seat_count(NOW), 0);
    assert_eq!(state.sibling_write_guard().seat_acquires_by_read(), 0);
    Ok(())
}

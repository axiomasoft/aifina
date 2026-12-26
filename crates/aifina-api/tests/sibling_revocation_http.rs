//! Two-replica HTTP integration tests for signed sibling session revocation (`C36d`, `Z281`).

#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;

use aifina_api::{ApiState, DelegatedReadGrant, GrantVersionMeta, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{
    DELEGATED_READ_PROFILE_V1, Placement, body_sha256_hex,
    revocation::{
        DEFAULT_REVOCATION_ENDPOINT_PROFILE, HEADER_PROXYMA_PROFILE, HEADER_WEBHOOK_ID,
        HEADER_WEBHOOK_SIGNATURE, HEADER_WEBHOOK_TIMESTAMP, RevocationVerifierPolicy,
        SESSION_REVOKED_EVENT_TYPE, SESSION_REVOKED_SCHEMA_VERSION, SESSION_REVOKED_WEBHOOK_PATH,
        sign_webhook_body,
    },
};
use aifina_core::{ActorId, CommandReceiptId, OrgId, ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, sibling_replay::replay_schema};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request},
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error>;

const NOW: i64 = 1_800_000_000;
const SECRET: &[u8] = b"whsec_c36d_http_replica_test_secret";
const ACCOUNT_A: &str = "01963a80-7c10-7000-8000-112233445566";
const COMPANY_A: &str = "01963a80-7c10-7000-8000-aabbccddeeff";
const INSTALL_A: &str = "01963a80-7c10-7000-8000-000000000333";
const ACCOUNT_B: &str = "01963a80-7c10-7000-8000-999999999999";
const COMPANY_B: &str = "01963a80-7c10-7000-8000-bbbbbbbbbbbb";
const INSTALL_B: &str = "01963a80-7c10-7000-8000-000000000444";
const ORG_B: &str = "org_01J0000000000000000000000C";
const USER_A: &str = "usr_01J00000000000000000000001";
const USER_EXT_A: &str = "01963a80-7c10-7000-8000-000000000002";
const USER_B: &str = "usr_01J00000000000000000000002";
const USER_EXT_B: &str = "01963a80-7c10-7000-8000-000000000888";
const ROLE: &str = "role_chief_accountant";
const DEAL_PATH: &str = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";

#[derive(Default)]
struct SpyCommandBus(Mutex<Vec<String>>);

impl CommandBus for SpyCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        envelope: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(envelope.command_key);
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                idempotency_replayed: false,
                data: json!({}),
            })
        })
    }
}

struct EmptyDealsQuery;

impl SemanticQuery for EmptyDealsQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async {
            Ok(QueryPage {
                data: Value::Null,
                next_cursor: None,
            })
        })
    }
}

async fn make_replica(
    host: Arc<SqliteLifecycleHost>,
    commands: Arc<SpyCommandBus>,
    placements: Vec<Placement>,
) -> Result<ApiState, Error> {
    let mut state = ApiState::with_inner_cqrs(
        Default::default(),
        commands,
        Arc::new(EmptyDealsQuery),
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys.insert(
        "old".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    );
    for scope in &placements {
        state.authz.grant_role(
            UserRoleAssignment {
                id: format!("sibling-{}", scope.org_id),
                org_id: scope.org_id.clone(),
                user_id: scope.principals[0].actor_id.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "sibling".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.set_policy_epoch(&scope.org_id, 7);
        state.set_sibling_policy_epoch(&scope.account_id, &scope.company_id, 4);
    }
    state.configure_sibling_sqlite(host, placements).await?;
    state.set_f1_delegated_read_enabled(true);
    Ok(state)
}

async fn build_two_replicas() -> Result<
    (
        tempfile::TempDir,
        Arc<SpyCommandBus>,
        Arc<ApiState>,
        Router,
        Arc<ApiState>,
        Router,
    ),
    Error,
> {
    let dir = tempfile::tempdir()?;
    let host = Arc::new(SqliteLifecycleHost::open(
        dir.path().join("local.db"),
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in baseline_table_specs() {
        db.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    aifina_store_sqlite::adapters::tax::migrate(db)?;
    db.execute_batch(&replay_schema(false)?)?;
    db.execute_batch(
        &include_str!("fixtures/sibling/identities.sql").replace("'SIBLING'", "'EXT_DEALS'"),
    )?;
    db.execute_batch(
        "INSERT INTO core_organization
            (id, tenant_account_id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, placement_epoch, write_fence_state, settings)
         VALUES ('org_01J0000000000000000000000C', 'ten_01J00000000000000000000002', 1, 'Neighbor', 'RU', 'RUB', 'LEGAL_ENTITY', 1, 'ACTIVE', '{}');
         INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_id, created_at, valid_from) VALUES
            ('ext_01J00000000000000000000011', 'org_01J0000000000000000000000C', 'EXT_DEALS', 'account', '01963a80-7c10-7000-8000-999999999999', 'ten_01J00000000000000000000002', 1, 1),
            ('ext_01J00000000000000000000012', 'org_01J0000000000000000000000C', 'EXT_DEALS', 'company', '01963a80-7c10-7000-8000-bbbbbbbbbbbb', 'org_01J0000000000000000000000C', 1, 1),
            ('ext_01J00000000000000000000013', 'org_01J0000000000000000000000C', 'EXT_DEALS', 'subject', '01963a80-7c10-7000-8000-000000000888', 'usr_01J00000000000000000000002', 1, 1),
            ('ext_01J00000000000000000000014', 'org_01J0000000000000000000000C', 'EXT_DEALS', 'deal', '01963a80-7c10-7000-8000-0000000000da', 'dir_00000000000000000000000006', 1, 1);",
    )?;
    tx.commit()?;

    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
    // Add neighbor account B to verify strict cross-account isolation.
    let mut neighbor = placements[0].clone();
    neighbor.account_id = ACCOUNT_B.into();
    neighbor.company_id = COMPANY_B.into();
    neighbor.tenant_id = "ten_01J00000000000000000000002".parse()?;
    neighbor.org_id = OrgId::parse(ORG_B)?;
    neighbor.principals[0].actor_id = ActorId::parse(USER_B)?;
    placements.push(neighbor);

    let commands = Arc::new(SpyCommandBus::default());
    let state_a = make_replica(host.clone(), commands.clone(), placements.clone()).await?;
    let mut state_b = make_replica(host, commands.clone(), placements).await?;

    let mut policy = RevocationVerifierPolicy::new(SECRET);
    policy.trust_installation(INSTALL_A, ACCOUNT_A);
    policy.trust_installation(INSTALL_B, ACCOUNT_B);
    state_a.configure_sibling_revocation(policy)?;
    state_b.attach_sibling_revocation_state(state_a.share_sibling_revocation_state());

    let state_a = Arc::new(state_a);
    let state_b = Arc::new(state_b);
    let router_a = build_router(state_a.clone());
    let router_b = build_router(state_b.clone());
    Ok((dir, commands, state_a, router_a, state_b, router_b))
}

fn f1_token(
    jti: &str,
    account: &str,
    company: &str,
    subject_id: &str,
    m: u64,
    seat_epoch: u64,
) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["account_id"] = json!(account);
    c["company_id"] = json!(company);
    c["subject_id"] = json!(subject_id);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    c["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": "GET",
        "operation": "deals.invoices.list",
        "target": DEAL_PATH,
        "body_sha256": body_sha256_hex(b""),
        "mapping_version": m,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_s6",
        "seat_epoch": seat_epoch
    });
    sign("old", 7, &c)
}

async fn send_f1_get(router: &Router, token: &str) -> Result<(u16, Value), Error> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(DEAL_PATH)
        .header("X-Axioma-Sibling-Token", token)
        .body(Body::empty())?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

async fn post_revocation(
    router: &Router,
    event_id: &str,
    payload: &Value,
    secret: &[u8],
) -> Result<(u16, Value), Error> {
    let body = serde_json::to_vec(payload)?;
    let wid = format!("msg_{event_id}");
    let sig = sign_webhook_body(secret, &wid, NOW, &body);
    let req = Request::builder()
        .method(Method::POST)
        .uri(SESSION_REVOKED_WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header(HEADER_PROXYMA_PROFILE, DEFAULT_REVOCATION_ENDPOINT_PROFILE)
        .header(HEADER_WEBHOOK_ID, wid)
        .header(HEADER_WEBHOOK_TIMESTAMP, NOW.to_string())
        .header(HEADER_WEBHOOK_SIGNATURE, sig)
        .body(Body::from(body))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn get_receipt(
    router: &Router,
    event_id: &str,
    secret: &[u8],
) -> Result<(u16, Value), Error> {
    let wid = format!("msg_{event_id}");
    let sig = sign_webhook_body(secret, &wid, NOW, b"");
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("{SESSION_REVOKED_WEBHOOK_PATH}/{event_id}"))
        .header(HEADER_PROXYMA_PROFILE, DEFAULT_REVOCATION_ENDPOINT_PROFILE)
        .header(HEADER_WEBHOOK_ID, wid)
        .header(HEADER_WEBHOOK_TIMESTAMP, NOW.to_string())
        .header(HEADER_WEBHOOK_SIGNATURE, sig)
        .body(Body::empty())?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn grant_a(mapping_version: u64, seat_epoch: u64) -> Result<DelegatedReadGrant, Error> {
    Ok(DelegatedReadGrant {
        account_id: ACCOUNT_A.into(),
        company_id: COMPANY_A.into(),
        actor_id: ActorId::parse(USER_A)?,
        active_role_id: ROLE.into(),
        mapping_version,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 900,
        revoked: false,
    })
}

fn meta_a(role_epoch: u64, app_grant_epoch: u64) -> GrantVersionMeta {
    GrantVersionMeta {
        installed_app_id: INSTALL_A.into(),
        external_actor_user_id: Some(USER_EXT_A.into()),
        role_epoch,
        app_grant_epoch,
        rev_epoch: 1,
        aifina_policy_epoch: Some(7),
    }
}

fn revocation_payload(event_id: &str, reason: &str) -> Value {
    json!({
        "event_id": event_id,
        "event_type": SESSION_REVOKED_EVENT_TYPE,
        "schema_version": SESSION_REVOKED_SCHEMA_VERSION,
        "account_id": ACCOUNT_A,
        "actor_user_id": USER_EXT_A,
        "app_slug": "aifina",
        "installed_app_id": INSTALL_A,
        "reason_code": reason,
        "min_valid_app_seat_epoch": 6,
        "min_valid_role_epoch": 1,
        "rev_epoch": 1,
        "policy_epoch": 4,
        "occurred_at": "2026-12-26T12:00:00Z"
    })
}

#[tokio::test]
async fn two_replica_revocation_idempotency_late_event_and_zero_commands() -> Result<(), Error> {
    let (_dir, commands, state_a, router_a, state_b, router_b) = build_two_replicas().await?;

    // Register initial grants on both replicas (simulating independent pods reading the same authority).
    let g_a = grant_a(3, 6)?;
    let m_a = meta_a(1, 1);
    state_a.upsert_delegated_read_grant_with_meta(g_a.clone(), m_a.clone());
    state_b.upsert_delegated_read_grant_with_meta(g_a, m_a);

    let g_b = DelegatedReadGrant {
        account_id: ACCOUNT_B.into(),
        company_id: COMPANY_B.into(),
        actor_id: ActorId::parse(USER_B)?,
        active_role_id: ROLE.into(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 900,
        revoked: false,
    };
    let m_b = GrantVersionMeta {
        installed_app_id: INSTALL_B.into(),
        external_actor_user_id: Some(USER_EXT_B.into()),
        role_epoch: 1,
        app_grant_epoch: 1,
        rev_epoch: 1,
        aifina_policy_epoch: Some(7),
    };
    state_a.upsert_delegated_read_grant_with_meta(g_b.clone(), m_b.clone());
    state_b.upsert_delegated_read_grant_with_meta(g_b, m_b);

    // Before revocation: Replica A & B admit F1 delegated read (200).
    let (s, _) = send_f1_get(
        &router_a,
        &f1_token("pre-a", ACCOUNT_A, COMPANY_A, USER_EXT_A, 3, 6)?,
    )
    .await?;
    assert_eq!(s, 200);
    let (s, _) = send_f1_get(
        &router_b,
        &f1_token("pre-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 3, 6)?,
    )
    .await?;
    assert_eq!(s, 200);

    // Deliver bad HMAC -> 401; PUT -> 405; unknown subpath -> 404.
    let eid = "01963a80-7c10-7000-8000-00000000e101";
    let mut ev_map = revocation_payload(eid, "mapping_revoked");
    ev_map["mapping_version"] = json!(3);
    let (bad_s, _) = post_revocation(&router_a, eid, &ev_map, b"wrong_secret").await?;
    assert_eq!(bad_s, 401);
    let put_resp = router_a
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(SESSION_REVOKED_WEBHOOK_PATH)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(put_resp.status().as_u16(), 405);
    let sub_resp = router_a
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("{SESSION_REVOKED_WEBHOOK_PATH}/{eid}/extra"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(sub_resp.status().as_u16(), 404);

    // Apply mapping_revoked (m3) on Replica A.
    let (s, receipt1) = post_revocation(&router_a, eid, &ev_map, SECRET).await?;
    assert_eq!(s, 200);
    assert_eq!(receipt1["status"], "applied");
    assert_eq!(receipt1["duplicate"], false);
    assert_eq!(receipt1["applied"], true);
    assert_eq!(receipt1["affected_grants"], 1);

    // Old grant has ZERO successful reads on BOTH replicas immediately after confirmation.
    let (sa, _) = send_f1_get(
        &router_a,
        &f1_token("old-a", ACCOUNT_A, COMPANY_A, USER_EXT_A, 3, 6)?,
    )
    .await?;
    assert_eq!(sa, 403);
    let (sb, _) = send_f1_get(
        &router_b,
        &f1_token("old-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 3, 6)?,
    )
    .await?;
    assert_eq!(sb, 403);

    // Neighbor account B is completely unaffected (200 on Replica B).
    let (sn, _) = send_f1_get(
        &router_b,
        &f1_token("nb-b", ACCOUNT_B, COMPANY_B, USER_EXT_B, 3, 6)?,
    )
    .await?;
    assert_eq!(sn, 200);

    // Duplicate delivery of the SAME event_id to Replica B -> 200, duplicate=true, single stored outcome.
    let (sd, receipt2) = post_revocation(&router_b, eid, &ev_map, SECRET).await?;
    assert_eq!(sd, 200);
    assert_eq!(receipt2["duplicate"], true);
    assert_eq!(receipt2["status"], "applied");
    assert_eq!(receipt2["affected_grants"], 1);
    assert_eq!(
        state_a
            .share_sibling_revocation_state()
            .applied_event_count(),
        1
    );

    // Conflicting payload under same event_id -> 409.
    let mut conflict = ev_map.clone();
    conflict["mapping_version"] = json!(4);
    let (sc, _) = post_revocation(&router_b, eid, &conflict, SECRET).await?;
    assert_eq!(sc, 409);

    // Sender re-reads stored receipt from Replica B after simulated lost response on Replica A.
    let (sr, reread) = get_receipt(&router_b, eid, SECRET).await?;
    assert_eq!(sr, 200);
    assert_eq!(reread["event_id"], eid);
    assert_eq!(reread["status"], "applied");
    let (sr_bad, _) = get_receipt(&router_b, eid, b"wrong_secret").await?;
    assert_eq!(sr_bad, 401);

    // New grant with mapping_version=4 succeeds on both replicas.
    let g_new = grant_a(4, 6)?;
    let m_new = meta_a(1, 2);
    state_a.upsert_delegated_read_grant_with_meta(g_new.clone(), m_new.clone());
    state_b.upsert_delegated_read_grant_with_meta(g_new, m_new);
    let (s_new, _) = send_f1_get(
        &router_b,
        &f1_token("new-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 4, 6)?,
    )
    .await?;
    assert_eq!(s_new, 200);

    // Late out-of-order m3 revocation arrives on Replica A -> superseded_by_newer_grant; new grant preserved!
    let late_eid = "01963a80-7c10-7000-8000-00000000e102";
    let ev_late = revocation_payload(late_eid, "mapping_revoked");
    let mut ev_late = ev_late;
    ev_late["mapping_version"] = json!(3);
    let (sl, late_receipt) = post_revocation(&router_a, late_eid, &ev_late, SECRET).await?;
    assert_eq!(sl, 200);
    assert_eq!(late_receipt["status"], "superseded_by_newer_grant");
    assert_eq!(late_receipt["preserved_newer_grants"], 1);
    let (s_after, _) = send_f1_get(
        &router_b,
        &f1_token("after-late-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 4, 6)?,
    )
    .await?;
    assert_eq!(s_after, 200);

    // Uncertain delivery closes C16 access on both replicas with 503 until reconciled.
    state_a.set_sibling_revocation_uncertain(ACCOUNT_A, INSTALL_A, true);
    let (su_a, _) = send_f1_get(
        &router_a,
        &f1_token("unc-a", ACCOUNT_A, COMPANY_A, USER_EXT_A, 4, 6)?,
    )
    .await?;
    let (su_b, _) = send_f1_get(
        &router_b,
        &f1_token("unc-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 4, 6)?,
    )
    .await?;
    assert_eq!(su_a, 503);
    assert_eq!(su_b, 503);
    state_a.set_sibling_revocation_uncertain(ACCOUNT_A, INSTALL_A, false);
    let (s_rec, _) = send_f1_get(
        &router_b,
        &f1_token("rec-b", ACCOUNT_A, COMPANY_A, USER_EXT_A, 4, 6)?,
    )
    .await?;
    assert_eq!(s_rec, 200);

    // Zero accounting commands from F1 or revocation webhook.
    assert!(
        commands
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    );
    Ok(())
}

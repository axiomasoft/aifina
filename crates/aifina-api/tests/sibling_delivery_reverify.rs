//! Regression tests for C36c delivery-time version re-verification (`Z281`, `Z282`).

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
use aifina_core::{ActorId, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
    licensing::seat_lease::SeatLeaseGrant,
};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, sibling_replay::replay_schema};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use tower::ServiceExt;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error>;

const NOW: i64 = 1_800_000_000;
const LIMIT_T: i64 = NOW + 900;
const SECRET: &[u8] = b"whsec_c36c_delivery_reverify_secret";
const ACCOUNT_A: &str = "01963a80-7c10-7000-8000-112233445566";
const COMPANY_A: &str = "01963a80-7c10-7000-8000-aabbccddeeff";
const INSTALL_A: &str = "01963a80-7c10-7000-8000-000000000333";
const ORG_A: &str = "org_01J00000000000000000000001";
const USER_A: &str = "usr_01J00000000000000000000001";
const USER_EXT_A: &str = "01963a80-7c10-7000-8000-000000000002";

const ACCOUNT_B: &str = "01963a80-7c10-7000-8000-999999999999";
const COMPANY_B: &str = "01963a80-7c10-7000-8000-bbbbbbbbbbbb";
const INSTALL_B: &str = "01963a80-7c10-7000-8000-000000000444";
const ORG_B: &str = "org_01J0000000000000000000000C";
const USER_B: &str = "usr_01J00000000000000000000002";
const USER_EXT_B: &str = "01963a80-7c10-7000-8000-000000000888";

const ROLE: &str = "role_chief_accountant";
const DEAL_UUID: &str = "01963a80-7c10-7000-8000-0000000000da";
const GRID_WINDOW_PATH: &str = "/api/v1/seams/sibling/invoice/grid-window";
const FORM_PREVIEW_PATH: &str = "/api/v1/seams/sibling/invoice/form-preview";
const DEAL_INVOICES_PATH: &str =
    "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";

#[derive(Default)]
struct CountingCommandBus(AtomicUsize);

impl CountingCommandBus {
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _envelope: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.0.fetch_add(1, Ordering::SeqCst);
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

/// Deterministic async query that can pause mid-flight so the test can mutate live
/// `c4`, `p7`, `staff`, `grant`, `T`, role, or unknown state before response delivery.
struct DelayedInvoiceQuery {
    pause_next: AtomicBool,
    entered: Notify,
    release: Notify,
    executions: AtomicUsize,
}

impl DelayedInvoiceQuery {
    fn new() -> Self {
        Self {
            pause_next: AtomicBool::new(false),
            entered: Notify::new(),
            release: Notify::new(),
            executions: AtomicUsize::new(0),
        }
    }

    fn arm_pause(&self) {
        self.pause_next.store(true, Ordering::SeqCst);
    }
}

impl SemanticQuery for DelayedInvoiceQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            self.executions.fetch_add(1, Ordering::SeqCst);
            if self.pause_next.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            let data = match query.view_key.as_str() {
                "sibling.invoice.grid_window" => json!({
                    "dealUuid": DEAL_UUID,
                    "orgId": ctx.org_id.as_str(),
                    "snapshot": "r12",
                    "rows": [{
                        "invoiceId": "doc_01J0000000000000000000184",
                        "number": "184",
                        "date": "2026-12-16",
                        "totalGross": {"minor": "250000", "currency": "RUB"},
                        "paid": {"minor": "0", "currency": "RUB"},
                        "balance": {"minor": "250000", "currency": "RUB"}
                    }]
                }),
                "sibling.invoice.form_preview" => json!({
                    "invoiceId": "doc_01J0000000000000000000184",
                    "number": "184",
                    "date": "2026-12-16",
                    "version": "v1",
                    "snapshot": "r12",
                    "totalGross": {"minor": "250000", "currency": "RUB"},
                    "paid": {"minor": "0", "currency": "RUB"},
                    "balance": {"minor": "250000", "currency": "RUB"}
                }),
                _ => Value::Null,
            };
            Ok(QueryPage {
                data,
                next_cursor: None,
            })
        })
    }
}

struct TestHarness {
    state: Arc<ApiState>,
    app: Router,
    queries: Arc<DelayedInvoiceQuery>,
    commands: Arc<CountingCommandBus>,
    jti_seq: Mutex<u64>,
    _dir: tempfile::TempDir,
}

impl TestHarness {
    async fn new() -> Result<Self, Error> {
        let dir = tempfile::tempdir()?;
        let host = Arc::new(SqliteLifecycleHost::open(
            dir.path().join("c36c.sqlite"),
            &Zeroizing::new([0x36; 32]),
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
        let mut neighbor = placements[0].clone();
        neighbor.account_id = ACCOUNT_B.into();
        neighbor.company_id = COMPANY_B.into();
        neighbor.tenant_id = "ten_01J00000000000000000000002".parse()?;
        neighbor.org_id = OrgId::parse(ORG_B)?;
        neighbor.principals[0].actor_id = ActorId::parse(USER_B)?;
        placements.push(neighbor);

        let commands = Arc::new(CountingCommandBus::default());
        let queries = Arc::new(DelayedInvoiceQuery::new());
        let mut state = ApiState::with_inner_cqrs(
            Default::default(),
            commands.clone(),
            queries.clone(),
            Default::default(),
        );
        state
            .configure_sibling_sqlite(host, placements.clone())
            .await?;
        state.semantic_query = queries.clone();
        state.command_bus = commands.clone();
        state.set_clock_override_epoch_secs(Some(NOW));
        state.sibling_verifying_keys.insert(
            "c36c-k1".into(),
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
        let mut rev_policy = RevocationVerifierPolicy::new(SECRET);
        rev_policy.trust_installation(INSTALL_A, ACCOUNT_A);
        rev_policy.trust_installation(INSTALL_B, ACCOUNT_B);
        state.configure_sibling_revocation(rev_policy)?;
        state.set_f1_delegated_read_enabled(true);
        state.set_f1_require_request_binding(true);
        state.set_sibling_resolver_available(true);

        state.upsert_delegated_read_grant_with_meta(
            DelegatedReadGrant {
                account_id: ACCOUNT_A.into(),
                company_id: COMPANY_A.into(),
                actor_id: ActorId::parse(USER_A)?,
                active_role_id: ROLE.into(),
                mapping_version: 3,
                assignment_epoch: 7,
                seat_allocation_id: "seat_s6_a".into(),
                seat_epoch: 6,
                sibling_policy_epoch: 4,
                expires_at_secs: LIMIT_T,
                revoked: false,
            },
            GrantVersionMeta {
                installed_app_id: INSTALL_A.into(),
                external_actor_user_id: Some(USER_EXT_A.into()),
                role_epoch: 1,
                app_grant_epoch: 1,
                rev_epoch: 1,
                aifina_policy_epoch: Some(7),
            },
        );
        state.upsert_delegated_read_grant_with_meta(
            DelegatedReadGrant {
                account_id: ACCOUNT_B.into(),
                company_id: COMPANY_B.into(),
                actor_id: ActorId::parse(USER_B)?,
                active_role_id: ROLE.into(),
                mapping_version: 3,
                assignment_epoch: 7,
                seat_allocation_id: "seat_s6_b".into(),
                seat_epoch: 6,
                sibling_policy_epoch: 4,
                expires_at_secs: LIMIT_T,
                revoked: false,
            },
            GrantVersionMeta {
                installed_app_id: INSTALL_B.into(),
                external_actor_user_id: Some(USER_EXT_B.into()),
                role_epoch: 1,
                app_grant_epoch: 1,
                rev_epoch: 1,
                aifina_policy_epoch: Some(7),
            },
        );

        let state = Arc::new(state);
        let app = build_router(state.clone());
        Ok(Self {
            state,
            app,
            queries,
            commands,
            jti_seq: Mutex::new(1),
            _dir: dir,
        })
    }
}

struct F1ReqParams<'a> {
    method: Method,
    path: &'a str,
    operation: &'a str,
    body_bytes: Vec<u8>,
    account_id: &'a str,
    company_id: &'a str,
    user_ext_id: &'a str,
    c4: u64,
    p7: u64,
    mapping_version: u64,
    assignment_epoch: u64,
    seat_allocation_id: &'a str,
    seat_epoch: u64,
    now_secs: i64,
    seat_grant_header: Option<&'a str>,
}

struct PreviewParams<'a> {
    c4: u64,
    p7: u64,
    mapping_version: u64,
    assignment_epoch: u64,
    seat_epoch: u64,
    now_secs: i64,
    seat_grant_header: Option<&'a str>,
}

impl TestHarness {
    fn next_jti(&self) -> String {
        let mut guard = self
            .jti_seq
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = *guard;
        *guard += 1;
        format!("01963a80-7c10-7000-8000-{id:012x}")
    }

    fn build_f1_request(&self, p: F1ReqParams<'_>) -> Result<Request<Body>, Error> {
        let jti = self.next_jti();
        let mut payload = claims(&jti, p.now_secs);
        payload["account_id"] = json!(p.account_id);
        payload["company_id"] = json!(p.company_id);
        payload["subject_id"] = json!(p.user_ext_id);
        payload["active_role_id"] = json!(ROLE);
        payload["sibling_policy_epoch"] = json!(p.c4);
        payload["aifina_policy_epoch"] = json!(p.p7);
        payload["request_binding"] = json!({
            "profile": DELEGATED_READ_PROFILE_V1,
            "method": p.method.as_str(),
            "operation": p.operation,
            "target": p.path,
            "body_sha256": body_sha256_hex(&p.body_bytes),
            "mapping_version": p.mapping_version,
            "assignment_epoch": p.assignment_epoch,
            "seat_allocation_id": p.seat_allocation_id,
            "seat_epoch": p.seat_epoch,
        });
        let token = sign("c36c-k1", 7, &payload)?;
        let mut builder = Request::builder()
            .method(p.method)
            .uri(p.path)
            .header("content-type", "application/json")
            .header("X-Axioma-Sibling-Token", token);
        if let Some(sg) = p.seat_grant_header {
            builder = builder.header("x-seat-grant", sg);
        }
        Ok(builder.body(Body::from(p.body_bytes))?)
    }

    fn grid_window_req_a(&self, c4: u64, p7: u64, now_secs: i64) -> Result<Request<Body>, Error> {
        let body_bytes = serde_json::to_vec(&json!({
            "dealUuid": DEAL_UUID,
            "snapshot": "r12",
            "limit": 20
        }))?;
        self.build_f1_request(F1ReqParams {
            method: Method::POST,
            path: GRID_WINDOW_PATH,
            operation: "invoice.grid_window",
            body_bytes,
            account_id: ACCOUNT_A,
            company_id: COMPANY_A,
            user_ext_id: USER_EXT_A,
            c4,
            p7,
            mapping_version: 3,
            assignment_epoch: 7,
            seat_allocation_id: "seat_s6_a",
            seat_epoch: 6,
            now_secs,
            seat_grant_header: None,
        })
    }

    fn form_preview_req_a(&self, p: PreviewParams<'_>) -> Result<Request<Body>, Error> {
        let body_bytes = serde_json::to_vec(&json!({
            "dealUuid": DEAL_UUID,
            "invoiceId": "doc_01J0000000000000000000184",
            "snapshot": "r12"
        }))?;
        self.build_f1_request(F1ReqParams {
            method: Method::POST,
            path: FORM_PREVIEW_PATH,
            operation: "invoice.form_preview",
            body_bytes,
            account_id: ACCOUNT_A,
            company_id: COMPANY_A,
            user_ext_id: USER_EXT_A,
            c4: p.c4,
            p7: p.p7,
            mapping_version: p.mapping_version,
            assignment_epoch: p.assignment_epoch,
            seat_allocation_id: "seat_s6_a",
            seat_epoch: p.seat_epoch,
            now_secs: p.now_secs,
            seat_grant_header: p.seat_grant_header,
        })
    }

    fn grid_window_req_b(&self, now_secs: i64) -> Result<Request<Body>, Error> {
        let body_bytes = serde_json::to_vec(&json!({
            "dealUuid": DEAL_UUID,
            "snapshot": "r12",
            "limit": 20
        }))?;
        self.build_f1_request(F1ReqParams {
            method: Method::POST,
            path: GRID_WINDOW_PATH,
            operation: "invoice.grid_window",
            body_bytes,
            account_id: ACCOUNT_B,
            company_id: COMPANY_B,
            user_ext_id: USER_EXT_B,
            c4: 4,
            p7: 7,
            mapping_version: 3,
            assignment_epoch: 7,
            seat_allocation_id: "seat_s6_b",
            seat_epoch: 6,
            now_secs,
            seat_grant_header: None,
        })
    }

    async fn send(&self, req: Request<Body>) -> Result<(StatusCode, Value, String), Error> {
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, json, text))
    }

    async fn post_revocation_webhook(
        &self,
        event_id: &str,
        payload: Value,
    ) -> Result<(StatusCode, Value), Error> {
        let body = serde_json::to_vec(&payload)?;
        let ts = NOW.to_string();
        let sig = sign_webhook_body(SECRET, event_id, NOW, &body);
        let req = Request::builder()
            .method(Method::POST)
            .uri(SESSION_REVOKED_WEBHOOK_PATH)
            .header("content-type", "application/json")
            .header(HEADER_PROXYMA_PROFILE, DEFAULT_REVOCATION_ENDPOINT_PROFILE)
            .header(HEADER_WEBHOOK_ID, event_id)
            .header(HEADER_WEBHOOK_TIMESTAMP, ts)
            .header(HEADER_WEBHOOK_SIGNATURE, sig)
            .body(Body::from(body))?;
        let (status, json, _) = self.send(req).await?;
        Ok((status, json))
    }
}

fn assert_no_invoice_leak(raw: &str) {
    assert!(
        !raw.contains("250000") && !raw.contains("doc_01J0000000000000000000184"),
        "refused response must not leak invoice data: {raw}"
    );
}

async fn run_inflight_and_mutate<F>(
    h: &TestHarness,
    req: Request<Body>,
    mutate: F,
) -> Result<(StatusCode, Value, String), Error>
where
    F: FnOnce(&Arc<ApiState>),
{
    h.queries.arm_pause();
    let app = h.app.clone();
    let handle = tokio::spawn(async move {
        let resp = app
            .oneshot(req)
            .await
            .map_err(|e| format!("oneshot: {e}"))?;
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .map_err(|e| format!("body: {e}"))?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok::<_, String>((status, json, text))
    });
    h.queries.entered.notified().await;
    mutate(&h.state);
    h.queries.release.notify_one();
    handle.await?.map_err(Into::into)
}

#[tokio::test]
async fn delivery_reverify_rejects_inflight_version_drift_t_expiry_role_and_unknown_state()
-> Result<(), Error> {
    let user_a = ActorId::parse(USER_A)?;
    let org_a = OrgId::parse(ORG_A)?;

    // 1. In-flight c4 drift (4 -> 5) WITHOUT any webhook delivered.
    {
        let h = TestHarness::new().await?;
        let (st_ok, body_ok, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);
        assert_eq!(body_ok["data"]["rows"][0]["number"], "184");
        assert!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a)
                >= 1
        );

        let (st, body, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, |s| {
            s.set_sibling_policy_epoch(ACCOUNT_A, COMPANY_A, 5);
        })
        .await?;
        assert_eq!(st, StatusCode::CONFLICT);
        assert_eq!(body["code"], "axioma.auth.policy_epoch_stale");
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
        assert_eq!(st_b, StatusCode::OK);
        assert_eq!(h.commands.count(), 0);
    }

    // 2. In-flight p7 -> p8 drift WITHOUT any webhook delivered.
    {
        let h = TestHarness::new().await?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);

        let org_a_clone = org_a.clone();
        let (st, body, raw) =
            run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, move |s| {
                s.set_policy_epoch(&org_a_clone, 8);
            })
            .await?;
        assert_eq!(st, StatusCode::CONFLICT);
        assert_eq!(body["code"], "axioma.auth.policy_epoch_stale");
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
        assert_eq!(st_b, StatusCode::OK);
    }

    // 3. In-flight staff epoch bump WITHOUT any webhook delivered.
    {
        let h = TestHarness::new().await?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);

        let user_a_clone = user_a.clone();
        let (st, _, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, move |s| {
            s.bump_staff_epoch(&user_a_clone);
        })
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
    }

    // 4. In-flight grant drift: mapping_version (m3 -> m4), assignment_epoch (7 -> 8), seat_epoch (6 -> 7) WITHOUT webhook.
    for (label, mv, ae, se) in [
        ("mapping_version", 4u64, 7u64, 6u64),
        ("assignment_epoch", 3u64, 8u64, 6u64),
        ("seat_epoch", 3u64, 7u64, 7u64),
    ] {
        let h = TestHarness::new().await?;
        let base_preview = || PreviewParams {
            c4: 4,
            p7: 7,
            mapping_version: 3,
            assignment_epoch: 7,
            seat_epoch: 6,
            now_secs: NOW,
            seat_grant_header: None,
        };
        let (st_ok, _, _) = h.send(h.form_preview_req_a(base_preview())?).await?;
        assert_eq!(st_ok, StatusCode::OK, "baseline for {label}");

        let user_a_clone = user_a.clone();
        let (st, _, raw) =
            run_inflight_and_mutate(&h, h.form_preview_req_a(base_preview())?, move |s| {
                s.upsert_delegated_read_grant(DelegatedReadGrant {
                    account_id: ACCOUNT_A.into(),
                    company_id: COMPANY_A.into(),
                    actor_id: user_a_clone,
                    active_role_id: ROLE.into(),
                    mapping_version: mv,
                    assignment_epoch: ae,
                    seat_allocation_id: "seat_s6_a".into(),
                    seat_epoch: se,
                    sibling_policy_epoch: 4,
                    expires_at_secs: LIMIT_T,
                    revoked: false,
                });
            })
            .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "inflight drift {label}");
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0,
            "session closed for {label}"
        );
    }

    // 5. In-flight T expiry WITHOUT changing p7 (p7 stays 7!).
    {
        let h = TestHarness::new().await?;
        h.state.set_clock_override_epoch_secs(Some(LIMIT_T - 1));
        let (st, _, raw) =
            run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, LIMIT_T - 1)?, |s| {
                // Clock reaches T while p7 remains 7 and c4 remains 4.
                s.set_clock_override_epoch_secs(Some(LIMIT_T));
            })
            .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        // Subsequent request at T with unchanged p7=7 is also denied at admission.
        let (st_after, _, raw_after) = h.send(h.grid_window_req_a(4, 7, LIMIT_T)?).await?;
        assert_eq!(st_after, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw_after);
    }

    // 6. In-flight role revocation AND switch to a new role lacking doc.primary.read WITHOUT webhook.
    {
        let h = TestHarness::new().await?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);

        let org_a_clone = org_a.clone();
        let (st, _, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, move |s| {
            let _ = s.authz.with_lock(|st| {
                st.registry
                    .revoke_user_role(&org_a_clone, USER_A, "builtin.chief_accountant");
                Ok(())
            });
            let _ = s.authz.grant_role(
                UserRoleAssignment {
                    id: "sibling-new-role-org-admin".into(),
                    org_id: org_a_clone,
                    user_id: USER_A.into(),
                    role_id: "builtin.org_admin".into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "owner".into(),
                    grant_reason: "role-switch-without-primary-read".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            );
        })
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        // Fresh request under the new role lacking doc.primary.read is also denied with 0 commands.
        let (st_new_role, _, raw_new_role) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_new_role, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw_new_role);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        assert_eq!(h.commands.count(), 0);
    }

    // 7. Unknown state mid-flight -> 503 fail-closed + old session closed (resolver down, c4=0, p7=0, uncertain).
    for kind in ["resolver_down", "unknown_c4", "unknown_p7", "uncertain"] {
        let h = TestHarness::new().await?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);
        let org_a_clone = org_a.clone();
        let (st, _, raw) =
            run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, move |s| match kind {
                "resolver_down" => s.set_sibling_resolver_available(false),
                "unknown_c4" => s.clear_sibling_policy_epoch(ACCOUNT_A, COMPANY_A),
                "unknown_p7" => s.set_policy_epoch(&org_a_clone, 0),
                "uncertain" => s.set_sibling_revocation_uncertain(ACCOUNT_A, INSTALL_A, true),
                _ => unreachable!(),
            })
            .await?;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "unknown state {kind}");
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0,
            "old session must be closed on {kind}"
        );
        if kind != "resolver_down" {
            let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
            assert_eq!(st_b, StatusCode::OK, "Account B unaffected on {kind}");
        }
        assert_eq!(h.commands.count(), 0);
    }

    Ok(())
}

#[tokio::test]
async fn z281_clean_copy_revocations_lost_webhook_duplicate_and_late_replay_after_new_grant()
-> Result<(), Error> {
    let user_a = ActorId::parse(USER_A)?;
    let org_a = OrgId::parse(ORG_A)?;

    for (idx, (reason, extra_field)) in [
        ("role_revoked", json!({"min_valid_role_epoch": 2})),
        (
            "seat_revoked",
            json!({"min_valid_app_seat_epoch": 7, "seat_epoch": 6}),
        ),
        ("app_uninstalled", json!({"app_grant_epoch": 2})),
        ("mapping_revoked", json!({"mapping_version": 3})),
    ]
    .into_iter()
    .enumerate()
    {
        let h = TestHarness::new().await?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK, "baseline {reason}");

        // Lost webhook: operator sees uncertainty, old grant has 0 successful reads, Account B unaffected.
        h.state
            .set_sibling_revocation_uncertain(ACCOUNT_A, INSTALL_A, true);
        let (st_unc, _, raw_unc) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(
            st_unc,
            StatusCode::SERVICE_UNAVAILABLE,
            "uncertain {reason}"
        );
        assert_no_invoice_leak(&raw_unc);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
        assert_eq!(st_b, StatusCode::OK);

        // Webhook eventually arrives and is applied, then replayed once (idempotent).
        h.state
            .set_sibling_revocation_uncertain(ACCOUNT_A, INSTALL_A, false);
        let event_id = format!("01963a80-7c10-7000-8000-00000000c36{idx}");
        let mut ev = json!({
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
            "rev_epoch": 2,
            "policy_epoch": 4,
            "occurred_at": "2026-12-26T12:00:00Z",
            "company_id": COMPANY_A,
            "active_role_id": ROLE
        });
        if let Some(extra_map) = extra_field.as_object() {
            for (k, v) in extra_map {
                ev[k] = v.clone();
            }
        }
        let (st_w1, r1) = h.post_revocation_webhook(&event_id, ev.clone()).await?;
        assert_eq!(st_w1, StatusCode::OK, "webhook 1 {reason}");
        assert_eq!(r1["duplicate"], false);
        assert_eq!(r1["applied"], true);

        let (st_w2, r2) = h.post_revocation_webhook(&event_id, ev.clone()).await?;
        assert_eq!(st_w2, StatusCode::OK, "webhook dup {reason}");
        assert_eq!(r2["duplicate"], true);
        assert_eq!(
            h.state
                .share_sibling_revocation_state()
                .applied_event_count(),
            1
        );

        // Old grant still has 0 successful reads.
        let (st_old, _, raw_old) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_old, StatusCode::FORBIDDEN, "old grant denied {reason}");
        assert_no_invoice_leak(&raw_old);

        // New grant is issued with bumped epochs (p9, c5, m4, ae8, se7, role_epoch=2, app_grant_epoch=2).
        h.state.set_policy_epoch(&org_a, 9);
        h.state.set_sibling_policy_epoch(ACCOUNT_A, COMPANY_A, 5);
        h.state.upsert_delegated_read_grant_with_meta(
            DelegatedReadGrant {
                account_id: ACCOUNT_A.into(),
                company_id: COMPANY_A.into(),
                actor_id: user_a.clone(),
                active_role_id: ROLE.into(),
                mapping_version: 4,
                assignment_epoch: 8,
                seat_allocation_id: "seat_s6_a".into(),
                seat_epoch: 7,
                sibling_policy_epoch: 5,
                expires_at_secs: LIMIT_T + 900,
                revoked: false,
            },
            GrantVersionMeta {
                installed_app_id: INSTALL_A.into(),
                external_actor_user_id: Some(USER_EXT_A.into()),
                role_epoch: 2,
                app_grant_epoch: 2,
                rev_epoch: 2,
                aifina_policy_epoch: Some(9),
            },
        );

        // Late replay of an older revocation event does NOT cancel the newer grant.
        let late_id = format!("01963a80-7c10-7000-8000-00000000d36{idx}");
        let mut late_ev = ev;
        late_ev["event_id"] = json!(late_id);
        let (st_late, r_late) = h.post_revocation_webhook(&late_id, late_ev).await?;
        assert_eq!(st_late, StatusCode::OK);
        assert_eq!(r_late["status"], "superseded_by_newer_grant");
        assert_eq!(r_late["preserved_newer_grants"], 1);

        // Fresh read with the new grant succeeds with exact invoice #184 and 0 commands.
        let (st_new, body_new, _) = h
            .send(h.form_preview_req_a(PreviewParams {
                c4: 5,
                p7: 9,
                mapping_version: 4,
                assignment_epoch: 8,
                seat_epoch: 7,
                now_secs: NOW,
                seat_grant_header: None,
            })?)
            .await?;
        assert_eq!(st_new, StatusCode::OK, "new grant read {reason}");
        assert_eq!(body_new["data"]["number"], "184");
        assert_eq!(body_new["data"]["balance"]["minor"], "250000");
        assert_eq!(body_new["meta"]["policyEpoch"], 9);
        assert_eq!(h.commands.count(), 0);
    }

    Ok(())
}

#[tokio::test]
async fn z282_sleep_aba_network_loss_logout_t_expiry_p9_recovery_s07_and_rollback()
-> Result<(), Error> {
    let h = TestHarness::new().await?;
    let user_a = ActorId::parse(USER_A)?;
    let org_a = OrgId::parse(ORG_A)?;

    // 1. Tab 1 active on Company A at p7 before T.
    let (st1, b1, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(b1["data"]["rows"][0]["number"], "184");
    assert_eq!(b1["meta"]["policyEpoch"], 7);

    // 2. Tab 2 switches A -> B -> A (assignment_epoch bumps 7 -> 8). Stale Tab 1 p7/ae7 fails closed.
    h.state.upsert_delegated_read_grant(DelegatedReadGrant {
        account_id: ACCOUNT_A.into(),
        company_id: COMPANY_A.into(),
        actor_id: user_a.clone(),
        active_role_id: ROLE.into(),
        mapping_version: 3,
        assignment_epoch: 8,
        seat_allocation_id: "seat_s6_a".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: LIMIT_T,
        revoked: false,
    });
    let (st_aba, _, raw_aba) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
    assert_eq!(st_aba, StatusCode::FORBIDDEN);
    assert_no_invoice_leak(&raw_aba);
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
        0
    );

    // 3. p8 during network loss: unknown state -> 503; after network returns at p8 -> old p7 returns 409.
    h.state.set_sibling_resolver_available(false);
    h.state.set_policy_epoch(&org_a, 8);
    let preview_p7_ae8 = || PreviewParams {
        c4: 4,
        p7: 7,
        mapping_version: 3,
        assignment_epoch: 8,
        seat_epoch: 6,
        now_secs: NOW,
        seat_grant_header: None,
    };
    let (st_net, _, raw_net) = h.send(h.form_preview_req_a(preview_p7_ae8())?).await?;
    assert_eq!(st_net, StatusCode::SERVICE_UNAVAILABLE);
    assert_no_invoice_leak(&raw_net);

    h.state.set_sibling_resolver_available(true);
    let (st_p8, b_p8, raw_p8) = h.send(h.form_preview_req_a(preview_p7_ae8())?).await?;
    assert_eq!(st_p8, StatusCode::CONFLICT);
    assert_eq!(b_p8["code"], "axioma.auth.policy_epoch_stale");
    assert_no_invoice_leak(&raw_p8);

    // 4. Logout / grant revocation closes session and denies reads.
    h.state
        .revoke_delegated_read_grant(ACCOUNT_A, COMPANY_A, &user_a, ROLE);
    let (st_logout, _, raw_logout) = h
        .send(h.form_preview_req_a(PreviewParams {
            c4: 4,
            p7: 8,
            mapping_version: 3,
            assignment_epoch: 8,
            seat_epoch: 6,
            now_secs: NOW,
            seat_grant_header: None,
        })?)
        .await?;
    assert_eq!(st_logout, StatusCode::FORBIDDEN);
    assert_no_invoice_leak(&raw_logout);

    // 5. Recovery at p9 with fresh grant -> 200 OK with invoice #184 and policyEpoch 9.
    h.state.set_policy_epoch(&org_a, 9);
    h.state.upsert_delegated_read_grant(DelegatedReadGrant {
        account_id: ACCOUNT_A.into(),
        company_id: COMPANY_A.into(),
        actor_id: user_a.clone(),
        active_role_id: ROLE.into(),
        mapping_version: 3,
        assignment_epoch: 8,
        seat_allocation_id: "seat_s6_a".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: LIMIT_T + 900,
        revoked: false,
    });
    let preview_p9 = |seat_grant_header| PreviewParams {
        c4: 4,
        p7: 9,
        mapping_version: 3,
        assignment_epoch: 8,
        seat_epoch: 6,
        now_secs: NOW,
        seat_grant_header,
    };
    let (st_p9, b_p9, _) = h.send(h.form_preview_req_a(preview_p9(None))?).await?;
    assert_eq!(st_p9, StatusCode::OK);
    assert_eq!(b_p9["data"]["number"], "184");
    assert_eq!(b_p9["data"]["balance"]["minor"], "250000");
    assert_eq!(b_p9["meta"]["policyEpoch"], 9);

    // 6. S07: expired existing X-Seat-Grant is refused at delivery; F1 never acquires a new seat lease or posts commands.
    let expired_seat = serde_json::to_string(&SeatLeaseGrant {
        lease_id: PrefixedUlid::parse("lse_01J00000000000000000000001")?,
        lease_token: "seat-tok".into(),
        fencing_seq: 1,
        pool_epoch: 1,
        placement_epoch: 1,
        heartbeat_after_sec: 30,
        expires_at_secs: NOW,
    })?;
    let (st_seat, _, raw_seat) = h
        .send(h.form_preview_req_a(preview_p9(Some(&expired_seat)))?)
        .await?;
    assert_eq!(st_seat, StatusCode::FORBIDDEN);
    assert_no_invoice_leak(&raw_seat);

    let seat_acq_body = serde_json::to_vec(&json!({"clientKind": "web"}))?;
    let seat_acq_req = h.build_f1_request(F1ReqParams {
        method: Method::POST,
        path: "/api/v1/licensing/seats/acquire",
        operation: "lic.seat.acquire",
        body_bytes: seat_acq_body,
        account_id: ACCOUNT_A,
        company_id: COMPANY_A,
        user_ext_id: USER_EXT_A,
        c4: 4,
        p7: 9,
        mapping_version: 3,
        assignment_epoch: 8,
        seat_allocation_id: "seat_s6_a",
        seat_epoch: 6,
        now_secs: NOW,
        seat_grant_header: None,
    })?;
    let (st_acq, _, _) = h.send(seat_acq_req).await?;
    assert_eq!(st_acq, StatusCode::FORBIDDEN);

    let create_body = serde_json::to_vec(&json!({"directionId": "dir_1"}))?;
    let create_req = h.build_f1_request(F1ReqParams {
        method: Method::POST,
        path: DEAL_INVOICES_PATH,
        operation: "deals.invoices.create",
        body_bytes: create_body,
        account_id: ACCOUNT_A,
        company_id: COMPANY_A,
        user_ext_id: USER_EXT_A,
        c4: 4,
        p7: 9,
        mapping_version: 3,
        assignment_epoch: 8,
        seat_allocation_id: "seat_s6_a",
        seat_epoch: 6,
        now_secs: NOW,
        seat_grant_header: None,
    })?;
    let (st_cmd, _, _) = h.send(create_req).await?;
    assert_eq!(st_cmd, StatusCode::FORBIDDEN);
    assert_eq!(h.commands.count(), 0);

    // 7. Rollback disables F1, closes all active sibling sessions, preserves links, and recovers cleanly.
    h.state.set_f1_delegated_read_enabled(false);
    assert_eq!(h.state.active_sibling_session_count(), 0);
    let (st_rb, _, raw_rb) = h.send(h.form_preview_req_a(preview_p9(None))?).await?;
    assert_eq!(st_rb, StatusCode::SERVICE_UNAVAILABLE);
    assert_no_invoice_leak(&raw_rb);

    h.state.set_f1_delegated_read_enabled(true);
    let (st_rec, b_rec, _) = h.send(h.form_preview_req_a(preview_p9(None))?).await?;
    assert_eq!(st_rec, StatusCode::OK);
    assert_eq!(b_rec["data"]["number"], "184");
    assert_eq!(h.commands.count(), 0);

    Ok(())
}

#[tokio::test]
async fn delivery_reverify_blocks_inflight_after_session_close_regrant_and_webhook_reissue()
-> Result<(), Error> {
    let user_a = ActorId::parse(USER_A)?;

    // Variant A1: F1 disabled & re-enabled while R1 is in flight -> closed session S1 must NOT deliver 200.
    {
        let h = TestHarness::new().await?;
        let (st, _, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, |s| {
            s.set_f1_delegated_read_enabled(false);
            s.set_f1_delegated_read_enabled(true);
        })
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        assert_eq!(h.commands.count(), 0);
    }

    // Variant A2: Grant revoked & re-issued with bumped role_epoch/app_grant_epoch/rev_epoch
    // while c4=4, p7=7, m=3, ae=7, seat_epoch=6 stay unchanged -> R1 must fail with 403.
    {
        let h = TestHarness::new().await?;
        let user_a_clone = user_a.clone();
        let (st, _, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, move |s| {
            s.revoke_delegated_read_grant(ACCOUNT_A, COMPANY_A, &user_a_clone, ROLE);
            s.upsert_delegated_read_grant_with_meta(
                DelegatedReadGrant {
                    account_id: ACCOUNT_A.into(),
                    company_id: COMPANY_A.into(),
                    actor_id: user_a_clone,
                    active_role_id: ROLE.into(),
                    mapping_version: 3,
                    assignment_epoch: 7,
                    seat_allocation_id: "seat_s6_a".into(),
                    seat_epoch: 6,
                    sibling_policy_epoch: 4,
                    expires_at_secs: LIMIT_T,
                    revoked: false,
                },
                GrantVersionMeta {
                    installed_app_id: INSTALL_A.into(),
                    external_actor_user_id: Some(USER_EXT_A.into()),
                    role_epoch: 2,
                    app_grant_epoch: 2,
                    rev_epoch: 2,
                    aifina_policy_epoch: Some(7),
                },
            );
        })
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        assert_eq!(h.commands.count(), 0);
    }

    // Variant B: Signed role_revoked webhook arrives mid-flight AND new grant (role_epoch=2) is issued
    // with unchanged c4=4, p7=7, m=3, ae=7, seat_epoch=6 -> R1 must fail with 403.
    {
        let h = TestHarness::new().await?;
        h.queries.arm_pause();
        let app = h.app.clone();
        let req = h.grid_window_req_a(4, 7, NOW)?;
        let handle = tokio::spawn(async move {
            let resp = app
                .oneshot(req)
                .await
                .map_err(|e| format!("oneshot: {e}"))?;
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .map_err(|e| format!("body: {e}"))?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Ok::<_, String>((status, text))
        });
        h.queries.entered.notified().await;

        let event_id = "01963a80-7c10-7000-8000-00000000e361";
        let ev = json!({
            "event_id": event_id,
            "event_type": SESSION_REVOKED_EVENT_TYPE,
            "schema_version": SESSION_REVOKED_SCHEMA_VERSION,
            "account_id": ACCOUNT_A,
            "actor_user_id": USER_EXT_A,
            "app_slug": "aifina",
            "installed_app_id": INSTALL_A,
            "reason_code": "role_revoked",
            "min_valid_app_seat_epoch": 6,
            "min_valid_role_epoch": 2,
            "rev_epoch": 2,
            "policy_epoch": 4,
            "occurred_at": "2026-12-26T12:00:00Z",
            "company_id": COMPANY_A,
            "active_role_id": ROLE
        });
        let (st_wh, r_wh) = h.post_revocation_webhook(event_id, ev).await?;
        assert_eq!(st_wh, StatusCode::OK);
        assert_eq!(r_wh["status"], "applied");
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );

        h.state.upsert_delegated_read_grant_with_meta(
            DelegatedReadGrant {
                account_id: ACCOUNT_A.into(),
                company_id: COMPANY_A.into(),
                actor_id: user_a.clone(),
                active_role_id: ROLE.into(),
                mapping_version: 3,
                assignment_epoch: 7,
                seat_allocation_id: "seat_s6_a".into(),
                seat_epoch: 6,
                sibling_policy_epoch: 4,
                expires_at_secs: LIMIT_T,
                revoked: false,
            },
            GrantVersionMeta {
                installed_app_id: INSTALL_A.into(),
                external_actor_user_id: Some(USER_EXT_A.into()),
                role_epoch: 2,
                app_grant_epoch: 2,
                rev_epoch: 2,
                aifina_policy_epoch: Some(7),
            },
        );

        h.queries.release.notify_one();
        let (st, raw) = handle.await??;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(h.commands.count(), 0);
    }

    Ok(())
}

#[tokio::test]
async fn revocation_webhook_immediately_closes_active_sessions_and_preserves_neighbor_and_newer_grant()
-> Result<(), Error> {
    let h = TestHarness::new().await?;
    let user_a = ActorId::parse(USER_A)?;
    let user_b = ActorId::parse(USER_B)?;

    // Open active sessions for Account A and Account B (no uncertainty flag set).
    let (st_a, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
    assert_eq!(st_a, StatusCode::OK);
    let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
    assert_eq!(st_b, StatusCode::OK);
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
        1
    );
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_B, COMPANY_B, &user_b),
        1
    );

    // Signed revocation webhook (applied) immediately closes Account A's active session while preserving Account B.
    let event_id = "01963a80-7c10-7000-8000-00000000e362";
    let ev = json!({
        "event_id": event_id,
        "event_type": SESSION_REVOKED_EVENT_TYPE,
        "schema_version": SESSION_REVOKED_SCHEMA_VERSION,
        "account_id": ACCOUNT_A,
        "actor_user_id": USER_EXT_A,
        "app_slug": "aifina",
        "installed_app_id": INSTALL_A,
        "reason_code": "role_revoked",
        "min_valid_app_seat_epoch": 6,
        "min_valid_role_epoch": 2,
        "rev_epoch": 2,
        "policy_epoch": 4,
        "occurred_at": "2026-12-26T12:00:00Z",
        "company_id": COMPANY_A,
        "active_role_id": ROLE
    });
    let (st_wh, r_wh) = h.post_revocation_webhook(event_id, ev.clone()).await?;
    assert_eq!(st_wh, StatusCode::OK);
    assert_eq!(r_wh["status"], "applied");
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
        0
    );
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_B, COMPANY_B, &user_b),
        1
    );

    // Issue newer grant (role_epoch=2) and open a new session for Account A.
    h.state.upsert_delegated_read_grant_with_meta(
        DelegatedReadGrant {
            account_id: ACCOUNT_A.into(),
            company_id: COMPANY_A.into(),
            actor_id: user_a.clone(),
            active_role_id: ROLE.into(),
            mapping_version: 3,
            assignment_epoch: 7,
            seat_allocation_id: "seat_s6_a".into(),
            seat_epoch: 6,
            sibling_policy_epoch: 4,
            expires_at_secs: LIMIT_T + 900,
            revoked: false,
        },
        GrantVersionMeta {
            installed_app_id: INSTALL_A.into(),
            external_actor_user_id: Some(USER_EXT_A.into()),
            role_epoch: 2,
            app_grant_epoch: 2,
            rev_epoch: 2,
            aifina_policy_epoch: Some(7),
        },
    );
    let (st_new, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
    assert_eq!(st_new, StatusCode::OK);
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
        1
    );

    // Late revocation webhook returns superseded_by_newer_grant and keeps the newer session open.
    let late_id = "01963a80-7c10-7000-8000-00000000e363";
    let mut late_ev = ev;
    late_ev["event_id"] = json!(late_id);
    let (st_late, r_late) = h.post_revocation_webhook(late_id, late_ev).await?;
    assert_eq!(st_late, StatusCode::OK);
    assert_eq!(r_late["status"], "superseded_by_newer_grant");
    assert_eq!(
        h.state
            .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
        1
    );
    assert_eq!(h.commands.count(), 0);

    Ok(())
}

#[tokio::test]
async fn delivery_reverify_checks_direction_scope_and_admit_closes_sessions_on_resolve_error()
-> Result<(), Error> {
    let user_a = ActorId::parse(USER_A)?;

    // 1. In-flight direction_scope narrowing / removal fails closed with 403 and closes session.
    {
        let h = TestHarness::new().await?;
        h.state.authz.with_lock(|st| {
            st.direction_scopes.insert(
                (ORG_A.into(), USER_A.into()),
                vec!["dir_00000000000000000000000006".into()],
            );
            Ok(())
        })?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);

        let (st, _, raw) = run_inflight_and_mutate(&h, h.grid_window_req_a(4, 7, NOW)?, |s| {
            let _ = s.authz.with_lock(|st| {
                st.direction_scopes.remove(&(ORG_A.into(), USER_A.into()));
                Ok(())
            });
        })
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_no_invoice_leak(&raw);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        assert_eq!(h.commands.count(), 0);
    }

    // 2. When resolve fails in admit() (unmapped external subject), existing F1 session is closed while Account B stays open.
    {
        let h = TestHarness::new().await?;
        let user_b = ActorId::parse(USER_B)?;
        let (st_ok, _, _) = h.send(h.grid_window_req_a(4, 7, NOW)?).await?;
        assert_eq!(st_ok, StatusCode::OK);
        let (st_b, _, _) = h.send(h.grid_window_req_b(NOW)?).await?;
        assert_eq!(st_b, StatusCode::OK);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            1
        );
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_B, COMPANY_B, &user_b),
            1
        );

        let body_bytes = serde_json::to_vec(&json!({
            "dealUuid": DEAL_UUID,
            "offset": 0,
            "limit": 20
        }))?;
        let unmapped_req = h.build_f1_request(F1ReqParams {
            method: Method::POST,
            path: GRID_WINDOW_PATH,
            operation: "invoice.grid_window",
            body_bytes,
            account_id: ACCOUNT_A,
            company_id: COMPANY_A,
            user_ext_id: "01963a80-7c10-7000-8000-000000000999",
            c4: 4,
            p7: 7,
            mapping_version: 3,
            assignment_epoch: 7,
            seat_allocation_id: "seat_s6_a",
            seat_epoch: 6,
            now_secs: NOW,
            seat_grant_header: None,
        })?;
        let (st_err, _, raw_err) = h.send(unmapped_req).await?;
        assert!(
            matches!(
                st_err,
                StatusCode::FORBIDDEN | StatusCode::SERVICE_UNAVAILABLE
            ),
            "expected fail-closed status on resolve error, got {st_err}"
        );
        assert_no_invoice_leak(&raw_err);
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_A, COMPANY_A, &user_a),
            0
        );
        assert_eq!(
            h.state
                .active_sibling_session_count_for(ACCOUNT_B, COMPANY_B, &user_b),
            1
        );
        assert_eq!(h.commands.count(), 0);
    }

    Ok(())
}

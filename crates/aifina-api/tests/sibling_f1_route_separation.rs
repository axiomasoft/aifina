//! Regression tests for F1 delegated-read vs command separation (`C16c`, `Z260`).
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{ApiState, DelegatedReadGrant, build_canonical_openapi_jcs, build_router};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, Placement, body_sha256_hex};
use aifina_core::{
    ActorId, CommandReceiptId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request},
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

type Error = Box<dyn std::error::Error>;

const NOW: i64 = 1_800_000_000;
const ORG: &str = "org_01J00000000000000000000001";
const USER: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_00000000000000000000000006";
const DEAL_UUID: &str = "01963a80-7c10-7000-8000-0000000000da";
const DEAL_PATH: &str = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";
const GRID_WINDOW_PATH: &str = "/api/v1/seams/sibling/invoice/grid-window";
const FORM_PREVIEW_PATH: &str = "/api/v1/seams/sibling/invoice/form-preview";

#[derive(Default)]
struct CountingCommandBus {
    dispatches: AtomicUsize,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.dispatches.fetch_add(1, Ordering::SeqCst);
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

#[derive(Default)]
struct ObservedQueries {
    views: Mutex<Vec<(String, String, u64)>>,
}

impl ObservedQueries {
    fn count(&self) -> usize {
        self.views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn last(&self) -> Option<(String, String, u64)> {
        self.views
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
    }
}

impl SemanticQuery for ObservedQueries {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            self.views
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((
                    req.view_key.clone(),
                    ctx.org_id.as_str().to_owned(),
                    ctx.policy_epoch,
                ));
            let data = match req.view_key.as_str() {
                "sibling.invoice.grid_window" => json!({
                    "dealUuid": DEAL_UUID,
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
                    "version": "v1",
                    "snapshot": "r12",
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

struct Fixture {
    state: Arc<ApiState>,
    app: Router,
    host: Arc<SqliteLifecycleHost>,
    queries: Arc<ObservedQueries>,
    commands: Arc<CountingCommandBus>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Result<Self, Error> {
        let mut state = ApiState::new(Default::default(), Default::default());
        let (dir, host) = sibling_host::configure(&mut state).await?;
        let placements: Vec<Placement> =
            serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
        state
            .configure_sibling_sqlite(host.clone(), placements)
            .await?;
        state.set_clock_override_epoch_secs(Some(NOW));
        let org = OrgId::parse(ORG)?;
        state.set_policy_epoch(&org, 7);
        state.sibling_verifying_keys.insert(
            "f1-k1".into(),
            SigningKey::from_bytes(&[7; 32]).verifying_key(),
        );
        state.authz.with_lock(|s| {
            s.direction_scopes
                .insert((ORG.into(), USER.into()), vec![DIR.into()]);
            Ok(())
        })?;
        // Seed primary document tables so legacy POST create can be verified on the same host.
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            &include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
                .replace("{org}", ORG),
        )?;
        tx.commit()?;

        let queries = Arc::new(ObservedQueries::default());
        let commands = Arc::new(CountingCommandBus::default());
        state.semantic_query = queries.clone();
        state.command_bus = commands.clone();

        let account_id = "01963a80-7c10-7000-8000-112233445566";
        let company_id = "01963a80-7c10-7000-8000-aabbccddeeff";
        state.set_sibling_policy_epoch(account_id, company_id, 4);
        state.upsert_delegated_read_grant(DelegatedReadGrant {
            account_id: account_id.to_owned(),
            company_id: company_id.to_owned(),
            actor_id: ActorId::parse(USER)?,
            active_role_id: "role_chief_accountant".to_owned(),
            mapping_version: 3,
            assignment_epoch: 7,
            seat_allocation_id: "seat_s6".to_owned(),
            seat_epoch: 6,
            sibling_policy_epoch: 4,
            expires_at_secs: NOW + 900,
            revoked: false,
        });

        let state = Arc::new(state);
        Ok(Self {
            app: build_router(state.clone()),
            state,
            host,
            queries,
            commands,
            _dir: dir,
        })
    }

    async fn jti_count(&self) -> Result<i64, Error> {
        let tx = self.host.begin_immediate_write().await?;
        let n: i64 = tx
            .conn()?
            .query_row("SELECT COUNT(*) FROM auth_jti_seen", [], |r| r.get(0))?;
        tx.commit()?;
        Ok(n)
    }

    async fn doc_and_receipt_counts(&self) -> Result<(i64, i64, i64), Error> {
        let tx = self.host.begin_immediate_write().await?;
        let counts: (i64, i64, i64) = tx.conn()?.query_row(
            "SELECT (SELECT COUNT(*) FROM doc_primary_header), \
                    (SELECT COUNT(*) FROM ext_identity_link WHERE entity_kind='deal_document'), \
                    (SELECT COUNT(*) FROM cmd_receipt)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        tx.commit()?;
        Ok(counts)
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        token: &str,
        body: Vec<u8>,
        extra_headers: &[(&str, &str)],
    ) -> Result<(u16, Value), Error> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("X-Axioma-Sibling-Token", token);
        if !body.is_empty() {
            builder = builder.header("Content-Type", "application/json");
        }
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let resp = self
            .app
            .clone()
            .oneshot(builder.body(Body::from(body))?)
            .await?;
        let status = resp.status().as_u16();
        let bytes = to_bytes(resp.into_body(), 65_536).await?;
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }
}

fn f1_token(
    jti: &str,
    method: &str,
    operation: &str,
    target: &str,
    raw_body: &[u8],
    role: &str,
) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["active_role_id"] = json!(role);
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    c["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": method,
        "operation": operation,
        "target": target,
        "body_sha256": body_sha256_hex(raw_body),
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_s6",
        "seat_epoch": 6
    });
    sign("f1-k1", 7, &c)
}

fn legacy_token(jti: &str) -> Result<String, Error> {
    let mut c = claims(jti, NOW);
    c["active_role_id"] = json!("role_chief_accountant");
    c["sibling_policy_epoch"] = json!(4);
    c["aifina_policy_epoch"] = json!(7);
    sign("f1-k1", 7, &c)
}

#[tokio::test]
async fn z260_f1_read_command_separation_legacy_parity_and_rollback() -> Result<(), Error> {
    let f = Fixture::new().await?;
    f.state.set_f1_delegated_read_enabled(true);

    let grid_body = canonicalize_jcs_bytes(&json!({
        "dealUuid": DEAL_UUID,
        "snapshot": "r12",
        "limit": 50
    }))?;
    let preview_body = canonicalize_jcs_bytes(&json!({
        "dealUuid": DEAL_UUID,
        "invoiceId": "doc_01J0000000000000000000184",
        "snapshot": "r12"
    }))?;

    // 1. Two allowed F1 read-only POST operations succeed via SemanticQuery with 0 CommandBus calls.
    let (status, grid_resp) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &f1_token(
                "z260-grid-1",
                "POST",
                "invoice.grid_window",
                GRID_WINDOW_PATH,
                &grid_body,
                "role_chief_accountant",
            )?,
            grid_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(status, 200, "{grid_resp}");
    assert_eq!(grid_resp["data"]["rows"][0]["balance"]["minor"], "250000");
    assert_eq!(
        f.queries.last(),
        Some(("sibling.invoice.grid_window".to_owned(), ORG.to_owned(), 7))
    );

    let (status, preview_resp) = f
        .send(
            Method::POST,
            FORM_PREVIEW_PATH,
            &f1_token(
                "z260-preview-1",
                "POST",
                "invoice.form_preview",
                FORM_PREVIEW_PATH,
                &preview_body,
                "role_chief_accountant",
            )?,
            preview_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(status, 200, "{preview_resp}");
    assert_eq!(preview_resp["data"]["number"], "184");
    assert_eq!(
        f.queries.last(),
        Some(("sibling.invoice.form_preview".to_owned(), ORG.to_owned(), 7))
    );
    assert_eq!(f.queries.count(), 2);
    assert_eq!(f.commands.dispatches.load(Ordering::SeqCst), 0);
    assert_eq!(f.doc_and_receipt_counts().await?, (0, 0, 0));
    assert_eq!(f.jti_count().await?, 2);

    // 2. Existing POST create path with F1 token is denied before JTI claim and CommandBus.
    let create_form: Value = serde_json::from_str(include_str!(
        "../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let create_body = canonicalize_jcs_bytes(&create_form)?;
    let (status, err) = f
        .send(
            Method::POST,
            DEAL_PATH,
            &f1_token(
                "z260-f1-create-denied",
                "POST",
                "deals.invoices.list",
                DEAL_PATH,
                &create_body,
                "role_chief_accountant",
            )?,
            create_body.clone(),
            &[("Idempotency-Key", "f1-create-must-not-run")],
        )
        .await?;
    assert_eq!(status, 403, "{err}");
    assert_eq!(err["code"], "axioma.auth.permission_denied");
    assert_eq!(f.commands.dispatches.load(Ordering::SeqCst), 0);
    assert_eq!(f.doc_and_receipt_counts().await?, (0, 0, 0));
    assert_eq!(f.jti_count().await?, 2);

    // 3. No bypass via general sibling POST, MCP, sagas, or general GET/HEAD with F1 token.
    let manual_body = canonicalize_jcs_bytes(&json!({"memo": "blocked"}))?;
    let mcp_body = canonicalize_jcs_bytes(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    }))?;
    let saga_body = canonicalize_jcs_bytes(&json!({
        "run_id": "r1",
        "scenario_id": "s1",
        "steps": ["a"],
        "step_id": "a",
        "payload": {"dealUuid": DEAL_UUID}
    }))?;
    type DeniedCase<'a> = (Method, &'a str, &'a str, Vec<u8>, Vec<(&'a str, &'a str)>);
    let denied_routes: Vec<DeniedCase<'_>> = vec![
        (
            Method::POST,
            "/api/v1/ledger/manual-operations",
            "invoice.grid_window",
            manual_body.clone(),
            vec![("Idempotency-Key", "k-manual")],
        ),
        (
            Method::POST,
            "/api/v1/analytics/grid-window",
            "invoice.grid_window",
            grid_body.clone(),
            vec![],
        ),
        (
            Method::POST,
            "/api/v1/ui/form-preview",
            "invoice.form_preview",
            preview_body.clone(),
            vec![],
        ),
        (
            Method::POST,
            "/mcp/v1",
            "deals.invoices.list",
            mcp_body.clone(),
            vec![("Accept", "application/json, text/event-stream")],
        ),
        (
            Method::POST,
            "/api/v1/ai/mcp",
            "deals.invoices.list",
            mcp_body,
            vec![("Accept", "application/json, text/event-stream")],
        ),
        (
            Method::POST,
            "/api/v1/seams/sibling/sagas/step",
            "deals.invoices.list",
            saga_body.clone(),
            vec![("Idempotency-Key", "k-saga-step")],
        ),
        (
            Method::POST,
            "/api/v1/seams/sibling/sagas/compensate",
            "deals.invoices.list",
            saga_body,
            vec![("Idempotency-Key", "k-saga-comp")],
        ),
        (
            Method::GET,
            "/api/v1/org/current",
            "deals.invoices.list",
            Vec::new(),
            vec![],
        ),
        (
            Method::HEAD,
            "/api/v1/org/current",
            "deals.invoices.list",
            Vec::new(),
            vec![],
        ),
    ];
    for (idx, (method, path, op, body, headers)) in denied_routes.into_iter().enumerate() {
        let tok = f1_token(
            &format!("z260-bypass-{idx}"),
            method.as_str(),
            op,
            path,
            &body,
            "role_chief_accountant",
        )?;
        let (st, resp) = f.send(method, path, &tok, body, &headers).await?;
        assert_eq!(st, 403, "route {path} must be denied for F1: {resp}");
    }
    // Non-empty body on F1 GET is also denied before JTI claim.
    let (st, _) = f
        .send(
            Method::GET,
            DEAL_PATH,
            &f1_token(
                "z260-get-with-body",
                "GET",
                "deals.invoices.list",
                DEAL_PATH,
                b"{}",
                "role_chief_accountant",
            )?,
            b"{}".to_vec(),
            &[],
        )
        .await?;
    assert_eq!(st, 403);

    // Body tamper (body_sha256 mismatch) is denied before JTI claim and handler.
    let tampered = canonicalize_jcs_bytes(&json!({"dealUuid": DEAL_UUID, "limit": 10}))?;
    let (st, _) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &f1_token(
                "z260-tampered-body",
                "POST",
                "invoice.grid_window",
                GRID_WINDOW_PATH,
                &grid_body,
                "role_chief_accountant",
            )?,
            tampered,
            &[],
        )
        .await?;
    assert_eq!(st, 403);
    assert_eq!(f.jti_count().await?, 2);
    assert_eq!(f.queries.count(), 2);
    assert_eq!(f.commands.dispatches.load(Ordering::SeqCst), 0);

    // 4. Command/edit payload injection and limit overflow are blocked before handler (0 SemanticQuery, 0 CommandBus).
    let malicious_bodies = [
        (
            FORM_PREVIEW_PATH,
            "invoice.form_preview",
            json!({"dealUuid": DEAL_UUID, "edit": {"totalGross": "1"}}),
            403u16,
        ),
        (
            FORM_PREVIEW_PATH,
            "invoice.form_preview",
            json!({"dealUuid": DEAL_UUID, "command": "ledger.post"}),
            403u16,
        ),
        (
            FORM_PREVIEW_PATH,
            "invoice.form_preview",
            json!({"dealUuid": DEAL_UUID, "formSessionId": "sess_1"}),
            403u16,
        ),
        (
            FORM_PREVIEW_PATH,
            "invoice.form_preview",
            json!({"dealUuid": DEAL_UUID, "schemaId": "ledger.manual_memo"}),
            403u16,
        ),
        (
            GRID_WINDOW_PATH,
            "invoice.grid_window",
            json!({"dealUuid": DEAL_UUID, "limit": 51}),
            422u16,
        ),
        (
            GRID_WINDOW_PATH,
            "invoice.grid_window",
            json!({"dealUuid": DEAL_UUID, "limit": 0}),
            422u16,
        ),
    ];
    for (idx, (path, op, val, expected_status)) in malicious_bodies.into_iter().enumerate() {
        let raw = canonicalize_jcs_bytes(&val)?;
        let tok = f1_token(
            &format!("z260-malicious-{idx}"),
            "POST",
            op,
            path,
            &raw,
            "role_chief_accountant",
        )?;
        let (st, resp) = f.send(Method::POST, path, &tok, raw, &[]).await?;
        assert_eq!(st, expected_status, "case {idx}: {resp}");
    }
    assert_eq!(f.queries.count(), 2);
    assert_eq!(f.commands.dispatches.load(Ordering::SeqCst), 0);

    // 5. Role without C14 grant / doc.primary.read is denied on F1 POST read before handler.
    let (st, _) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &f1_token(
                "z260-no-read-role",
                "POST",
                "invoice.grid_window",
                GRID_WINDOW_PATH,
                &grid_body,
                "role_viewer_no_docs",
            )?,
            grid_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(st, 403);
    assert_eq!(f.queries.count(), 2);

    // 6. Compatible legacy profile: general GET/HEAD preserved, F1-only POST seams denied, legacy POST create works.
    let (st, _) = f
        .send(
            Method::GET,
            "/api/v1/org/current",
            &legacy_token("legacy-get-current")?,
            Vec::new(),
            &[],
        )
        .await?;
    assert_eq!(st, 200);
    let (st, _) = f
        .send(
            Method::HEAD,
            "/api/v1/org/current",
            &legacy_token("legacy-head-current")?,
            Vec::new(),
            &[],
        )
        .await?;
    assert_eq!(st, 200);
    let (st, _) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &legacy_token("legacy-blocked-grid")?,
            grid_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(st, 403);
    let (st, _) = f
        .send(
            Method::POST,
            FORM_PREVIEW_PATH,
            &legacy_token("legacy-blocked-preview")?,
            preview_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(st, 403);

    let (st, created) = f
        .send(
            Method::POST,
            DEAL_PATH,
            &legacy_token("legacy-create-ok")?,
            create_body.clone(),
            &[("Idempotency-Key", "legacy-create-key-1")],
        )
        .await?;
    assert_eq!(st, 201, "{created}");
    assert_eq!(f.doc_and_receipt_counts().await?, (1, 1, 1));

    // 7. Rollback (disable F1): F1 read seams fail closed 503; legacy read & links preserved; re-enable restores window.
    f.state.set_f1_delegated_read_enabled(false);
    let queries_before_rollback = f.queries.count();
    let (st, err) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &f1_token(
                "z260-rollback-grid",
                "POST",
                "invoice.grid_window",
                GRID_WINDOW_PATH,
                &grid_body,
                "role_chief_accountant",
            )?,
            grid_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(st, 503, "{err}");
    let (st, err) = f
        .send(
            Method::POST,
            FORM_PREVIEW_PATH,
            &f1_token(
                "z260-rollback-preview",
                "POST",
                "invoice.form_preview",
                FORM_PREVIEW_PATH,
                &preview_body,
                "role_chief_accountant",
            )?,
            preview_body.clone(),
            &[],
        )
        .await?;
    assert_eq!(st, 503, "{err}");
    assert_eq!(f.queries.count(), queries_before_rollback);

    // Legacy read continues working during rollback and sees preserved deal-document link.
    let (st, list_resp) = f
        .send(
            Method::GET,
            DEAL_PATH,
            &legacy_token("legacy-list-during-rollback")?,
            Vec::new(),
            &[],
        )
        .await?;
    assert_eq!(st, 200, "{list_resp}");
    assert_eq!(
        list_resp["data"]["invoices"].as_array().map(Vec::len),
        Some(1)
    );

    // Re-enable F1 and reload window with a fresh confirmation.
    f.state.set_f1_delegated_read_enabled(true);
    let (st, reloaded) = f
        .send(
            Method::POST,
            GRID_WINDOW_PATH,
            &f1_token(
                "z260-recovered-grid",
                "POST",
                "invoice.grid_window",
                GRID_WINDOW_PATH,
                &grid_body,
                "role_chief_accountant",
            )?,
            grid_body,
            &[],
        )
        .await?;
    assert_eq!(st, 200, "{reloaded}");
    assert_eq!(reloaded["data"]["snapshot"], "r12");
    assert_eq!(f.commands.dispatches.load(Ordering::SeqCst), 0);
    assert_eq!(f.doc_and_receipt_counts().await?, (1, 1, 1));

    // 8. OpenAPI contract exposes both F1 read-only POST seams under siblingToken security.
    let spec: Value = serde_json::from_str(&build_canonical_openapi_jcs())?;
    for path in [GRID_WINDOW_PATH, FORM_PREVIEW_PATH] {
        assert_eq!(
            spec["paths"][path]["post"]["security"],
            json!([{"siblingToken": []}]),
            "OpenAPI security mismatch for {path}"
        );
    }
    Ok(())
}

//! Authenticated semantic turnover report over the canonical response pipeline.
use crate::{middleware::PipelineRequestContext, router::ApiState, wire::jcs_problem_response};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use aifina_store_pg::adapters::journal::analytics::VIEW;
use aifina_studio::adapters::{DraftState, WindowSession};
use axum::{
    extract::{Extension, State},
    http::HeaderMap,
    response::Response,
};
use std::sync::Arc;

#[utoipa::path(post,path="/api/v1/analytics/query", operation_id="analytics_query",tag="analytics",
    params(("X-Axioma-Write-Lsn"=Option<String>,Header,description="Minimum replay position")),
    request_body(content=Object,description="QueryRequest for analytics.turnover with period, bookCode and currency filters"),
    responses((status=200,description="Canonical grouped turnovers"),(status=403,description="Incomplete ledger scope")))]
pub(crate) async fn query(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let request = (|| {
        let mut q: QueryRequest =
            serde_json::from_value(c.parsed_body.clone()).map_err(|e| e.to_string())?;
        if q.view_key != VIEW {
            return Err("expected analytics.turnover".to_owned());
        }
        if let Some(lsn) = headers.get("X-Axioma-Write-Lsn") {
            let raw = lsn.to_str().map_err(|e| e.to_string())?;
            if !q.filters.is_object() {
                return Err("expected filters object".into());
            }
            q.filters["minWalLsn"] = raw.into();
        }
        if let Some(v) = q.filters.get("minWalLsn")
            && v.as_str()
                .and_then(aifina_store_pg::placement_router::parse_valid_pg_lsn)
                .is_none()
        {
            return Err("invalid minimum WAL LSN".into());
        }
        Ok(q)
    })();
    match request {
        Ok(q) => super::personas::execute_query(s, c, q).await,
        Err(e) => jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", e).with_status(400),
        ),
    }
}

type SessionOwner = (
    aifina_core::TenantId,
    aifina_core::OrgId,
    aifina_core::ActorId,
    aifina_core::SessionId,
);

pub(crate) type GridSessions = OwnerSessions<WindowSession>;

/// Per-router form session registry supporting both legacy owner-scoped drafts
/// and isolated `(tenant, org, actor, session, documentId, instanceId)` instances.
#[derive(Default)]
pub(crate) struct FormSessions {
    legacy: OwnerSessions<DraftState>,
    scoped: std::sync::Mutex<ScopedFormRegistry>,
}

type ScopedInstanceKey = (SessionOwner, String, String);

#[derive(Default)]
struct ScopedFormRegistry {
    instances: std::collections::BTreeMap<ScopedInstanceKey, ScopedDocumentForm>,
    doc_owners: std::collections::BTreeMap<String, (aifina_core::TenantId, aifina_core::OrgId)>,
    row_owners:
        std::collections::BTreeMap<(aifina_core::TenantId, aifina_core::OrgId, String), String>,
}

struct ScopedDocumentForm {
    schema_id: String,
    currency: aifina_core::CurrencyCode,
    sequence: u64,
    latest_op: Option<aifina_core::PrefixedUlid>,
    rows: std::collections::BTreeMap<String, i64>,
}

impl ScopedDocumentForm {
    fn snapshot(
        &self,
        document_id: &str,
        instance_id: &str,
    ) -> Result<serde_json::Value, ProblemDetails> {
        let mut total: i64 = 0;
        let mut rows = serde_json::Map::new();
        for (row_id, minor) in &self.rows {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
            rows.insert(
                row_id.clone(),
                serde_json::json!({
                    "minor": minor.to_string(),
                    "currency": self.currency.as_str(),
                }),
            );
        }
        Ok(serde_json::json!({
            "documentId": document_id,
            "instanceId": instance_id,
            "schemaId": self.schema_id,
            "sequence": self.sequence,
            "currency": self.currency.as_str(),
            "rows": rows,
            "total": {
                "minor": total.to_string(),
                "currency": self.currency.as_str(),
            },
        }))
    }
}

impl FormSessions {
    fn handle(
        &self,
        ctx: &aifina_core::TenantCtx,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, ProblemDetails> {
        let has_doc = body.get("documentId").is_some();
        let has_inst = body.get("instanceId").is_some();
        if !has_doc && !has_inst {
            // Preserve the legacy owner-scoped DraftState adapter unchanged.
            let receipt = self.legacy.session(ctx)?.edit(body)?;
            return serde_json::to_value(receipt).map_err(|e| {
                ProblemDetails::from_code("aifina.studio.invalid_session", e.to_string())
                    .with_status(500)
            });
        }
        let invalid = |msg: &str| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
        };
        let document_id = body
            .get("documentId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty documentId"))?
            .to_owned();
        let instance_id = body
            .get("instanceId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty instanceId"))?
            .to_owned();
        let owner: SessionOwner = (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            ctx.actor_id.clone(),
            ctx.session_id.clone(),
        );
        let key = (owner, document_id.clone(), instance_id.clone());
        let mut reg = self.scoped.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "form lock poisoned")
                .with_status(500)
        })?;
        // Enforce tenant/org ownership of the document before reading or mutating any state.
        if let Some((owner_tenant, owner_org)) = reg.doc_owners.get(&document_id)
            && (owner_tenant != &ctx.tenant_id || owner_org != &ctx.org_id)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "document belongs to another organization or tenant",
            )
            .with_status(403));
        }
        if body.get("kind").and_then(serde_json::Value::as_str) == Some("ReadInstance") {
            let form = reg.instances.get(&key).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.studio.instance_not_found",
                    "form instance not found",
                )
                .with_status(404)
            })?;
            return form.snapshot(&document_id, &instance_id);
        }
        let schema_id = body
            .get("schemaId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("docs.goods_receipt")
            .to_owned();
        let row_id_str = body
            .get("rowId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("missing or empty rowId"))?
            .to_owned();
        let row_id =
            aifina_core::PrefixedUlid::parse(&row_id_str).map_err(|e| invalid(&e.to_string()))?;
        let op_str = body
            .get("clientOpId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("missing operation"))?;
        let op = aifina_core::PrefixedUlid::parse(op_str).map_err(|e| invalid(&e.to_string()))?;
        let field = body
            .get("field")
            .and_then(serde_json::Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            .ok_or_else(|| invalid("invalid field binding"))?;
        let money: aifina_core::Money = serde_json::from_value(
            body.get("value")
                .cloned()
                .ok_or_else(|| invalid("missing money value"))?,
        )
        .map_err(|e| invalid(&e.to_string()))?;
        // Verify row ownership BEFORE calculation or advancing sequence/latest_op.
        let row_owner_key = (
            ctx.tenant_id.clone(),
            ctx.org_id.clone(),
            row_id.to_string(),
        );
        if let Some(owning_doc) = reg.row_owners.get(&row_owner_key)
            && owning_doc != &document_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.foreign_row_key",
                "row key belongs to another document",
            )
            .with_status(422)
            .with_hint(
                "Reload the target document instance from its latest revision and retry with a row owned by this document.",
            ));
        }
        if let Some(existing) = reg.instances.get(&key) {
            if existing.schema_id != schema_id {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.schema_mismatch",
                    "instance schema mismatch",
                )
                .with_status(422));
            }
            if existing.currency != money.currency {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.currency_mismatch",
                    "instance currency mismatch",
                )
                .with_status(422));
            }
            if existing
                .latest_op
                .as_ref()
                .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "operation already superseded",
                )
                .with_status(409));
            }
        } else if reg.instances.len() >= 1024 {
            return Err(ProblemDetails::from_code(
                "aifina.studio.grid_busy",
                "too many active form instances",
            )
            .with_status(503));
        }
        // Compute updated total before mutating state so overflow leaves the instance untouched.
        let mut next_rows = reg
            .instances
            .get(&key)
            .map(|f| f.rows.clone())
            .unwrap_or_default();
        next_rows.insert(row_id.to_string(), money.minor);
        let mut total: i64 = 0;
        for minor in next_rows.values() {
            total = total.checked_add(*minor).ok_or_else(|| {
                ProblemDetails::from_code("aifina.studio.invalid_edit", "document total overflow")
                    .with_status(422)
            })?;
        }
        reg.doc_owners
            .entry(document_id.clone())
            .or_insert_with(|| (ctx.tenant_id.clone(), ctx.org_id.clone()));
        reg.row_owners.insert(row_owner_key, document_id.clone());
        let form = reg
            .instances
            .entry(key)
            .or_insert_with(|| ScopedDocumentForm {
                schema_id: schema_id.clone(),
                currency: money.currency,
                sequence: 0,
                latest_op: None,
                rows: std::collections::BTreeMap::new(),
            });
        form.rows = next_rows;
        form.sequence += 1;
        form.latest_op = Some(op.clone());
        Ok(serde_json::json!({
            "ackClientOpId": op.to_string(),
            "documentId": document_id,
            "instanceId": instance_id,
            "schemaId": form.schema_id,
            "sequence": form.sequence,
            "cascadeGen": form.sequence,
            "patch": [{
                "op": "replace",
                "path": format!("/rows/{row_id}/{field}"),
                "value": {
                    "minor": money.minor.to_string(),
                    "currency": money.currency.as_str(),
                },
            }],
            "total": {
                "minor": total.to_string(),
                "currency": money.currency.as_str(),
            },
        }))
    }
}

/// Per-router LRU. Never evict an owner while a request holds its session.
#[derive(Default)]
pub(crate) struct OwnerSessions<T>(
    std::sync::Mutex<std::collections::VecDeque<(SessionOwner, Arc<T>)>>,
);

impl<T: Default> OwnerSessions<T> {
    fn session(&self, c: &aifina_core::TenantCtx) -> Result<Arc<T>, ProblemDetails> {
        let owner = (
            c.tenant_id.clone(),
            c.org_id.clone(),
            c.actor_id.clone(),
            c.session_id.clone(),
        );
        let mut sessions = self.0.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.studio.invalid_session", "session lock poisoned")
                .with_status(500)
        })?;
        let session = sessions
            .iter()
            .position(|(key, _)| key == &owner)
            .and_then(|i| sessions.remove(i))
            .map(|(_, s)| s)
            .unwrap_or_default();
        if sessions.len() >= 1024 {
            let idle = sessions
                .iter()
                .position(|(_, s)| Arc::strong_count(s) == 1)
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.studio.grid_busy", "too many active sessions")
                        .with_status(503)
                })?;
            sessions.remove(idle);
        }
        sessions.push_back((owner, session.clone()));
        Ok(session)
    }
}

#[utoipa::path(post,path="/api/v1/analytics/grid-window",tag="analytics",
    request_body(content=Object,description="queryEpoch, account filters, optional composite cursor and limit (80–200)"),
    responses((status=200,description="Canonical grid window with pinned footer"),(status=403,description="Report scope denied"),(status=422,description="Invalid window")))]
pub(crate) async fn grid_window(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(grids): Extension<Arc<GridSessions>>,
) -> Response {
    use aifina_studio::adapters::grid_window::WindowRequest;
    let request: WindowRequest = match serde_json::from_value(c.parsed_body.clone()) {
        Ok(request) => request,
        Err(e) => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422),
            );
        }
    };
    let session = match grids.session(&c.tenant_ctx) {
        Ok(session) => session,
        Err(e) => return jcs_problem_response(&e),
    };
    match session
        .fetch(s.semantic_query.as_ref(), &c.tenant_ctx, request)
        .await
    {
        Ok(window) => crate::wire::jcs_json_response(axum::http::StatusCode::OK, &window, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}

/// Compute a transient draft patch before a document is submitted to CommandBus.
#[utoipa::path(post,path="/api/v1/ui/form-preview",tag="studio",request_body(content=Object,description="Direct-entry row, field, currency, minor and clientOpId"),
responses((status=200,description="Acknowledged field patch"),(status=409,description="Superseded operation"),(status=422,description="Invalid edit")))]
pub(crate) async fn form_preview(
    Extension(c): Extension<PipelineRequestContext>,
    Extension(forms): Extension<Arc<FormSessions>>,
) -> Response {
    match forms.handle(&c.tenant_ctx, c.parsed_body) {
        Ok(receipt) => crate::wire::jcs_json_response(axum::http::StatusCode::OK, &receipt, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}

/// Serve the shared built-in screen through the authenticated pipeline.
#[utoipa::path(get,path="/api/v1/ui/screens/ledger.manual_memo",tag="studio",responses((status=200,description="Managed form schema")))]
pub(crate) async fn account_screen(Extension(c): Extension<PipelineRequestContext>) -> Response {
    use aifina_ports::UiSchemaProvider;
    match aifina_studio::adapters::AccountCard
        .get_ui_schema(&c.tenant_ctx, "ledger.manual_memo")
        .await
    {
        Ok(doc) => {
            crate::wire::jcs_json_response(axum::http::StatusCode::OK, &doc.schema_json, &[])
        }
        Err(e) => jcs_problem_response(&e),
    }
}

#[cfg(test)]
#[path = "../../tests/support/copilot_preview.rs"]
mod copilot_preview;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApiConfig, BearerSession, build_router};
    use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_core::{
        ActorId, ActorKind, JournalEntryId, OrgId, SessionId, TenantId, canonicalize_jcs_bytes,
    };
    use aifina_store_pg::{
        PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
        PlacementRouter, PodRoute, PodTierKind,
    };
    use aifina_testkit::journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    };
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    fn seeded_router(
        seed: impl FnOnce(&rusqlite::Connection, &OrgId) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<(tempfile::TempDir, axum::Router), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ledger.sqlite");
        let org = OrgId::generate();
        let tenant_id = TenantId::generate();
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
        db.execute_batch(include_str!(
            "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','DE','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",rusqlite::params![org.as_str(),tenant_id.as_str()])?;
        seed(&db, &org)?;
        db.execute_batch("COMMIT")?;
        let pool = PgPool::connect_lazy("postgres://unused@localhost/unused")?;
        let router = Arc::new(PlacementRouter::new_empty());
        router.register_sqlite_pod("local", path, None);
        router.seed_l1_route(PodRoute {
            org_id: org.to_string(),
            pod_id: "local".into(),
            db_name: "ledger".into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool,
        });
        let state = ApiState::with_inner_cqrs(
            ApiConfig::default(),
            Arc::new(PgCommandBus::new(
                router.clone(),
                Arc::new(PerOrgTokenBucket::new()),
            )),
            Arc::new(PgSemanticQuery::new(router)),
            Default::default(),
        );
        let persona = PersonaId::ChiefAccountant;
        let actor = ActorId::generate();
        state.authz.grant_role(
            UserRoleAssignment {
                id: "fixture".into(),
                org_id: org.clone(),
                user_id: actor.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "ledger report".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "reader",
            BearerSession {
                org_id: org,
                tenant_id,
                actor_id: actor,
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: persona.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        Ok((dir, build_router(Arc::new(state))))
    }

    #[tokio::test]
    async fn placed_grid_denies_another_tenant_even_with_matching_epoch()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = seeded_router(|db, org| {
            db.execute_batch(&aifina_testkit::journal_grid::seed(org)?)?;
            let changed = db.execute(
                "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
                rusqlite::params![org.as_str(), TenantId::generate().as_str()],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })?;
        let req = Request::post("/api/v1/analytics/grid-window")
            .header("Authorization", "Bearer reader")
            .header("Content-Type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(
                &aifina_testkit::journal_grid::request(200),
            )?))?;
        let reply = app.oneshot(req).await?;
        assert_eq!(reply.status(), 403);
        let bytes = reply.into_body().collect().await?.to_bytes();
        let problem: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(problem["code"], "aifina.authz.access_denied");
        assert!(problem.get("rows").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn grid_window_smoke_http() -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = seeded_router(|db, org| {
            db.execute_batch(&aifina_testkit::journal_grid::seed(org)?)?;
            Ok(())
        })?;
        let url = "/api/v1/analytics/grid-window";
        let denied = app
            .clone()
            .oneshot(Request::post(url).body(Body::empty())?)
            .await?;
        assert_eq!(denied.status(), 401);
        let post = async |url: &str, q: Value| -> Result<_, Box<dyn std::error::Error>> {
            let req = Request::post(url)
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&q)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
            Ok((status, value))
        };
        for limit in [79, 201] {
            assert_eq!(
                post(url, aifina_testkit::journal_grid::request(limit))
                    .await?
                    .0,
                422
            );
        }
        assert_eq!(
            post(url, aifina_testkit::journal_grid::request(200))
                .await?
                .0,
            200
        );
        aifina_testkit::journal_grid::verify(async |q| {
            let (status, value) = post(url, q).await?;
            assert_eq!(status, 200, "{value}");
            Ok(value)
        })
        .await?;
        Ok(())
    }

    fn report_router(
        statutory: bool,
    ) -> Result<(tempfile::TempDir, axum::Router), Box<dyn std::error::Error>> {
        seeded_router(|db, org| {
            db.execute_batch(&cash_and_receivable_accounts(org.as_str(), "EUR"))?;
            let entry = JournalEntryId::generate();
            let mut f = JournalFixture::new(
                org.as_str(),
                "operator",
                entry.as_str(),
                "2026-03-06",
                CASH_VERSION,
                RECEIVABLE_VERSION,
            );
            f.statutory = statutory;
            f.amount = 51;
            f.currency = "EUR";
            db.execute_batch(&f.sql()?.complete())?;
            Ok(())
        })
    }

    #[tokio::test]
    async fn copilot_osv_http_preview_preserves_the_ledger()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(true)?;
        let filters = json!({"bookCode":"RSBU","currency":"EUR","period":{"start":"2026-03-01","end":"2026-03-31"}});
        copilot_preview::copilot_preview(&app, "reader", filters).await?;
        Ok(())
    }

    #[tokio::test]
    async fn analytics_smoke_report_smoke_http_dispatch_and_canonical_money()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let body = json!({"viewKey":VIEW,"limit":10,"filters":{"bookCode":"MGMT","currency":"EUR","period":{"start":"2026-03-01","end":"2026-03-31"}}});
        let request = Request::post("/api/v1/analytics/query")
            .header("Authorization", "Bearer reader")
            .header("Content-Type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
        let reply = app.clone().oneshot(request).await?;
        let status = reply.status();
        let bytes = reply.into_body().collect().await?.to_bytes();
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, 200, "{v}");
        assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&v)?);
        assert_eq!(
            v["data"]["rows"][3]["turnoverDr"],
            json!({"minor":"51","currency":"EUR"})
        );
        let mut report = body.clone();
        report["viewKey"] = "reports.osv".into();
        let http = |path: &str,
                    body: &Value,
                    range: bool|
         -> Result<Request<Body>, Box<dyn std::error::Error>> {
            let mut r = Request::post(path)
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "report-export-001");
            if range {
                r = r.header("Range", "bytes=0-15");
            }
            Ok(r.body(Body::from(canonicalize_jcs_bytes(body)?))?)
        };
        let res = app
            .clone()
            .oneshot(http("/api/v1/reports/query", &report, false)?)
            .await?;
        let status = res.status();
        let page: Value = serde_json::from_slice(&res.into_body().collect().await?.to_bytes())?;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["data"]["rows"][0]["turnoverDr"]["minor"], "51");
        report["filters"]["pinnedWatermark"] = page["data"]["pinnedWatermark"].clone();
        let url = "/api/v1/reports/export/xlsx";
        let res = app.clone().oneshot(http(url, &report, false)?).await?;
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["X-Pinned-Watermark"], "1");
        let sum = res.headers()["X-Artifact-Sha256"].clone();
        let full = res.into_body().collect().await?.to_bytes();
        assert!(full.starts_with(b"PK"));
        let res = app.clone().oneshot(http(url, &report, true)?).await?;
        assert_eq!(res.status(), 206);
        assert_eq!(res.headers()["X-Artifact-Sha256"], sum);
        assert_eq!(res.headers()["X-Idempotency-Replayed"], "true");
        assert_eq!(
            res.into_body().collect().await?.to_bytes().as_ref(),
            &full[..16]
        );
        let legacy = Request::get(
            "/api/v1/metadata/views/fin.trial_balance?filters=%7B%22currency%22%3A%22EUR%22%7D",
        )
        .header("Authorization", "Bearer reader")
        .body(Body::empty())?;
        let reply = app.oneshot(legacy).await?;
        assert_eq!(reply.status(), 200);
        let v: Value = serde_json::from_slice(&reply.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            v["data"][0]["turnoverDr"],
            json!({"minor":"51","currency":"EUR"})
        );
        Ok(())
    }

    #[tokio::test]
    async fn scoped_form_instances_isolate_documents_and_reject_foreign_row_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, app) = report_router(false)?;
        let post = async |path: &str,
                          body: Value|
               -> Result<
            (axum::http::StatusCode, Value),
            Box<dyn std::error::Error>,
        > {
            let req = Request::post(path)
                .header("Authorization", "Bearer reader")
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
            let reply = app.clone().oneshot(req).await?;
            let status = reply.status();
            let bytes = reply.into_body().collect().await?.to_bytes();
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
            Ok((status, value))
        };
        let url = "/api/v1/ui/form-preview";
        let op = |n: u64| format!("cmd_{n:026}");
        let doc_a = "doc_01J0000000000000000000000A";
        let doc_b = "doc_01J0000000000000000000000B";
        let a1 = "row_01J000000000000000000000A1";
        let a2 = "row_01J000000000000000000000A2";
        let b1 = "row_01J000000000000000000000B1";
        let b2 = "row_01J000000000000000000000B2";

        // Seed A (a1=100.00, a2=240.00 RUB) and B (b1=7.00, b2=8.00 RUB) on the same schema.
        let edit = |doc: &str, inst: &str, row: &str, n: u64, minor: &str| {
            json!({
                "documentId": doc,
                "instanceId": inst,
                "schemaId": "docs.goods_receipt",
                "rowId": row,
                "field": "amount",
                "clientOpId": op(n),
                "value": {"minor": minor, "currency": "RUB"},
            })
        };
        assert_eq!(
            post(url, edit(doc_a, "tab-a", a1, 1, "10000")).await?.0,
            200
        );
        let (st, v) = post(url, edit(doc_a, "tab-a", a2, 2, "24000")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "34000", "currency": "RUB"}));
        assert_eq!(post(url, edit(doc_b, "tab-b", b1, 1, "700")).await?.0, 200);
        let (st, v) = post(url, edit(doc_b, "tab-b", b2, 2, "800")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "1500", "currency": "RUB"}));

        // O7: Update a2 to 240.50 -> A=340.50; update b2 to 9.00 -> B=16.00.
        let (st, v) = post(url, edit(doc_a, "tab-a", a2, 3, "24050")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "34050", "currency": "RUB"}));
        let (st, v) = post(url, edit(doc_b, "tab-b", b2, 3, "900")).await?;
        assert_eq!(st, 200);
        assert_eq!(v["total"], json!({"minor": "1600", "currency": "RUB"}));

        // Negative: substituting b2 into doc A is rejected BEFORE calculation without advancing seq.
        let (st, err) = post(url, edit(doc_a, "tab-a", b2, 4, "99999")).await?;
        assert_eq!(st, 422);
        assert_eq!(err["code"], "aifina.studio.foreign_row_key");

        // Re-read both tabs and confirm exact preserved state.
        let (st, snap_a) = post(
            url,
            json!({"kind": "ReadInstance", "documentId": doc_a, "instanceId": "tab-a"}),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_a["sequence"], 3);
        assert_eq!(
            snap_a["total"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(snap_a["rows"][a2]["minor"], "24050");
        assert!(snap_a["rows"].get(b2).is_none());

        let (st, snap_b) = post(
            url,
            json!({"kind": "ReadInstance", "documentId": doc_b, "instanceId": "tab-b"}),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(snap_b["sequence"], 3);
        assert_eq!(snap_b["total"], json!({"minor": "1600", "currency": "RUB"}));
        assert_eq!(snap_b["rows"][b2]["minor"], "900");

        // Retry with valid op(4) on doc A succeeds because rejected foreign row did not advance latest_op.
        let (st, retried) = post(url, edit(doc_a, "tab-a", a2, 4, "24050")).await?;
        assert_eq!(st, 200);
        assert_eq!(retried["sequence"], 4);

        // Compatibility/rollback check: legacy call without documentId/instanceId still works identically.
        let legacy_row = "row_00000000000000000000000001";
        let (st, legacy) = post(
            url,
            json!({
                "rowId": legacy_row,
                "field": "amount",
                "clientOpId": op(1),
                "value": {"minor": "17", "currency": "USD"},
            }),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(legacy["sequence"], 1);
        assert_eq!(
            legacy["patch"][0]["value"],
            json!({"minor": "17", "currency": "USD"})
        );

        // Cross-org/tenant isolation check on the FormSessions registry directly.
        let forms = FormSessions::default();
        let org1_ctx = aifina_core::TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            correlation_id: aifina_core::CommandReceiptId::generate(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let mut org2_ctx = org1_ctx.clone();
        org2_ctx.org_id = OrgId::generate();
        assert!(
            forms
                .handle(&org1_ctx, edit(doc_a, "tab-1", a1, 1, "100"))
                .is_ok()
        );
        let cross_org = forms
            .handle(&org2_ctx, edit(doc_a, "tab-1", a1, 1, "200"))
            .expect_err("cross-org access must be rejected");
        assert_eq!(cross_org.status, 403);
        assert_eq!(cross_org.code, "aifina.auth.permission_denied");
        Ok(())
    }
}

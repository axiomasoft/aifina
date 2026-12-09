//! Authenticated semantic turnover report over the canonical response pipeline.
use crate::{middleware::PipelineRequestContext, router::ApiState, wire::jcs_problem_response};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use aifina_store_pg::adapters::journal::analytics::VIEW;
use axum::{
    extract::{Extension, State},
    http::HeaderMap,
    response::Response,
};
use std::sync::Arc;

#[utoipa::path(post,path="/api/v1/analytics/query",tag="analytics",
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

    #[tokio::test]
    async fn analytics_smoke_report_smoke_http_dispatch_and_canonical_money()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ledger.sqlite");
        let org = OrgId::generate();
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
        db.execute_batch(include_str!(
            "../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','DE','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str()])?;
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
        f.amount = 51;
        f.currency = "EUR";
        db.execute_batch(&f.sql()?.complete())?;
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
                tenant_id: TenantId::generate(),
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
        let app = build_router(Arc::new(state));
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
}

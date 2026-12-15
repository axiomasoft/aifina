use super::sibling_host;
use super::signatures::sibling_token_tests::token;
use super::{HashMap, VerifyingKey};
use crate::{ApiConfig, ApiState, build_router};
use aifina_core::TenantCtx;
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Response},
};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;
type Error = Box<dyn std::error::Error>;
const IDS: [&str; 3] = [
    "01963a80-7c10-7000-8000-112233445566",
    "01963a80-7c10-7000-8000-aabbccddeeff",
    "01963a80-7c10-7000-8000-998877665544",
];

const NOW: i64 = 1_800_000_000;
const PATH: &str = "/api/v1/org/current";

fn signed(ttl: i64, minimum: u64) -> (String, HashMap<String, VerifyingKey>) {
    token(NOW, NOW + ttl, |c| {
        for (field, id) in ["account_id", "company_id", "subject_id"]
            .into_iter()
            .zip(IDS)
        {
            c[field] = json!(id);
        }
        c.as_object_mut().unwrap().remove("aifina_policy_epoch");
        c["aifina_epoch_min"] = json!(minimum);
        c["iss"] = json!("urn:customer:directory");
        c["active_role_id"] = json!("role_chief_accountant");
        c["sibling_policy_epoch"] = json!(19);
    })
}

#[derive(Default)]
struct ObservedQuery(OnceLock<TenantCtx>);
impl SemanticQuery for ObservedQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            assert!(self.0.set(ctx.clone()).is_ok());
            Ok(QueryPage {
                data: Value::Null,
                next_cursor: None,
            })
        })
    }
}
struct Fixture {
    _dir: tempfile::TempDir,
    host: Arc<SqliteLifecycleHost>,
    app: Router,
    dispatched: Arc<ObservedQuery>,
}
impl Fixture {
    async fn call(&self, ttl: i64, minimum: u64) -> Result<Response<Body>, Error> {
        Ok(self
            .app
            .clone()
            .oneshot(
                Request::get(PATH)
                    .header("X-Sibling-Token", signed(ttl, minimum).0)
                    .body(Body::empty())?,
            )
            .await?)
    }
}

async fn setup() -> Result<Fixture, Error> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let (dir, host) = sibling_host::configure(&mut state).await?;
    state.sibling.policy.allowed_issuers = vec!["urn:customer:directory".into()];
    state.sibling_verifying_keys = signed(45, 1).1;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.set_policy_epoch(
        &aifina_core::OrgId::parse("org_01J00000000000000000000001")?,
        42,
    );
    let dispatched = Arc::new(ObservedQuery::default());
    state.semantic_query = dispatched.clone();
    let app = build_router(Arc::new(state));
    Ok(Fixture {
        _dir: dir,
        host,
        app,
        dispatched,
    })
}

#[tokio::test]
async fn signed_launch_uses_local_authority() -> Result<(), Error> {
    let fixture = setup().await?;
    assert_eq!(fixture.call(45, 40).await?.status(), 200);
    let ctx = fixture.dispatched.0.get().ok_or("dispatch missing")?;
    assert_eq!(ctx.tenant_id.as_str(), "ten_01J00000000000000000000001");
    assert_eq!(ctx.org_id.as_str(), "org_01J00000000000000000000001");
    assert_eq!(ctx.actor_id.as_str(), "usr_01J00000000000000000000001");
    assert_eq!(ctx.active_role_id, "chief_accountant");
    assert_eq!((ctx.policy_epoch, ctx.staff_epoch), (42, 1));
    let tx = fixture.host.begin_immediate_write().await?;
    let audit: (String, String) = tx.conn()?.query_row(
        "SELECT sibling_policy_epoch,correlation_id FROM auth_jti_seen WHERE jti='j1'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(audit, ("19".into(), ctx.correlation_id.to_string()));
    Ok(())
}

#[tokio::test]
async fn invalid_launch_stops_before_dispatch() -> Result<(), Error> {
    let fixture = setup().await?;
    assert_eq!(fixture.call(46, 40).await?.status(), 401);
    let stale = fixture.call(45, 43).await?;
    assert_eq!(stale.status(), 409);
    assert_eq!(stale.headers()["X-Axioma-Current-Policy-Epoch"], "42");
    let problem: Value = serde_json::from_slice(&to_bytes(stale.into_body(), 8192).await?)?;
    assert_eq!(problem["code"], "axioma.auth.policy_epoch_stale");
    assert!(fixture.dispatched.0.get().is_none());
    Ok(())
}

#[tokio::test]
async fn canonical_sibling_token_and_conflict_rejection() -> Result<(), Error> {
    let fixture = setup().await?;
    let (tok_a, _) = signed(45, 40);
    let resp = fixture
        .app
        .clone()
        .oneshot(
            Request::get(PATH)
                .header("X-Axioma-Sibling-Token", &tok_a)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), 200);

    let (tok_b, _) = token(NOW, NOW + 45, |c| {
        for (field, id) in ["account_id", "company_id", "subject_id"]
            .into_iter()
            .zip(IDS)
        {
            c[field] = json!(id);
        }
        c.as_object_mut().unwrap().remove("aifina_policy_epoch");
        c["aifina_epoch_min"] = json!(40);
        c["iss"] = json!("urn:customer:directory");
        c["active_role_id"] = json!("role_chief_accountant");
        c["sibling_policy_epoch"] = json!(19);
        c["jti"] = json!("j2");
    });
    let conflict = fixture
        .app
        .clone()
        .oneshot(
            Request::get(PATH)
                .header("X-Axioma-Sibling-Token", &tok_a)
                .header("X-Sibling-Token", &tok_b)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(conflict.status(), 401);
    Ok(())
}

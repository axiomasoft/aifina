//! HTTP host for contract fuzzing (`deep-checks` workflow, Schemathesis job).
//!
//! Serves the production router (`build_router`) over the PG 19 command bus and semantic
//! query of a throwaway database, with one authenticated chief-accountant session, so a
//! fuzzer can drive `contracts/openapi/aifina-v1.openapi.json` end to end. It is a test
//! harness, not a deployment: `aifina-server` stays the only production entrypoint.
//!
//! The database must already carry the cluster roles (`infra/pg19/init`, as the PG 19 image
//! applies them at initdb); this host applies the Data Plane DDL and seeds one organization.
//!
//! Environment:
//! - `AIFINA_FUZZ_ADMIN_DSN`: superuser DSN of the target database (DDL and seed).
//! - `AIFINA_FUZZ_RUNTIME_DSN`: `aifina_runtime` DSN of the same database (request path).
//! - `AIFINA_FUZZ_BEARER_TOKEN`: bearer token the fuzzer sends.
//! - `AIFINA_BIND_ADDR`: listen address, `127.0.0.1:8080` by default.

use std::net::SocketAddr;
use std::sync::Arc;

#[path = "../tests/support/jwt_harness.rs"]
mod jwt_harness;
use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
use aifina_store_pg::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Pod and database name the placement router routes the seeded organization to.
const POD: &str = "contract_fuzz";
/// Persona of the fuzzing session: the broadest built-in accounting role.
const PERSONA: &str = "chief_accountant";
/// Worker thread stack; deep handler futures exceed Tokio's 2 MiB default in debug builds.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

type HostError = Box<dyn std::error::Error + Send + Sync>;

fn main() -> Result<(), HostError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                // The DDL replays emit one "already exists, skipping" notice per object.
                .unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new("info,sqlx::postgres::notice=warn")
                }),
        )
        .init();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()?
        .block_on(serve())
}

fn required(name: &str) -> Result<String, HostError> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("missing {name}").into())
}

async fn serve() -> Result<(), HostError> {
    let bind: SocketAddr = std::env::var("AIFINA_BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8080".to_owned())
        .parse()?;
    let token = required("AIFINA_FUZZ_BEARER_TOKEN")?;
    let session = BearerSession {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: PERSONA.to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };

    let admin = PgPool::connect(&required("AIFINA_FUZZ_ADMIN_DSN")?).await?;
    apply_dp_ddl(&admin).await?;
    seed_pg_org_and_accounts(
        &admin,
        session.tenant_id.as_str(),
        session.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    admin.close().await;

    let pool = PgPool::connect(&required("AIFINA_FUZZ_RUNTIME_DSN")?).await?;
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(POD, pool.clone(), pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: session.org_id.to_string(),
        pod_id: POD.to_owned(),
        db_name: POD.to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: pool.clone(),
        ro_pool: pool,
    });
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = PgCommandBus::new_pre_admitted(Arc::clone(&router), Arc::clone(&admission));
    let reads = PgSemanticQuery::new(Arc::clone(&router));
    let shutdown = CancellationToken::new();
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router,
        admission,
        Arc::new(bus),
        Arc::new(reads),
        shutdown.clone(),
    );
    let role = PersonaId::parse(PERSONA).ok_or("unknown persona")?;
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: format!("asn_{PERSONA}"),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: role.builtin_role_key().to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "contract fuzzing host".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| format!("grant {PERSONA}: {e}"))?;
    jwt_harness::on(&state).reg(token, session);
    let app = jwt_harness::router(Arc::new(state));

    let listener = TcpListener::bind(bind).await?;
    tracing::info!(%bind, "contract fuzz host listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown.cancel();
        })
        .await?;
    Ok(())
}

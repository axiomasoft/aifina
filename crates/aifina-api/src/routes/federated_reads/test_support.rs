//! Shared test helpers for federated placement read tests (`C66a`, `C67b`, `C69a`).
//!
//! Explicit neighbor doubles:
//! - `StubQuery` replaces the PG/SQLite `SemanticQuery` backend.
//! - `CountingCommandBus` asserts strictly zero `CommandBus::dispatch` calls.
//!
//! Every request runs through the full 9-barrier `build_router(state)` pipeline.

use crate::{ApiState, BearerSession, wire::sibling_test_token};
use aifina_authz::{RoleAbilityGrant, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_testkit::license::test_signing_key;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) const NOW: i64 = 1_800_000_000;
pub(crate) const TENANT: &str = "ten_01J00000000000000000000001";
pub(crate) const ORG_A: &str = "org_01J00000000000000000000001";
pub(crate) const ORG_B: &str = "org_01J00000000000000000000002";
pub(crate) const COMPANY_REF: &str = "01940000-0000-7000-8000-0000000000c1";
pub(crate) const PARTY_A: &str = "pty_01J00000000000000000000001";
pub(crate) const CONTRACT_A: &str = "ctr_01J00000000000000000000001";
pub(crate) const USER_FULL: &str = "usr_01J00000000000000000000001";
pub(crate) const USER_OWNER: &str = "usr_01J00000000000000000000002";
pub(crate) const USER_CUSTOM: &str = "usr_01J00000000000000000000003";
pub(crate) const TOK_FULL: &str = "bearer-fed-full";
pub(crate) const TOK_OWNER: &str = "bearer-fed-owner";
pub(crate) const TOK_CUSTOM: &str = "bearer-fed-custom";

pub(crate) struct CountingCommandBus {
    dispatches: AtomicUsize,
}

impl CountingCommandBus {
    pub(crate) fn new() -> Self {
        Self {
            dispatches: AtomicUsize::new(0),
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.dispatches.load(Ordering::SeqCst)
    }
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.dispatches.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(aifina_bridges::sibling::unavailable(
                "federated read route must never dispatch commands",
            ))
        })
    }
}

pub(crate) type QueryHandler =
    Box<dyn Fn(&TenantCtx, &QueryRequest) -> Result<QueryPage, ProblemDetails> + Send + Sync>;

pub(crate) struct StubQuery {
    handler: QueryHandler,
}

impl StubQuery {
    pub(crate) fn new(handler: QueryHandler) -> Self {
        Self { handler }
    }
}

impl SemanticQuery for StubQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let res = (self.handler)(ctx, &query);
        Box::pin(async move { res })
    }
}

pub(crate) fn session(actor_id: &str, role: &str, epoch: u64) -> TestResult<BearerSession> {
    Ok(BearerSession {
        tenant_id: TENANT.parse()?,
        org_id: OrgId::parse(ORG_A)?,
        actor_id: ActorId::parse(actor_id)?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    })
}

pub(crate) fn make_state(
    query: Arc<dyn SemanticQuery>,
    commands: Arc<CountingCommandBus>,
    epoch: u64,
    custom_abilities: Option<&[&str]>,
) -> TestResult<Arc<ApiState>> {
    let mut state =
        ApiState::with_inner_cqrs(Default::default(), commands, query, Default::default());
    state.set_clock_override_epoch_secs(Some(NOW));
    let org = OrgId::parse(ORG_A)?;
    state.set_policy_epoch(&org, epoch);
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-fed-full".into(),
            org_id: org.clone(),
            user_id: USER_FULL.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "fed-test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-fed-owner".into(),
            org_id: org.clone(),
            user_id: USER_OWNER.into(),
            role_id: "builtin.owner".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "fed-test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        TOK_FULL,
        session(USER_FULL, "builtin.chief_accountant", epoch)?,
    );
    state.register_bearer_session(TOK_OWNER, session(USER_OWNER, "builtin.owner", epoch)?);

    if let Some(abilities) = custom_abilities {
        let grants: Vec<RoleAbilityGrant> = abilities
            .iter()
            .map(|k| RoleAbilityGrant {
                ability_key: (*k).to_owned(),
                condition_axf: None,
            })
            .collect();
        let role_id = state.authz.with_lock(|st| {
            let cloned = st.registry.clone_role(
                "builtin.chief_accountant",
                &org,
                "custom.fed_scoped",
                "Scoped Federated Test Role",
            )?;
            st.registry
                .update_custom_role_abilities(&cloned.id, &org, grants.clone(), |_| Ok(()))?;
            Ok(cloned.id)
        })?;
        state.authz.grant_role(
            UserRoleAssignment {
                id: "grant-fed-custom".into(),
                org_id: org.clone(),
                user_id: USER_CUSTOM.into(),
                role_id: role_id.clone(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "fed-custom-test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            TOK_CUSTOM,
            session(USER_CUSTOM, "builtin.chief_accountant", epoch)?,
        );
    }

    let sk = test_signing_key();
    state.bind_wire_key("fed", sk.verifying_key(), TENANT.parse()?, org);
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    Ok(Arc::new(state))
}

pub(crate) async fn post_json(
    app: &Router,
    path: &str,
    header_name: &str,
    header_value: &str,
    body: &Value,
) -> TestResult<(u16, Value)> {
    let raw = serde_json::to_vec(body)?;
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("Content-Type", "application/json")
                .header("X-Proxyma-Profile", "aifina_mtls_sibling")
                .header(header_name, header_value)
                .body(Body::from(raw))?,
        )
        .await?;
    let status = res.status().as_u16();
    let bytes = to_bytes(res.into_body(), 131_072).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

pub(crate) async fn get_json(
    app: &Router,
    uri: &str,
    header_name: &str,
    header_value: &str,
) -> TestResult<(u16, Value)> {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header("X-Proxyma-Profile", "aifina_mtls_sibling")
                .header(header_name, header_value)
                .body(Body::empty())?,
        )
        .await?;
    let status = res.status().as_u16();
    let bytes = to_bytes(res.into_body(), 131_072).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

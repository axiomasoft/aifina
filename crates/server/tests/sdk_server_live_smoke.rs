//! Live HTTP smoke test for `aifina-server` composed via `CompositionConfig` (Раздел 10):
//! - `GET /healthz` -> 200 `{ status: "ok", service: "aifina-server" }`
//! - `GET /readyz` -> 200 `{ ready: true, enableMigrations: false, wasmReady: true }`
//! - `GET /api/v1/sdk/modules` -> 200 with all 6 built-in configs mounted
//! - `GET /api/v1/ui/shell` -> 200 with `sdkNavigation` and `x-aifina-org-id` header

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
use aifina_server::composition::{ComposedPlatform, CompositionConfig};
use aifina_store_pg::EpochPair;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use ed25519_dalek::SigningKey;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x55; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m10-k1", sk.verifying_key());
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}_{}", session.org_id, session.actor_id),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_server_live_smoke".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m10-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

#[tokio::test]
async fn server_live_smoke_health_ready_modules_and_shell() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new()?;
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x10;
    key[31] = 0x99;
    let host = Arc::new(SqliteLifecycleHost::open(
        dir.path().join("smoke.db"),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;

    let comp_cfg = CompositionConfig::default();
    let composed = ComposedPlatform::compose(&comp_cfg)?;
    let api_cfg = ApiConfig {
        enable_migrations: false,
        sdk_composition: composed.sdk_options(),
        ..ApiConfig::default()
    };
    let state = ApiState::new(api_cfg, CancellationToken::new());
    let state = Arc::new(composed.apply_checked(state)?);
    state.sdk_runtime.attach_sqlite_domain_bundle(bundle)?;
    state.set_ready(true);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = build_router(Arc::clone(&state));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let org_id = OrgId::from_parts(1_700_000_000_000, 0, 10);
    let session = BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 10),
        org_id: org_id.clone(),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 10),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 10),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let jwt = make_jwt(&state, &session);
    let client = reqwest::Client::builder().no_proxy().build()?;

    // 1. /healthz
    let resp = client.get(format!("{base}/healthz")).send().await?;
    assert_eq!(resp.status(), 200);
    let health: Value = serde_json::from_slice(&resp.bytes().await?)?;
    assert_eq!(health["status"], "ok");
    assert_eq!(health["service"], "aifina-server");

    // 2. /readyz
    let resp = client.get(format!("{base}/readyz")).send().await?;
    assert_eq!(resp.status(), 200);
    let ready: Value = serde_json::from_slice(&resp.bytes().await?)?;
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["enableMigrations"], false);
    assert_eq!(ready["wasmReady"], true);

    // 3. /api/v1/sdk/modules — all 6 built-in configs + core shell present
    let resp = client
        .get(format!("{base}/api/v1/sdk/modules"))
        .bearer_auth(&jwt)
        .send()
        .await?;
    assert_eq!(resp.status(), 200);
    let mods: Value = serde_json::from_slice(&resp.bytes().await?)?;
    let ids: Vec<&str> = mods["modules"]
        .as_array()
        .ok_or("modules must be array")?
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    for expected in [
        "aifina.config.enterprise",
        "aifina.config.trade",
        "aifina.config.marketplaces",
        "aifina.config.construction",
        "aifina.config.holding",
        "aifina.config.payroll",
    ] {
        assert!(
            ids.contains(&expected),
            "missing module {expected} in {ids:?}"
        );
    }

    // 4. /api/v1/ui/shell — backwards-compatible + sdkNavigation + x-aifina-org-id
    let resp = client
        .get(format!("{base}/api/v1/ui/shell"))
        .bearer_auth(&jwt)
        .send()
        .await?;
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("x-aifina-org-id")
            .and_then(|v| v.to_str().ok()),
        Some(org_id.to_string().as_str())
    );
    let shell: Value = serde_json::from_slice(&resp.bytes().await?)?;
    assert!(
        shell.get("sdkNavigation").is_some(),
        "shell response must contain sdkNavigation: {shell}"
    );
    assert!(
        shell.get("active").is_some() && shell.get("destinations").is_some(),
        "shell response lost backwards-compatible fields: {shell}"
    );

    server.abort();
    Ok(())
}

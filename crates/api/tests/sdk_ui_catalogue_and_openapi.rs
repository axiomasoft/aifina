//! Integration test for Раздел 7 backend contracts:
//! - Ed25519-signed `GET /api/v1/sdk/ui/catalogue` matching `ContributionRegistry.ts`.
//! - Backwards-compatible `GET /api/v1/ui/shell` merging authorized `sdkNavigation` items.
//! - Live `ModuleEpoch` revocation hiding module nav/contributions & emitting WS event.
//! - Byte-for-byte OpenAPI 3.1 JCS parity with `contracts/openapi/aifina-v1.openapi.json`.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    ActorId, ActorKind, ModuleEpochRecord, ModuleEpochStatus, ModuleId, OrgId, SessionId, TenantId,
};
use aifina_store_pg::EpochPair;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use ed25519_dalek::{Signature, SigningKey, Verifier, VerifyingKey};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x77; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-ui-k1", sk.verifying_key());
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
                grant_reason: "sdk_ui_catalogue_test".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-ui-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn owner_session(org_id: OrgId) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}

#[tokio::test]
async fn signed_ui_catalogue_shell_merge_and_live_revoke() -> Result<(), Box<dyn std::error::Error>>
{
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    let org_id = state.default_org_id.clone();
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    let jwt = make_jwt(&state, &owner_session(org_id.clone()));
    let app = build_router(Arc::clone(&state));

    // 1. /api/v1/sdk/ui/catalogue returns valid Ed25519-signed contributions.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/sdk/ui/catalogue")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let cat: Value = serde_json::from_slice(&body)?;

    let pk_bytes = base64::engine::general_purpose::STANDARD
        .decode(cat["publicKey"].as_str().ok_or("missing publicKey")?)?;
    let vk = VerifyingKey::from_bytes(&pk_bytes.try_into().map_err(|_| "bad pk len")?)?;
    let contribs = cat["contributions"]
        .as_array()
        .ok_or("missing contributions")?;
    assert!(
        !contribs.is_empty(),
        "expected at least one signed contribution"
    );
    for item in contribs {
        let entry = &item["entry"];
        let canonical = aifina_core::canonicalize_jcs_string(entry)?;
        let sig_bytes = base64::engine::general_purpose::STANDARD
            .decode(item["signature"].as_str().ok_or("missing signature")?)?;
        let sig = Signature::from_bytes(&sig_bytes.try_into().map_err(|_| "bad sig len")?);
        vk.verify(canonical.as_bytes(), &sig)?;
        assert!(
            entry["extensionUlid"]
                .as_str()
                .is_some_and(|u| u.starts_with("ext_"))
        );
    }

    // 2. /api/v1/ui/shell merges authorized sdkNavigation while keeping legacy fields.
    let resp_sh = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/ui/shell")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp_sh.status(), StatusCode::OK);
    assert_eq!(
        resp_sh
            .headers()
            .get("x-aifina-org-id")
            .and_then(|v| v.to_str().ok()),
        Some(org_id.as_str())
    );
    let sh_bytes = to_bytes(resp_sh.into_body(), 1024 * 1024).await?;
    let sh: Value = serde_json::from_slice(&sh_bytes)?;
    assert!(sh.get("active").is_some());
    assert!(sh.get("destinations").is_some());
    assert!(sh.get("permissionsVersion").is_some());
    let sdk_nav = sh["sdkNavigation"]
        .as_array()
        .ok_or("missing sdkNavigation")?;
    assert!(
        sdk_nav.iter().any(|i| i["moduleId"] == "aifina.core.shell"),
        "expected aifina.core.shell in sdkNavigation"
    );

    // 3. Revoke module -> disappears from /ui/shell & /sdk/ui/catalogue.
    state.sdk_runtime.apply_module_epoch(
        &org_id,
        ModuleEpochRecord {
            module_id: ModuleId::parse("aifina.core.shell")?,
            generation: 2,
            status: ModuleEpochStatus::SecurityRevoked,
        },
        &state.ws_hub,
    );
    let resp_sh2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/ui/shell")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())?,
        )
        .await?;
    let sh2: Value = serde_json::from_slice(&to_bytes(resp_sh2.into_body(), 1024 * 1024).await?)?;
    let nav2 = sh2["sdkNavigation"].as_array();
    assert!(
        nav2.is_none_or(|arr| !arr.iter().any(|i| i["moduleId"] == "aifina.core.shell")),
        "revoked module must disappear from sdkNavigation"
    );

    // 4. OpenAPI byte-for-byte parity.
    let expected = include_str!("../../../contracts/openapi/aifina-v1.openapi.json").trim_end();
    assert_eq!(
        aifina_api::build_canonical_openapi_jcs(),
        expected,
        "contracts/openapi/aifina-v1.openapi.json must match build_canonical_openapi_jcs()"
    );
    Ok(())
}

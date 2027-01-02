//! HTTP & runtime enforcement tests for dev-only dynamic WASM plugin loading (ARCH-004).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use aifina_api::wasm_policy::{
    WASM_CAPABILITY_EXCEEDS_LIMIT_CODE, WASM_DEV_PROFILE_REQUIRED_CODE,
    WASM_FUEL_BUDGET_EXCEEDED_CODE, WASM_INVALID_FUEL_BUDGET_CODE,
};
use aifina_api::{
    ApiConfig, ApiState, BearerSession, DevWasmPluginPolicy, SdkCompositionOptions, build_router,
    sign_session_jwt,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId, TrustTier,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_sdk::erp_sdk_ports::ErpModule;
use aifina_store_pg::EpochPair;
use aifina_wasm_host::{PluginCapabilityWhitelist, WASM_FLOAT_FORBIDDEN_CODE};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use ed25519_dalek::SigningKey;
use erp_sdk_authz::PolicySnapshotProvider;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const FLOAT_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7c, 0x03,
    0x02, 0x01, 0x00, 0x0a, 0x0c, 0x01, 0x0a, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0,
    0x3f, 0x0b,
];

fn demo_wasm_bytes() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = std::env::var_os("AIFINA_DEMO_WASM_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wasm_bonus_plugin.wasm")
        });
    Ok(std::fs::read(&path)?)
}

fn sign_role_jwt(
    state: &ApiState,
    org_id: OrgId,
    role: aifina_authz::PersonaId,
    actor_seq: u64,
) -> String {
    let sk = SigningKey::from_bytes(&[0x77; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-dev-gate-k1", sk.verifying_key());
    let session = BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id: org_id.clone(),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_seq),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_seq),
        active_role_id: role.builtin_role_key().to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}_{}", session.org_id, session.actor_id),
                org_id,
                user_id: session.actor_id.to_string(),
                role_id: role.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_wasm_dev_gate_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-dev-gate-k1",
        &sk,
        &session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn tenant_ctx_for(org_id: OrgId) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        correlation_id: CommandReceiptId::generate(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RegistrySnapshot {
    metadata_json: String,
    module_ids: Vec<String>,
    registered_commands: Vec<String>,
    ui_nav_ids: Vec<String>,
    has_bonus_plugin: bool,
}

async fn capture_snapshot(
    state: &Arc<ApiState>,
    jwt: &str,
    ctx: &TenantCtx,
) -> Result<RegistrySnapshot, Box<dyn std::error::Error>> {
    let app = build_router(Arc::clone(state));
    let mods_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/sdk/modules")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(mods_resp.status(), StatusCode::OK);
    let mods_json: Value =
        serde_json::from_slice(&to_bytes(mods_resp.into_body(), 1024 * 1024).await?)?;
    let mut module_ids: Vec<String> = mods_json["modules"]
        .as_array()
        .ok_or("modules array")?
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect();
    module_ids.sort();

    let snapshot = state
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(ctx)
        .await?;
    let ui_nav_ids: Vec<String> = state
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(ctx, &snapshot)
        .items
        .into_iter()
        .map(|i| i.id)
        .collect();
    let mut registered_commands = state.sdk_runtime.host.command_bus().registered_commands();
    registered_commands.sort();
    let metadata_json = serde_json::to_string(&state.sdk_runtime.host.metadata_snapshot().bundle)?;
    Ok(RegistrySnapshot {
        metadata_json,
        module_ids,
        registered_commands,
        ui_nav_ids,
        has_bonus_plugin: state
            .sdk_runtime
            .wasm_plugin("vendor.wasm_bonus_hook")
            .is_some(),
    })
}

async fn post_wasm(
    state: &Arc<ApiState>,
    jwt: Option<&str>,
    idem_key: &str,
    body: String,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/sdk/plugins/wasm")
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", idem_key);
    if let Some(tok) = jwt {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let resp = build_router(Arc::clone(state))
        .oneshot(builder.body(Body::from(body))?)
        .await?;
    let status = resp.status();
    let json: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1024 * 1024).await?)?;
    Ok((status, json))
}

#[tokio::test]
async fn default_profile_rejects_wasm_upload_for_all_roles_and_direct_runtime()
-> Result<(), Box<dyn std::error::Error>> {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    let org_id = state.default_org_id.clone();
    let owner_jwt = sign_role_jwt(&state, org_id.clone(), aifina_authz::PersonaId::Owner, 1);
    let acct_jwt = sign_role_jwt(
        &state,
        org_id.clone(),
        aifina_authz::PersonaId::PrimaryAccountant,
        2,
    );
    let chief_jwt = sign_role_jwt(
        &state,
        org_id.clone(),
        aifina_authz::PersonaId::ChiefAccountant,
        3,
    );
    let ctx = tenant_ctx_for(org_id.clone());
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        ctx.actor_id.as_str(),
        "plugin.org.enable",
    );
    let before = capture_snapshot(&state, &owner_jwt, &ctx).await?;

    // Unauthenticated requests still fail with 401 before dev gate.
    let (unauth_st, _) = post_wasm(&state, None, "arch004-unauth-0001", "{}".to_owned()).await?;
    assert_eq!(unauth_st, StatusCode::UNAUTHORIZED);

    // Owner (with plugin.org.enable) and regular org roles all get 403 even on malformed JSON.
    for (idx, jwt) in [owner_jwt.as_str(), chief_jwt.as_str(), acct_jwt.as_str()]
        .iter()
        .enumerate()
    {
        let (st, body) = post_wasm(
            &state,
            Some(jwt),
            &format!("arch004-prod-role-{idx}"),
            "{not valid json".to_owned(),
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "body={body}");
        assert_eq!(body["code"], WASM_DEV_PROFILE_REQUIRED_CODE);
    }

    // Direct runtime API also fails closed when disabled.
    let ks = Arc::new(arc_swap::ArcSwap::from(state.reghub_killswitch.load_full()));
    let direct_err = state
        .sdk_runtime
        .load_wasm_plugin(
            FLOAT_WASM,
            PluginCapabilityWhitelist::default(),
            ks,
            Some(1000),
        )
        .err()
        .ok_or("expected direct load denial")?;
    assert_eq!(direct_err.status, 403);
    assert_eq!(direct_err.code, WASM_DEV_PROFILE_REQUIRED_CODE);

    let after = capture_snapshot(&state, &owner_jwt, &ctx).await?;
    assert_eq!(before, after);
    assert!(
        state
            .sdk_runtime
            .host
            .command_bus()
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: "wasm.bonus.ping".to_owned(),
                    payload: json!({}),
                    idempotency_key: "arch004-no-cmd-0001".to_owned(),
                },
            )
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn dev_profile_enforces_ceilings_keeps_registries_clean_and_loads_as_community()
-> Result<(), Box<dyn std::error::Error>> {
    let wasm_bytes = demo_wasm_bytes()?;
    let wasm_b64 = base64::engine::general_purpose::STANDARD.encode(&wasm_bytes);
    let float_b64 = base64::engine::general_purpose::STANDARD.encode(FLOAT_WASM);

    let state = Arc::new(ApiState::new(
        ApiConfig {
            sdk_composition: SdkCompositionOptions {
                dev_wasm_plugins: DevWasmPluginPolicy {
                    enabled: true,
                    max_fuel_budget: 200_000,
                    allowed_readable_entities: BTreeSet::from(["enterprise.sales_order".into()]),
                    allowed_queryable_registers: BTreeSet::from(["wasm.bonus_accrual".into()]),
                },
                ..SdkCompositionOptions::default()
            },
            ..ApiConfig::default()
        },
        CancellationToken::new(),
    ));
    let org_id = state.default_org_id.clone();
    let owner_jwt = sign_role_jwt(&state, org_id.clone(), aifina_authz::PersonaId::Owner, 1);
    let ctx = tenant_ctx_for(org_id.clone());
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        ctx.actor_id.as_str(),
        "plugin.org.enable",
    );
    let before = capture_snapshot(&state, &owner_jwt, &ctx).await?;

    let cases = [
        (
            "excess-entity",
            json!({"wasmBase64": wasm_b64, "whitelist": {"readableEntities": ["core.secret"]}}),
            StatusCode::FORBIDDEN,
            WASM_CAPABILITY_EXCEEDS_LIMIT_CODE,
        ),
        (
            "excess-register",
            json!({"wasmBase64": wasm_b64, "whitelist": {"queryableRegisters": ["gl.hidden"]}}),
            StatusCode::FORBIDDEN,
            WASM_CAPABILITY_EXCEEDS_LIMIT_CODE,
        ),
        (
            "zero-fuel",
            json!({"wasmBase64": wasm_b64, "fuelBudget": 0}),
            StatusCode::UNPROCESSABLE_ENTITY,
            WASM_INVALID_FUEL_BUDGET_CODE,
        ),
        (
            "excess-fuel",
            json!({"wasmBase64": wasm_b64, "fuelBudget": 200_001}),
            StatusCode::UNPROCESSABLE_ENTITY,
            WASM_FUEL_BUDGET_EXCEEDED_CODE,
        ),
        (
            "malformed-fuel",
            json!({"wasmBase64": wasm_b64, "fuelBudget": "unlimited"}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.validation.invalid_payload",
        ),
        (
            "spoof-epoch",
            json!({"wasmBase64": wasm_b64, "whitelist": {"expectedPolicyEpoch": 99}}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.validation.invalid_payload",
        ),
        (
            "float-opcode",
            json!({"wasmBase64": float_b64, "fuelBudget": 100_000}),
            StatusCode::UNPROCESSABLE_ENTITY,
            WASM_FLOAT_FORBIDDEN_CODE,
        ),
    ];

    for (name, payload, expected_st, expected_code) in cases {
        let (st, body) = post_wasm(
            &state,
            Some(&owner_jwt),
            &format!("arch004-reject-{name}"),
            payload.to_string(),
        )
        .await?;
        assert_eq!(st, expected_st, "case={name} body={body}");
        assert_eq!(body["code"], expected_code, "case={name} body={body}");
        assert_eq!(before, capture_snapshot(&state, &owner_jwt, &ctx).await?);
    }

    // Verify trust tier assigned by build_wasm_sdk_module is Community (not Verified).
    let rt = aifina_api::wasm_bridge::init_wasm_runtime()?;
    let ks = Arc::new(arc_swap::ArcSwap::from(state.reghub_killswitch.load_full()));
    let (_, _, built) = aifina_api::wasm_bridge::build_wasm_sdk_module(
        rt,
        &wasm_bytes,
        PluginCapabilityWhitelist {
            expected_policy_epoch: 1,
            ..PluginCapabilityWhitelist::default()
        },
        ks,
        Some(150_000),
    )?;
    assert_eq!(
        ErpModule::manifest(&*built).trust_tier,
        TrustTier::Community
    );

    // Valid dev upload within server ceilings returns 201 and exposes command.
    let (ok_st, ok_body) = post_wasm(
        &state,
        Some(&owner_jwt),
        "arch004-dev-ok-0001",
        json!({
            "wasmBase64": wasm_b64,
            "whitelist": {
                "readableEntities": ["enterprise.sales_order"],
                "queryableRegisters": ["wasm.bonus_accrual"]
            },
            "fuelBudget": 150_000
        })
        .to_string(),
    )
    .await?;
    assert_eq!(ok_st, StatusCode::CREATED, "body={ok_body}");
    assert_eq!(ok_body["moduleId"], "vendor.wasm_bonus_hook");
    let ping = state
        .sdk_runtime
        .host
        .command_bus()
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "wasm.bonus.ping".to_owned(),
                payload: json!({}),
                idempotency_key: "arch004-ping-0001".to_owned(),
            },
        )
        .await?;
    assert_eq!(ping.status_code, 200);
    Ok(())
}

#[test]
fn public_policy_and_dto_defaults_limits_and_revocation_hold()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_api::LoadWasmPluginRequest;
    let def: DevWasmPluginPolicy = serde_json::from_str("{}")?;
    assert!(!def.enabled);
    assert_eq!(def.max_fuel_budget, aifina_wasm_host::HOOK_FUEL_BUDGET);
    assert!(def.allowed_readable_entities.is_empty());
    assert!(def.allowed_queryable_registers.is_empty());
    let zero_srv = DevWasmPluginPolicy {
        enabled: true,
        max_fuel_budget: 0,
        ..DevWasmPluginPolicy::default()
    };
    let e = zero_srv
        .validate_request(&BTreeSet::new(), &BTreeSet::new(), None, 1)
        .err()
        .ok_or("expected fail-closed on max_fuel_budget=0")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, WASM_INVALID_FUEL_BUDGET_CODE)
    );
    let wl = PluginCapabilityWhitelist {
        readable_entities: BTreeSet::new(),
        queryable_registers: BTreeSet::new(),
        expected_policy_epoch: 5,
        revoked: true,
    };
    let active = DevWasmPluginPolicy {
        enabled: true,
        max_fuel_budget: 100,
        ..DevWasmPluginPolicy::default()
    };
    let (v, f) = active.validate_runtime_load(&wl, None)?;
    assert_eq!((v.expected_policy_epoch, v.revoked, f), (5, true, 100));
    for bad in [
        r#"{"wasmBase64":"AA==","extra":true}"#,
        r#"{"wasmBase64":"AA==","whitelist":{"expectedPolicyEpoch":9}}"#,
        r#"{"wasmBase64":"AA==","whitelist":{"revoked":false}}"#,
    ] {
        assert!(serde_json::from_str::<LoadWasmPluginRequest>(bad).is_err());
    }
    Ok(())
}

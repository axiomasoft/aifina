//! Verifies failed WASM plugin registration leaves zero orphan commands or metadata (ARCH-004).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_api::wasm_policy::{
    WASM_COMMAND_CONFLICT_CODE, WASM_MODULE_ALREADY_REGISTERED_CODE, WASM_REGISTER_CONFLICT_CODE,
    prevalidate_wasm_registration,
};
use aifina_api::{
    ApiConfig, ApiState, BearerSession, DevWasmPluginPolicy, SdkCompositionOptions, build_router,
    sign_session_jwt,
};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{BoxFuture, CommandEnvelope, CommandReceipt};
use aifina_sdk::erp_sdk_ports::ErasedCommandHandler;
use aifina_store_pg::EpochPair;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct StubSpinHandler;

impl ErasedCommandHandler for StubSpinHandler {
    fn command_key(&self) -> &str {
        "wasm.bonus.spin"
    }

    fn required_ability(&self) -> Option<&str> {
        None
    }

    fn handle_erased<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                data: json!({"stub": true}),
                idempotency_replayed: false,
            })
        })
    }
}

fn sign_owner(state: &ApiState, org_id: OrgId) -> String {
    let sk = SigningKey::from_bytes(&[0x79; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-conflict-k1", sk.verifying_key());
    let session = BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id: org_id.clone(),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: aifina_authz::PersonaId::Owner.builtin_role_key().to_owned(),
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
                org_id: org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_wasm_conflict_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        session.actor_id.as_str(),
        "plugin.org.enable",
    );
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    sign_session_jwt(
        "sdk-conflict-k1",
        &sk,
        &session,
        EpochPair::new(1, 1),
        EpochPair::new(1, 1),
        4_102_444_800,
    )
    .unwrap_or_default()
}

#[tokio::test]
async fn command_conflict_on_second_handler_leaves_zero_orphan_commands_or_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    let wasm_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wasm_bonus_plugin.wasm");
    let wasm_b64 = base64::engine::general_purpose::STANDARD.encode(std::fs::read(wasm_path)?);
    let state = Arc::new(ApiState::new(
        ApiConfig {
            sdk_composition: SdkCompositionOptions {
                dev_wasm_plugins: DevWasmPluginPolicy {
                    enabled: true,
                    max_fuel_budget: 200_000,
                    allowed_readable_entities: BTreeSet::new(),
                    allowed_queryable_registers: BTreeSet::new(),
                },
                ..SdkCompositionOptions::default()
            },
            ..ApiConfig::default()
        },
        CancellationToken::new(),
    ));
    let owner_jwt = sign_owner(&state, state.default_org_id.clone());
    // Pre-register the plugin's SECOND command so partial registration would orphan `wasm.bonus.ping`.
    state
        .sdk_runtime
        .host
        .command_bus()
        .register_handler(None, Arc::new(StubSpinHandler))?;

    let mut before_cmds = state.sdk_runtime.host.command_bus().registered_commands();
    before_cmds.sort();
    let before_meta = serde_json::to_string(&state.sdk_runtime.host.metadata_snapshot().bundle)?;

    let resp = build_router(Arc::clone(&state))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sdk/plugins/wasm")
                .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("Idempotency-Key", "arch004-cmd-conflict-0001")
                .body(Body::from(
                    json!({"wasmBase64": wasm_b64, "fuelBudget": 150_000}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1024 * 1024).await?)?;
    assert_eq!(body["code"], WASM_COMMAND_CONFLICT_CODE);

    let mut after_cmds = state.sdk_runtime.host.command_bus().registered_commands();
    after_cmds.sort();
    assert_eq!(before_cmds, after_cmds);
    assert!(!after_cmds.iter().any(|c| c == "wasm.bonus.ping"));
    let after_meta = serde_json::to_string(&state.sdk_runtime.host.metadata_snapshot().bundle)?;
    assert_eq!(before_meta, after_meta);
    assert!(
        state
            .sdk_runtime
            .wasm_plugin("vendor.wasm_bonus_hook")
            .is_none()
    );
    Ok(())
}

#[test]
fn prevalidate_rejects_duplicate_module_command_and_register()
-> Result<(), Box<dyn std::error::Error>> {
    let mod_err = prevalidate_wasm_registration("m.dup", &[], &[], &["m.dup".into()], &[], &[])
        .err()
        .ok_or("module conflict")?;
    assert_eq!(
        (mod_err.status, mod_err.code.as_str()),
        (409, WASM_MODULE_ALREADY_REGISTERED_CODE)
    );

    let dup_cmd = prevalidate_wasm_registration(
        "m.new",
        &["cmd.a".into(), "cmd.a".into()],
        &[],
        &[],
        &[],
        &[],
    )
    .err()
    .ok_or("duplicate internal command")?;
    assert_eq!(
        (dup_cmd.status, dup_cmd.code.as_str()),
        (409, WASM_COMMAND_CONFLICT_CODE)
    );

    let reg_err =
        prevalidate_wasm_registration("m.new", &[], &["reg.x".into()], &[], &[], &["reg.x".into()])
            .err()
            .ok_or("register conflict")?;
    assert_eq!(
        (reg_err.status, reg_err.code.as_str()),
        (409, WASM_REGISTER_CONFLICT_CODE)
    );
    Ok(())
}

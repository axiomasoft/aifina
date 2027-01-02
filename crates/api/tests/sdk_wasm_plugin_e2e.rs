//! 5-point end-to-end integration test for Раздел 9 (dynamic WASM plugins without server rebuild):
//! 1. Hot-load the real compiled `aifina_wasm_demo_plugin.wasm` into a running `ApiState`.
//! 2. Execute the WASM posting hook for `enterprise.sales_order` (`totalMinor: 20000`),
//!    persist the exact 5% integer movement (`1000`) into a real disk SQLite DB, restart DB,
//!    and verify persisted balance.
//! 3. Reject a `.wasm` binary containing an `f64.const` instruction with `422 WASM_FLOAT_FORBIDDEN`.
//! 4. Execute `wasm.bonus.spin` infinite loop → hits Wasmtime fuel limit and returns RFC 9457 `ProblemDetails`.
//! 5. Trigger `SECURITY_REVOKED` / `reghub_killswitch` → immediate `403 aifina.wasm.module_revoked`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, DevWasmPluginPolicy, SdkCompositionOptions, build_router,
    sign_session_jwt,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, DocumentId, ModuleEpochRecord,
    ModuleEpochStatus, ModuleId, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_sdk::aifina_sdk_domain::{
    AccumulationBalanceQuery, AccumulationRegisterPort, DomainTxManagerPort, PostingTransaction,
};
use aifina_sdk::aifina_sdk_workflow::PostingContext;
use aifina_store_pg::EpochPair;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_wasm_host::{
    PluginCapabilityWhitelist, WASM_FLOAT_FORBIDDEN_CODE, WASM_FUEL_EXHAUSTED_CODE,
    WASM_MODULE_REVOKED_CODE,
};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeroize::Zeroizing;

fn demo_wasm_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("AIFINA_DEMO_WASM_PATH") {
        return PathBuf::from(custom);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wasm_bonus_plugin.wasm")
}

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x66; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m9-k1", sk.verifying_key());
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
                grant_reason: "sdk_wasm_plugin_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m9-k1",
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

fn open_disk_sqlite(
    db_path: &std::path::Path,
) -> Result<(Arc<SqliteLifecycleHost>, SqliteSdkAdapterBundle), Box<dyn std::error::Error>> {
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x55;
    key[31] = 0xAA;
    let host = Arc::new(SqliteLifecycleHost::open(
        db_path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    Ok((host, bundle))
}

#[tokio::test]
async fn wasm_plugin_hotload_posting_float_guard_fuel_and_killswitch()
-> Result<(), Box<dyn std::error::Error>> {
    let wasm_path = demo_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path)
        .map_err(|e| format!("failed to read demo plugin {}: {e}", wasm_path.display()))?;

    let dir = TempDir::new()?;
    let db_path = dir.path().join("wasm_plugin_e2e.db");
    let (host, bundle) = open_disk_sqlite(&db_path)?;

    let state = Arc::new(ApiState::new(
        ApiConfig {
            sdk_composition: SdkCompositionOptions {
                dev_wasm_plugins: DevWasmPluginPolicy {
                    enabled: true,
                    max_fuel_budget: 1_000_000,
                    ..DevWasmPluginPolicy::default()
                },
                ..SdkCompositionOptions::default()
            },
            ..ApiConfig::default()
        },
        CancellationToken::new(),
    ));
    let org_id = state.default_org_id.clone();
    let ctx = tenant_ctx_for(org_id.clone());
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    state.sdk_runtime.attach_sqlite_domain_bundle(bundle)?;

    // Point 3 first (fast check): reject .wasm with f64.const opcode with 422 WASM_FLOAT_FORBIDDEN.
    let float_wasm: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7c,
        0x03, 0x02, 0x01, 0x00, 0x0a, 0x0c, 0x01, 0x0a, 0x00, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xf0, 0x3f, 0x0b,
    ];
    let ks = Arc::new(arc_swap::ArcSwap::from(state.reghub_killswitch.load_full()));
    let float_err = match state.sdk_runtime.load_wasm_plugin(
        float_wasm,
        PluginCapabilityWhitelist::default(),
        Arc::clone(&ks),
        Some(1_000_000),
    ) {
        Ok(_) => return Err("expected WASM_FLOAT_FORBIDDEN".into()),
        Err(e) => e,
    };
    assert_eq!(float_err.status, 422);
    assert_eq!(float_err.code, WASM_FLOAT_FORBIDDEN_CODE);

    // Point 1: Hot-load the real compiled `.wasm` plugin into running ApiState without rebuild.
    let reg = state.sdk_runtime.load_wasm_plugin(
        &wasm_bytes,
        PluginCapabilityWhitelist {
            expected_policy_epoch: 1,
            ..PluginCapabilityWhitelist::default()
        },
        Arc::clone(&ks),
        Some(200_000),
    )?;
    assert_eq!(reg.module_id, "vendor.wasm_bonus_hook");
    assert!(reg.doc_kinds.contains(&"enterprise.sales_order".to_owned()));
    assert!(reg.registers.contains(&"wasm.bonus_accrual".to_owned()));

    let jwt = make_jwt(&state, &owner_session(org_id.clone()));
    let app = build_router(Arc::clone(&state));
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
    assert!(
        mods_json["modules"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|m| m["id"] == "vendor.wasm_bonus_hook")),
        "expected vendor.wasm_bonus_hook in /api/v1/sdk/modules"
    );

    // Ping command works cleanly through modular command bus.
    let ping_res = state
        .sdk_runtime
        .host
        .command_bus()
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "wasm.bonus.ping".to_owned(),
                payload: json!({}),
                idempotency_key: "wasm-ping-idemp-00001".to_owned(),
            },
        )
        .await?;
    assert_eq!(ping_res.status_code, 200);
    assert_eq!(ping_res.data["ok"], true);

    // Point 2: Run posting hook -> persist 5% exact integer movement (1000) into real disk SQLite.
    let _ = state.sdk_runtime.promote_metadata(true).await?;
    let hooks = state
        .sdk_runtime
        .host
        .posting_hooks_for("enterprise.sales_order");
    let wasm_hook = hooks
        .iter()
        .find(|h| h.hook_id() == "vendor.wasm_bonus_hook.posting_hook")
        .ok_or("missing wasm posting hook")?;
    let doc_id = DocumentId::generate();
    let econ_date = BusinessDate::parse("2026-06-20")?;
    let plan = wasm_hook
        .build_posting_plan(&PostingContext {
            tenant_ctx: ctx.clone(),
            document_id: doc_id.clone(),
            doc_kind: "enterprise.sales_order".to_owned(),
            economic_date: econ_date,
            payload: json!({"totalMinor": 20000, "currency": "RUB"}),
        })
        .await?;
    assert_eq!(plan.accumulation_deltas.len(), 1);
    assert_eq!(
        plan.accumulation_deltas[0]
            .money_deltas
            .get("amount")
            .map(|m| m.minor),
        Some(1000)
    );

    let tx_mgr = state
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn DomainTxManagerPort>()
        .ok_or("missing DomainTxManagerPort")?;
    let _tx_receipt = tx_mgr
        .commit_atomic(
            &ctx,
            PostingTransaction {
                accumulation_deltas: vec![(doc_id, econ_date, plan.accumulation_deltas)],
                ..PostingTransaction::default()
            },
        )
        .await?;
    drop(tx_mgr);

    // Point 4: Infinite loop command hits Wasmtime fuel limit -> RFC 9457 ProblemDetails.
    let spin_err = match state
        .sdk_runtime
        .host
        .command_bus()
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "wasm.bonus.spin".to_owned(),
                payload: json!({}),
                idempotency_key: "wasm-spin-idemp-00001".to_owned(),
            },
        )
        .await
    {
        Ok(_) => return Err("expected fuel exhaustion ProblemDetails".into()),
        Err(e) => e,
    };
    assert_eq!(spin_err.status, 422);
    assert_eq!(spin_err.code, WASM_FUEL_EXHAUSTED_CODE);

    // Point 5: SECURITY_REVOKED instantly blocks execution (command & posting hook).
    state.sdk_runtime.apply_module_epoch(
        &org_id,
        ModuleEpochRecord {
            module_id: ModuleId::parse("vendor.wasm_bonus_hook")?,
            generation: 2,
            status: ModuleEpochStatus::SecurityRevoked,
        },
        &state.ws_hub,
    );
    let rev_cmd_err = match state
        .sdk_runtime
        .host
        .command_bus()
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "wasm.bonus.ping".to_owned(),
                payload: json!({}),
                idempotency_key: "wasm-ping-after-revoke".to_owned(),
            },
        )
        .await
    {
        Ok(_) => return Err("expected revoked error on command".into()),
        Err(e) => e,
    };
    assert_eq!(rev_cmd_err.status, 403);
    assert_eq!(rev_cmd_err.code, WASM_MODULE_REVOKED_CODE);

    let rev_hook_err = match wasm_hook
        .build_posting_plan(&PostingContext {
            tenant_ctx: ctx.clone(),
            document_id: DocumentId::generate(),
            doc_kind: "enterprise.sales_order".to_owned(),
            economic_date: econ_date,
            payload: json!({"totalMinor": 10000, "currency": "RUB"}),
        })
        .await
    {
        Ok(_) => return Err("expected revoked error on posting hook".into()),
        Err(e) => e,
    };
    assert_eq!(rev_hook_err.status, 403);
    assert_eq!(rev_hook_err.code, WASM_MODULE_REVOKED_CODE);

    // Point 2b: Cold restart disk SQLite DB and verify persisted balance = 1000.
    drop(hooks);
    drop(state);
    drop(host);
    let (_host2, bundle2) = open_disk_sqlite(&db_path)?;
    let di2 = aifina_sdk::erp_sdk_runtime::ServiceContainer::new();
    bundle2.register_into(&di2)?;
    let accum = di2
        .resolve::<dyn AccumulationRegisterPort>()
        .ok_or("missing AccumulationRegisterPort after restart")?;
    let balances = accum
        .query_balances(
            &ctx,
            AccumulationBalanceQuery {
                register_key: "wasm.bonus_accrual".to_owned(),
                as_of: econ_date,
                dimension_filter: BTreeMap::new(),
            },
        )
        .await?;
    assert_eq!(balances.len(), 1);
    assert_eq!(
        balances[0].money_balances.get("amount").map(|m| m.minor),
        Some(1000)
    );

    Ok(())
}

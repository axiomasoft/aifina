//! Unified Rust Cloud / On-Prem server binary (`aifina-server`) over `aifina-api`,
//! configured with `enable_migrations = false`, `>= 4 MiB` Tokio worker thread stack size
//! (Material #24 §3.3), and cross-platform [`GracefulShutdown`].

#![forbid(unsafe_code)]

mod lan_hub;
use lan_hub::LocalLanAuthorityAdapter;
use std::net::SocketAddr;
use std::sync::Arc;

#[path = "workers/studio_index_worker.rs"]
mod studio_index_worker;
use aifina_api::workers::credit_lease_recovery::{
    DEFAULT_CREDIT_LEASE_SWEEP_INTERVAL, spawn_credit_lease_recovery_worker,
};
use aifina_api::workers::crypto_shredding_scheduler::{
    DEFAULT_SCHEDULER_SWEEP_INTERVAL, spawn_crypto_shredding_scheduler,
};
use aifina_api::workers::finbridge::start_finbridge;
use aifina_api::{ApiConfig, ApiState, PgServerConfig, build_canonical_openapi_jcs, build_router};
use aifina_server::composition::{ComposedPlatform, CompositionConfig};
use aifina_server::shutdown::{GracefulShutdown, wait_for_os_shutdown_signal};
use aifina_wasm_host::{DeploymentProfile, OS_WORKER_STACK_BYTES, WasmHostRuntime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod healthcheck_tests;

fn bind_addr() -> Result<SocketAddr, std::net::AddrParseError> {
    let default = if lan_hub::home().is_some() {
        "0.0.0.0:8443"
    } else {
        "127.0.0.1:8080"
    };
    std::env::var("AIFINA_BIND_ADDR")
        .unwrap_or_else(|_| default.to_owned())
        .parse()
}

async fn healthcheck(port: u16) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(home) = lan_hub::home() {
        return LocalLanAuthorityAdapter::load(home)?
            .healthcheck(port)
            .await;
    }
    let status = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(3))
        .build()?
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await?
        .status();
    if status != reqwest::StatusCode::OK {
        return Err(format!("GET /healthz returned {status}").into());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--lan-identity")
    {
        return lan_hub::initialize();
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--healthcheck")
    {
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(healthcheck(bind_addr()?.port()));
    }

    aifina_core::ensure_product_catalog_registered();
    if std::env::args().any(|arg| arg == "--dump-openapi") {
        let jcs = build_canonical_openapi_jcs();
        println!("{jcs}");
        return Ok(());
    }

    let logs = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .json();
    if lan_hub::home().is_some() {
        // Keep the installer's signed receipt separate from diagnostic output.
        logs.with_writer(std::io::stderr).init();
    } else {
        logs.init();
    }

    // Material #24 §3.3: OS worker thread stack MUST be >= 4 MiB for Wasmtime spawn_blocking.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(OS_WORKER_STACK_BYTES)
        .build()?;

    runtime.block_on(run_server())
}

async fn run_server() -> Result<(), Box<dyn std::error::Error>> {
    let bind_addr = bind_addr()?;

    let wasm_runtime = Arc::new(WasmHostRuntime::new(
        DeploymentProfile::CloudPod4vCpu,
        false,
    )?);

    let ws_shutdown = CancellationToken::new();
    let config = ApiConfig {
        enable_migrations: false,
        ..ApiConfig::default()
    };
    let hub = lan_hub::home()
        .map(LocalLanAuthorityAdapter::load)
        .transpose()?;
    let arg = std::env::args().nth(1);
    let install = matches!(arg.as_deref(), Some("--lan-provision" | "--lan-activate"));
    let mut created = false;
    let pg_config = if let Some(hub) = &hub {
        if arg.as_deref() == Some("--lan-provision") {
            created = hub.provision().await?;
        }
        hub.config()?
    } else {
        if install {
            return Err("missing AIFINA_LAN_HOME".into());
        }
        PgServerConfig::from_env()
            .map_err(|p| format!("invalid server configuration ({})", p.code))?
    };
    let default_pod_id = pg_config.default_pod_id.clone();
    let composed = ComposedPlatform::compose(&CompositionConfig::from_env())
        .map_err(|p| format!("composition root failed ({})", p.code))?;
    tracing::info!(
        active_packs = ?composed.active_packs,
        edo_operators = ?composed.edo.registered_codes(),
        bank_providers = ?composed.bank.provider_codes(),
        submission_gateways = ?composed.submission.codes(),
        "composed platform transport registries"
    );
    let runtime = ApiState::new_production_pg_with_upload(
        config,
        pg_config,
        ws_shutdown,
        composed.attachment_upload(),
    )
    .await
    .map_err(|p| format!("production bootstrap failed ({})", p.code))?;
    let mut state = composed.apply(runtime);
    if let Some(hub) = &hub {
        hub.configure(&mut state)?;
    }
    let state = Arc::new(state);

    // Blocker 5 root invariant: Unconditionally run external authority boot admission for ALL
    // hosted organizations (plus any explicitly pinned AIFINA_BOOT_AUTHORITY_ORG_ID) strictly
    // BEFORE opening the HTTP listener or starting background workers — ZERO silent skips!
    // A clock before the epoch must stop the boot: time 0 would make every expiry look unreached.
    let now_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| format!("system clock is before the Unix epoch: {e}"))?
            .as_millis(),
    )
    .map_err(|e| format!("system clock out of range: {e}"))?;
    // Only the first installation may initialize a missing external destruction history.
    if created {
        state.pii_vault.checkpoint_worm_history(now_ms)?;
    }
    let verified_count = state
        .verify_all_hosted_orgs_on_boot(default_pod_id.as_deref(), now_ms)
        .await
        .map_err(|p| format!("runtime authority boot fence ({})", p.code))?;
    tracing::info!(
        verified_count,
        "authority boot admission passed for hosted orgs"
    );

    if let Some(router) = state.placement_router.as_deref() {
        let hydrated_roles = aifina_api::authz_runtime::hydrate_authz_from_pg(
            &state.authz,
            router,
            default_pod_id.as_deref(),
        )
        .await
        .map_err(|p| format!("authz boot hydration failed ({}: {})", p.code, p.detail))?;
        tracing::info!(
            hydrated_roles,
            "hydrated active authz role assignments from PostgreSQL"
        );
    }

    if let Some(hub) = &hub {
        if verified_count != 1 {
            return Err("expected one local placement".into());
        }
        hub.admit(&state, install).await?;
        if install {
            return Ok(());
        }
    }
    if let Some(ref lic_store) = state.entitlement_store {
        if let (Some(pod_id), Some(router)) =
            (default_pod_id.as_deref(), state.placement_router.as_ref())
            && let Some(rw_pool) = router.rw_pool_for_pod(pod_id)
        {
            let synced = aifina_store_pg::licensing::state_cp::sync_cp_outbox_to_pod(
                lic_store,
                pod_id,
                &rw_pool,
                now_ms / 1000,
            )
            .await
            .map_err(|p| format!("licensing boot CP outbox sync failed ({})", p.code))?;
            if synced > 0 {
                tracing::info!(
                    synced,
                    pod_id,
                    "applied pending CP entitlement outbox envelopes on boot"
                );
            }
        }
        let released = lic_store
            .expire_release_stale_credit_leases()
            .await
            .map_err(|p| {
                format!(
                    "initial ControLLM credit lease recovery failed ({}: {})",
                    p.code, p.detail
                )
            })?;
        if released > 0 {
            tracing::info!(
                released,
                "reclaimed expired ControLLM credit leases on startup"
            );
        }
    }

    if let Ok(org_raw) = std::env::var("AIFINA_BOOT_AUTHORITY_ORG_ID") {
        let org_id = aifina_core::OrgId::parse(org_raw.trim())
            .map_err(|e| format!("invalid AIFINA_BOOT_AUTHORITY_ORG_ID `{org_raw}`: {e}"))?;
        let router = state
            .placement_router
            .as_ref()
            .ok_or("placement router missing during explicit boot authority check")?;
        let route = router
            .resolve(org_id.as_str())
            .await
            .map_err(|e| format!("boot route resolution failed for `{org_id}`: {e}"))?;
        let boot_ctx = aifina_core::TenantCtx {
            tenant_id: state.default_tenant_id.clone(),
            org_id,
            actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: aifina_core::ActorKind::Service,
            session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "sys.worker".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        state
            .verify_authority_boot_admission(&boot_ctx, route.placement_epoch, None, now_ms)
            .await
            .map_err(|p| format!("runtime authority boot fence ({})", p.code))?;
    }
    serve_admitted(
        hub,
        state,
        wasm_runtime,
        default_pod_id,
        TcpListener::bind(bind_addr).await?,
        wait_for_os_shutdown_signal(),
    )
    .await
}

async fn serve_admitted(
    hub: Option<LocalLanAuthorityAdapter>,
    state: Arc<ApiState>,
    wasm_runtime: Arc<WasmHostRuntime>,
    default_pod_id: Option<String>,
    listener: TcpListener,
    shutdown_signal: impl Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = build_router(Arc::clone(&state));
    let (tls, app) = if let Some(hub) = hub {
        let (tls, lan) = hub.transport(state.clone())?;
        (Some(tls), app.merge(lan))
    } else {
        (None, app)
    };
    let local_addr = listener.local_addr()?;
    tracing::info!(%local_addr, enable_migrations = false, "aifina-server listening");

    let shutdown = GracefulShutdown::production();
    let http_stop = shutdown.http_shutdown_token();
    let scheduler_stop = shutdown.http_shutdown_token();
    let credit_stop = shutdown.http_shutdown_token();
    // Major 6: Wire the production retention-expiry scheduler worker strictly AFTER boot
    // authority and WORM destruction replay pass, tied to GracefulShutdown.
    let finbridge_handle = start_finbridge(state.clone(), shutdown.http_shutdown_token()).await;
    let scheduler_handle = spawn_crypto_shredding_scheduler(
        Arc::clone(&state),
        scheduler_stop,
        DEFAULT_SCHEDULER_SWEEP_INTERVAL,
    );
    let index_handle = studio_index_worker::spawn(
        Arc::clone(&state),
        default_pod_id.clone(),
        shutdown.http_shutdown_token(),
    );
    let rollup_handle = aifina_api::workers::rollup_worker::spawn(
        Arc::clone(&state),
        default_pod_id,
        shutdown.http_shutdown_token(),
    );
    let credit_worker_handle = spawn_credit_lease_recovery_worker(
        Arc::clone(&state),
        credit_stop,
        DEFAULT_CREDIT_LEASE_SWEEP_INTERVAL,
    );

    let server_handle = tokio::spawn(async move {
        let stop = http_stop.cancelled_owned();
        if let Some(tls) = tls {
            let listener = lan_hub::TlsListener(listener, tls, Default::default());
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(stop)
                .await;
        } else {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(stop)
                .await;
        }
    });

    shutdown_signal.await;
    tracing::info!("OS shutdown signal received; initiating 5-phase GracefulShutdown");

    let wasm_for_close = Arc::clone(&wasm_runtime);
    let phases = shutdown
        .execute_ordered_shutdown(
            &state,
            async move {
                let _ = finbridge_handle.await;
                let _ = server_handle.await;
                let _ = scheduler_handle.await;
                let _ = credit_worker_handle.await;
                let _ = rollup_handle.await;
                let _ = index_handle.await;
            },
            move || {
                wasm_for_close.release_idle_pool_memory();
            },
        )
        .await;
    tracing::info!(?phases, "aifina-server shutdown complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn finbridge_boot_with_empty_registry_cancels_and_joins() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let state = Arc::new(ApiState::new(
            ApiConfig::default(),
            CancellationToken::new(),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = async {
            let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(b"GET /readyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        };
        let wasm = WasmHostRuntime::new(DeploymentProfile::CloudPod4vCpu, false).unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            serve_admitted(
                None,
                state.clone(),
                Arc::new(wasm),
                None,
                listener,
                shutdown,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!state.is_ready());
    }
}

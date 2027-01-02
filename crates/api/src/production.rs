//! Production PostgreSQL runtime bootstrap (`PgServerConfig`, `ApiState::new_production_pg`).
//!
//! Zero `InMemory*` adapters, zero hardcoded cryptographic seeds, zero permissive fallbacks.
//! Verification nodes load strictly public verifying keys (`.axlic` + optional `Tariffler`);
//! issuer nodes additionally require an external issuer Ed25519 signing key file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_licensing::{AxlicIssuerService, probe_local_hw_traits};
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_store_pg::{
    CpRuntimeAuthorityIssuer, DataPlanePoolFactory, ExternalAuthorityAnchor, PerOrgTokenBucket,
    PgCommandBus, PgEntitlementStore, PgHandoverTarifflerSnapshotProvider, PgLicensingConfig,
    PgSemanticQuery, PlacementRouter, PoolFactoryConfig, PoolProfile,
};
use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;
use tokio_util::sync::CancellationToken;

use crate::partner_runtime::{load_partner_assertion_keys, spawn_pg_partner_invalidation_listener};
use crate::pii_vault_runtime::{PiiVaultRuntime, load_or_init_external_signing_key};
use crate::router::{ApiConfig, ApiState};

pub(crate) mod catering;
mod config;
pub(crate) mod sibling;
pub mod sibling_write_guard;
pub use aifina_store_sqlite::engines::edo_sync_worker::AttachmentUpload;
use config::load_verifying_key_ring;
pub use config::{OidcServerConfig, PgServerConfig};
pub use sibling::{DelegatedReadGrant, GrantVersionMeta};
pub use sibling_write_guard::{
    BackgroundAuthorProfile, LeaderMode, LiveSeatLease, SiblingWriteGuardState,
    WriteAdmissionRequest,
};

impl ApiState {
    /// Production fail-closed server constructor wiring PostgreSQL Control Plane,
    /// [`PlacementRouter`], isolated [`WorkerPool`], [`PerOrgTokenBucket`],
    /// [`PgEntitlementStore`], [`PgCommandBus`], and [`PgSemanticQuery`].
    pub async fn new_production_pg(
        config: ApiConfig,
        pg_config: PgServerConfig,
        shutdown_token: CancellationToken,
    ) -> Result<Self, ProblemDetails> {
        Self::new_production_pg_with_upload(config, pg_config, shutdown_token, None).await
    }

    /// Build the same hosted runtime with the deployment's optional attachment transport.
    /// The callback is installed before sharing the mailbox configuration with any worker.
    pub async fn new_production_pg_with_upload(
        config: ApiConfig,
        pg_config: PgServerConfig,
        shutdown_token: CancellationToken,
        upload: Option<AttachmentUpload>,
    ) -> Result<Self, ProblemDetails> {
        if config.enable_migrations {
            return Err(ProblemDetails::from_code(
                "aifina.infra.migrations_forbidden",
                "HTTP server runtime cannot start with migrations enabled",
            ));
        }

        // Fail closed BEFORE touching DB if required keys / schema are missing or invalid.
        let payroll_egress = pg_config
            .payroll_egress_config_path
            .as_deref()
            .map(crate::adapters::payroll_egress::PayrollGateway::open)
            .transpose()?;
        let cp_auth_key_path = pg_config
            .cp_authority_signing_key_path
            .as_ref()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "production PG server requires cp_authority_signing_key_path (zero hardcoded keys)",
                )
                .with_status(503)
            })?;
        let cp_issuer_sk =
            load_or_init_external_signing_key(cp_auth_key_path, false).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!(
                        "CP authority signing key error: {}",
                        e.to_problem_details().detail
                    ),
                )
                .with_status(503)
            })?;
        let cp_key_id = pg_config
            .cp_authority_key_id
            .clone()
            .unwrap_or_else(|| "cp_boot_verifier".to_owned());

        let (partner_signer, partner_verifier) = load_partner_assertion_keys(
            pg_config.partner_assertion_signing_key_path.as_ref(),
            pg_config.partner_assertion_key_id.as_deref(),
            pg_config.partner_assertion_verifying_keys_path.as_ref(),
            pg_config.partner_assertion_verifying_keys_json.as_deref(),
            &cp_key_id,
        )?;

        let axlic_verifying_keys = load_verifying_key_ring(
            pg_config.axlic_verifying_keys_path.as_ref(),
            pg_config.axlic_verifying_keys_json.as_deref(),
            "axlic_verifying_keys",
        )?;
        let custom_schema_json = if let Some(ref sp) = pg_config.axlic_schema_path {
            Some(std::fs::read_to_string(sp).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!("failed to read axlic_schema_path `{}`: {e}", sp.display()),
                )
                .with_status(503)
            })?)
        } else {
            None
        };

        let axlic_issuer = match (
            pg_config.axlic_issuer_signing_key_path.as_ref(),
            pg_config.tariffler_verifying_keys_path.as_ref(),
        ) {
            (Some(sk_path), Some(tariffler_path)) => {
                let isk = load_or_init_external_signing_key(sk_path, false)
                    .map_err(|e| e.to_problem_details())?;
                let trf_ring = load_verifying_key_ring(
                    Some(tariffler_path),
                    None,
                    "tariffler_verifying_keys",
                )?;
                let key_id = pg_config
                    .axlic_issuer_key_id
                    .clone()
                    .unwrap_or_else(|| "axioma-lic-ed25519-2026-q4".to_owned());
                Some(Arc::new(AxlicIssuerService::new(key_id, isk, trf_ring)))
            }
            (None, None) => None,
            _ => {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "issuer nodes require BOTH axlic_issuer_signing_key_path and tariffler_verifying_keys_path",
                )
                .with_status(503));
            }
        };

        let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg_config.cp_dsn,
            profile: PoolProfile::ControlPlaneRuntime,
            max_connections: 16,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| e.to_problem_details())?;

        let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
        let pod_id_opt = pg_config.default_pod_id.clone();
        if let (Some(pod_id), Some(rw_dsn)) =
            (pg_config.default_pod_id, pg_config.default_pod_rw_dsn)
        {
            let ro_dsn = pg_config
                .default_pod_ro_dsn
                .unwrap_or_else(|| rw_dsn.clone());
            let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
                dsn: rw_dsn,
                profile: PoolProfile::HttpOltp,
                max_connections: 48,
                acquire_timeout_ms: 2_000,
                enable_migrations: false,
            })
            .await
            .map_err(|e| e.to_problem_details())?;
            let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
                dsn: ro_dsn,
                profile: PoolProfile::ReadOnlyStandby,
                max_connections: 32,
                acquire_timeout_ms: 1_500,
                enable_migrations: false,
            })
            .await
            .map_err(|e| e.to_problem_details())?;
            router.register_pod_pools(pod_id, rw_pool, ro_pool);
        }

        let worker_pool = if let Some(worker_dsn) = pg_config.default_pod_worker_dsn {
            let wp = DataPlanePoolFactory::connect_worker(&worker_dsn, 8, 5_000)
                .await
                .map_err(|e| e.to_problem_details())?;
            if let Some(ref pod_id) = pod_id_opt {
                router.register_pod_worker_pool(pod_id.clone(), wp.clone());
            }
            Some(wp)
        } else {
            None
        };

        if let (Some(pod_id), Some(mig_dsn)) = (pod_id_opt, pg_config.default_pod_migrator_dsn) {
            let mig_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
                dsn: mig_dsn,
                profile: PoolProfile::DirectMigrator,
                max_connections: 4,
                acquire_timeout_ms: 3_000,
                enable_migrations: false,
            })
            .await
            .map_err(|e| e.to_problem_details())?;
            router.register_pod_migrator_pool(pod_id, mig_pool);
        }

        let resolved_hw_traits = pg_config
            .local_hw_traits
            .unwrap_or_else(probe_local_hw_traits);
        let mut entitlement_store = PgEntitlementStore::try_new(
            Arc::clone(&router),
            Some(cp_pool.clone()),
            PgLicensingConfig {
                verifying_keys: axlic_verifying_keys,
                custom_schema_json,
                local_instance_id: pg_config.local_instance_id,
                local_hw_traits: Some(resolved_hw_traits),
            },
        )?;
        if let Some(dsn) = pg_config.cp_entitlement_applier_dsn {
            let p = DataPlanePoolFactory::connect_cp_entitlement_applier(&dsn, 8, 2_000).await;
            entitlement_store =
                entitlement_store.with_applier_pool(p.map_err(|e| e.to_problem_details())?);
        }
        let entitlement_store = Arc::new(entitlement_store);

        let keyring_path = pg_config.pii_retention_keyring_path.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "production PG server requires persistent external pii_retention_keyring_path",
            )
            .with_status(503)
        })?;
        let db_data_dir = pg_config
            .pii_db_data_dir
            .unwrap_or_else(|| PathBuf::from("/var/lib/postgresql"));
        let persistent_kr =
            FileExternalRetentionKeyring::open_outside_db_dir(keyring_path, &db_data_dir).map_err(
                |e| {
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        format!("external keyring error: {e}"),
                    )
                    .with_status(503)
                },
            )?;
        let pii_vault = Arc::new(PiiVaultRuntime::new_pg_routed_with_keyring(
            Arc::clone(&router),
            Arc::new(persistent_kr),
        ));

        let admission = Arc::new(PerOrgTokenBucket::new());
        let payroll_handler = crate::adapters::month_close::build_payroll_handler(
            &cp_issuer_sk.to_bytes(),
            payroll_egress.map(|p| Arc::new(p) as Arc<dyn aifina_ports::EgressPort>),
        );
        let command_bus: Arc<dyn CommandBus> = Arc::new(
            PgCommandBus::new_pre_admitted(Arc::clone(&router), Arc::clone(&admission))
                .with_entitlement_store(Arc::clone(&entitlement_store))
                .with_migration_keyring(pii_vault.keyring())
                .with_registry(crate::copilots::legal_registry::configured(None)?)
                .with_payroll_handler(payroll_handler),
        );
        let semantic_query: Arc<dyn SemanticQuery> =
            Arc::new(PgSemanticQuery::new(Arc::clone(&router)));

        let bank = std::env::var_os("AIFINA_BANK_CONFIG")
            .map(|p| {
                crate::routes::bank_runtime::BankRuntime::open(
                    std::path::Path::new(&p),
                    aifina_store_pg::treasury::PgBankStore(router.clone(), admission.clone()),
                )
            })
            .transpose()?;
        let edo = std::env::var_os("AIFINA_EDO_CONFIG")
            .map(|p| {
                crate::routes::edo::open(
                    std::path::Path::new(&p),
                    aifina_store_pg::edo_repo::PgEdoStore(router.clone(), admission.clone()),
                    upload,
                )
            })
            .transpose()?;
        let archive_bus = PgCommandBus::new(router.clone(), admission.clone())
            .with_entitlement_store(entitlement_store.clone());
        let mut state = Self::assemble_pg_state(
            config,
            router,
            admission,
            command_bus,
            semantic_query,
            pii_vault,
            worker_pool,
            Some(entitlement_store),
            axlic_issuer,
            true,
            shutdown_token.clone(),
        );
        state.verify_sdk_storage_ready().await?;
        if let Some(path) = std::env::var_os("AIFINA_UKEP_CONFIG") {
            crate::routes::ukep::open(std::path::Path::new(&path), &mut state)?;
        }
        state.oidc_jwks = Arc::new(crate::oidc_jwks::Ed25519JwksVerifier::from_config(
            pg_config.oidc,
        )?);
        state.configure_sibling_pg(&cp_pool).await?;
        state.edo = edo;
        state.bank = bank;
        state.assistant =
            crate::copilots::assistant_provider::AssistantHost::configured()?.map(Arc::new);
        state.partner_assertion_signer = Some(partner_signer);
        state.partner_assertion_verifier = Arc::new(tokio::sync::RwLock::new(partner_verifier));
        state.partner_handover_snapshot_provider = Some(Arc::new(
            PgHandoverTarifflerSnapshotProvider::new(cp_pool.clone()),
        ));

        let operator_configured = pg_config.pii_operator.is_some();
        if let Some(op) = pg_config.pii_operator {
            state
                .pii_vault
                .configure_operator(op, None)
                .map_err(|e| e.to_problem_details())?;
        }
        if let Some(signers_path) = pg_config.pii_signers_config_path {
            state
                .pii_vault
                .load_responsible_signers_from_file(&signers_path)
                .map_err(|e| e.to_problem_details())?;
        } else if operator_configured {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "RKN-179 operator is configured without pii_signers_config_path",
            )
            .with_status(503));
        }
        if let Some(mandates_path) = pg_config.pii_retention_mandates_path {
            state
                .pii_vault
                .configure_and_load_retention_mandates_file(mandates_path)
                .map_err(|e| e.to_problem_details())?;
        }
        if let Some(worm_path) = pg_config.pii_worm_history_path {
            let key_path = pg_config
                .pii_worm_signing_key_path
                .unwrap_or_else(|| worm_path.with_extension("signing.key"));
            let worm_sk = load_or_init_external_signing_key(&key_path, true)
                .map_err(|e| e.to_problem_details())?;
            state
                .pii_vault
                .configure_worm_history_file(worm_path, worm_sk);
        }

        let mut trusted = BTreeMap::new();
        trusted.insert(cp_key_id.clone(), cp_issuer_sk.verifying_key());
        let cp_anchor: Arc<dyn ExternalAuthorityAnchor> = Arc::new(CpRuntimeAuthorityIssuer::new(
            cp_pool.clone(),
            cp_key_id,
            cp_issuer_sk,
            trusted.clone(),
        ));
        state.configure_authority_anchor(cp_anchor, trusted);
        state.enable_authority_enforcement(true);

        let stop = shutdown_token.clone();
        crate::router::bff_auth::spawn_auth_epoch_listener(&state, cp_pool.clone(), stop).await?;

        if let Some(ref epoch_repo) = state.partner_epoch_repo {
            use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
            let revisions = epoch_repo
                .load_trusted_revision()
                .await
                .map_err(|e| e.to_problem_details())?;
            let now_ms = jiff::Timestamp::now().as_millisecond();
            state
                .partner_epoch_cache
                .seed_trusted_revision(revisions, now_ms);
            spawn_pg_partner_invalidation_listener(
                cp_pool,
                Arc::clone(&state.partner_epoch_cache),
                Arc::clone(&state.ws_hub),
                Arc::clone(epoch_repo),
                Arc::clone(&state.partner_signal_delivery_paused),
                shutdown_token.clone(),
            )
            .await?;
        }

        crate::workers::archive::start(archive_bus, shutdown_token)?;
        Ok(state)
    }
}

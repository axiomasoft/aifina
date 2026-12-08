//! Production PostgreSQL runtime bootstrap (`PgServerConfig`, `ApiState::new_production_pg`).
//!
//! Zero `InMemory*` adapters, zero hardcoded cryptographic seeds, zero permissive fallbacks.
//! Verification nodes load strictly public verifying keys (`.axlic` + optional `Tariffler`);
//! issuer nodes additionally require an external issuer Ed25519 signing key file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_licensing::{
    AxlicIssuerService, HwTraitKind, TrustedKeyRing, parse_hw_traits_json, probe_local_hw_traits,
};
use aifina_org::pii_vault::Rkn179EntityDetails;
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

/// Fail-closed PostgreSQL runtime configuration for production [`ApiState::new_production_pg`].
#[derive(Debug, Clone)]
pub struct PgServerConfig {
    /// Control Plane PostgreSQL 19 DSN (`aifina_cp_runtime`).
    pub cp_dsn: String,
    /// Optional pre-warmed Data Plane pod ID.
    pub default_pod_id: Option<String>,
    /// Optional pre-warmed Data Plane RW Odyssey DSN (`aifina_runtime`).
    pub default_pod_rw_dsn: Option<String>,
    /// Optional pre-warmed Data Plane RO Odyssey/standby DSN (`aifina_runtime`).
    pub default_pod_ro_dsn: Option<String>,
    /// Optional isolated Data Plane background worker DSN (`aifina_worker`, `PoolProfile::BackgroundWorker`).
    pub default_pod_worker_dsn: Option<String>,
    /// Optional privileged Data Plane migrator/authority DSN (`aifina_migrator`, `PoolProfile::DirectMigrator`).
    pub default_pod_migrator_dsn: Option<String>,
    /// Persistent external 152-FZ PII retention keyring path (MUST reside strictly outside DB data dir).
    pub pii_retention_keyring_path: Option<PathBuf>,
    /// Database data directory path used to enforce physical isolation of `pii_retention_keyring_path`.
    pub pii_db_data_dir: Option<PathBuf>,
    /// Persistent external Ed25519-signed WORM destruction history path.
    pub pii_worm_history_path: Option<PathBuf>,
    /// Persistent external Ed25519 signing key file (`0o600`) for WORM history signatures.
    pub pii_worm_signing_key_path: Option<PathBuf>,
    /// Deployment-specific RKN Order 179 operator legal entity details.
    pub pii_operator: Option<Rkn179EntityDetails>,
    /// Persistent JSON config file listing registered RKN-179 responsible signers.
    pub pii_signers_config_path: Option<PathBuf>,
    /// Persistent JSON file storing Ed25519-signed `ScheduledRetentionMandate` records.
    pub pii_retention_mandates_path: Option<PathBuf>,
    /// Mandatory external Control Plane runtime authority Ed25519 signing key path (`0o600`).
    pub cp_authority_signing_key_path: Option<PathBuf>,
    /// Key identifier for CP runtime authority signatures (`cp_boot_verifier` when omitted).
    pub cp_authority_key_id: Option<String>,
    /// Mandatory `.axlic` trusted public verifying key ring JSON file (`keyId -> base64 pubkey`).
    pub axlic_verifying_keys_path: Option<PathBuf>,
    /// Inline JSON alternative to `axlic_verifying_keys_path` (`{"keys": {"keyId": "<b64>"}}`).
    pub axlic_verifying_keys_json: Option<String>,
    /// Optional custom Draft 2020-12 `.axlic` JSON schema path (overrides embedded schema when set).
    pub axlic_schema_path: Option<PathBuf>,
    /// Optional local instance ULID (`inst_...`) for `standalone_solo` / `onprem_enterprise`.
    pub local_instance_id: Option<String>,
    /// Optional explicit local `3-of-5` hardware traits (defaults to real host probe when `None`).
    pub local_hw_traits: Option<BTreeMap<HwTraitKind, String>>,
    /// Optional `.axlic` single-signer Ed25519 key path (issuer nodes ONLY; absent on verifier nodes).
    pub axlic_issuer_signing_key_path: Option<PathBuf>,
    /// Key ID matching `axlic_issuer_signing_key_path` (`axioma-lic-ed25519-YYYY-qN`).
    pub axlic_issuer_key_id: Option<String>,
    /// `Tariffler` public verifying key ring JSON path (required whenever `axlic_issuer_signing_key_path` is set).
    pub tariffler_verifying_keys_path: Option<PathBuf>,
    /// Mandatory dedicated Ed25519 signing key file (`0o600`) for partner context-switch assertions (`P2.7`).
    pub partner_assertion_signing_key_path: Option<PathBuf>,
    /// Dedicated key ID for partner context-switch assertions (distinct from `cp_authority_key_id`).
    pub partner_assertion_key_id: Option<String>,
    /// Optional additional trusted public verifying key ring JSON file for partner assertions (key rotation).
    pub partner_assertion_verifying_keys_path: Option<PathBuf>,
    /// Optional inline JSON alternative to `partner_assertion_verifying_keys_path`.
    pub partner_assertion_verifying_keys_json: Option<String>,
}

impl PgServerConfig {
    /// Loads mandatory PostgreSQL runtime configuration from environment variables,
    /// failing closed when required DB, keyring, CP authority, or `.axlic` keys are missing.
    pub fn from_env() -> Result<Self, ProblemDetails> {
        if let Ok(mig) = std::env::var("AIFINA_ENABLE_MIGRATIONS")
            && (mig.eq_ignore_ascii_case("true") || mig == "1")
        {
            return Err(ProblemDetails::from_code(
                "aifina.infra.migrations_forbidden",
                "AIFINA_ENABLE_MIGRATIONS must never be enabled on HTTP server nodes",
            ));
        }

        let opt_var = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let req_var = |k: &str, desc: &str| {
            opt_var(k).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!("missing mandatory `{k}` for {desc}"),
                )
                .with_status(503)
            })
        };

        let cp_dsn = req_var("AIFINA_CP_PG_DSN", "production Control Plane startup")?;
        let pii_retention_keyring_path = PathBuf::from(req_var(
            "AIFINA_PII_RETENTION_KEYRING_PATH",
            "persistent 152-FZ external keyring",
        )?);
        let cp_authority_signing_key_path = PathBuf::from(req_var(
            "AIFINA_CP_AUTHORITY_SIGNING_KEY_PATH",
            "CP runtime authority signing key",
        )?);
        let partner_assertion_signing_key_path = PathBuf::from(req_var(
            "AIFINA_PARTNER_ASSERTION_SIGNING_KEY_PATH",
            "dedicated partner context-switch assertion signing key",
        )?);

        let axlic_verifying_keys_path =
            opt_var("AIFINA_AXLIC_VERIFYING_KEYS_PATH").map(PathBuf::from);
        let axlic_verifying_keys_json = opt_var("AIFINA_AXLIC_VERIFYING_KEYS_JSON");
        if axlic_verifying_keys_path.is_none() && axlic_verifying_keys_json.is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "missing mandatory AIFINA_AXLIC_VERIFYING_KEYS_PATH or AIFINA_AXLIC_VERIFYING_KEYS_JSON",
            )
            .with_status(503));
        }

        let pii_operator = match (
            opt_var("AIFINA_RKN179_OPERATOR_LEGAL_NAME"),
            opt_var("AIFINA_RKN179_OPERATOR_INN"),
            opt_var("AIFINA_RKN179_OPERATOR_ADDRESS"),
        ) {
            (Some(legal_name), Some(inn), Some(address)) => Some(Rkn179EntityDetails {
                legal_name,
                inn,
                address,
            }),
            (None, None, None) => None,
            _ => {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "incomplete RKN-179 operator env vars",
                )
                .with_status(503));
            }
        };

        let local_hw_traits = if let Some(p) = opt_var("AIFINA_HW_TRAITS_PATH") {
            let raw = std::fs::read_to_string(&p).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!("failed to read AIFINA_HW_TRAITS_PATH `{p}`: {e}"),
                )
                .with_status(503)
            })?;
            Some(parse_hw_traits_json(&raw)?)
        } else if let Some(raw) = opt_var("AIFINA_HW_TRAITS_JSON") {
            Some(parse_hw_traits_json(&raw)?)
        } else {
            None
        };

        Ok(Self {
            cp_dsn,
            default_pod_id: opt_var("AIFINA_DP_POD_ID"),
            default_pod_rw_dsn: opt_var("AIFINA_DP_RW_DSN"),
            default_pod_ro_dsn: opt_var("AIFINA_DP_RO_DSN"),
            default_pod_worker_dsn: opt_var("AIFINA_DP_WORKER_DSN"),
            default_pod_migrator_dsn: opt_var("AIFINA_DP_MIGRATOR_DSN"),
            pii_retention_keyring_path: Some(pii_retention_keyring_path),
            pii_db_data_dir: opt_var("AIFINA_PG_DATA_DIR").map(PathBuf::from),
            pii_worm_history_path: opt_var("AIFINA_PII_WORM_HISTORY_PATH").map(PathBuf::from),
            pii_worm_signing_key_path: opt_var("AIFINA_PII_WORM_SIGNING_KEY_PATH")
                .map(PathBuf::from),
            pii_operator,
            pii_signers_config_path: opt_var("AIFINA_PII_SIGNERS_CONFIG_PATH").map(PathBuf::from),
            pii_retention_mandates_path: opt_var("AIFINA_PII_RETENTION_MANDATES_PATH")
                .map(PathBuf::from),
            cp_authority_signing_key_path: Some(cp_authority_signing_key_path),
            cp_authority_key_id: opt_var("AIFINA_CP_AUTHORITY_KEY_ID"),
            axlic_verifying_keys_path,
            axlic_verifying_keys_json,
            axlic_schema_path: opt_var("AIFINA_AXLIC_SCHEMA_PATH").map(PathBuf::from),
            local_instance_id: opt_var("AIFINA_INSTANCE_ID"),
            local_hw_traits,
            axlic_issuer_signing_key_path: opt_var("AIFINA_AXLIC_ISSUER_SIGNING_KEY_PATH")
                .map(PathBuf::from),
            axlic_issuer_key_id: opt_var("AIFINA_AXLIC_ISSUER_KEY_ID"),
            tariffler_verifying_keys_path: opt_var("AIFINA_TARIFFLER_VERIFYING_KEYS_PATH")
                .map(PathBuf::from),
            partner_assertion_signing_key_path: Some(partner_assertion_signing_key_path),
            partner_assertion_key_id: opt_var("AIFINA_PARTNER_ASSERTION_KEY_ID"),
            partner_assertion_verifying_keys_path: opt_var(
                "AIFINA_PARTNER_ASSERTION_VERIFYING_KEYS_PATH",
            )
            .map(PathBuf::from),
            partner_assertion_verifying_keys_json: opt_var(
                "AIFINA_PARTNER_ASSERTION_VERIFYING_KEYS_JSON",
            ),
        })
    }
}

fn load_verifying_key_ring(
    path: Option<&PathBuf>,
    inline_json: Option<&str>,
    label: &str,
) -> Result<TrustedKeyRing, ProblemDetails> {
    let raw = if let Some(p) = path {
        std::fs::read_to_string(p).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to read {label} `{}`: {e}", p.display()),
            )
            .with_status(503)
        })?
    } else if let Some(j) = inline_json {
        j.to_owned()
    } else {
        return Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("missing mandatory {label} configuration"),
        )
        .with_status(503));
    };
    TrustedKeyRing::from_json_str(&raw)
}

impl ApiState {
    /// Production fail-closed server constructor wiring PostgreSQL Control Plane,
    /// [`PlacementRouter`], isolated [`WorkerPool`], [`PerOrgTokenBucket`],
    /// [`PgEntitlementStore`], [`PgCommandBus`], and [`PgSemanticQuery`].
    pub async fn new_production_pg(
        config: ApiConfig,
        pg_config: PgServerConfig,
        shutdown_token: CancellationToken,
    ) -> Result<Self, ProblemDetails> {
        if config.enable_migrations {
            return Err(ProblemDetails::from_code(
                "aifina.infra.migrations_forbidden",
                "HTTP server runtime cannot start with migrations enabled",
            ));
        }

        // Fail closed BEFORE touching DB if required keys / schema are missing or invalid.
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
        let entitlement_store = Arc::new(PgEntitlementStore::try_new(
            Arc::clone(&router),
            Some(cp_pool.clone()),
            PgLicensingConfig {
                verifying_keys: axlic_verifying_keys,
                custom_schema_json,
                local_instance_id: pg_config.local_instance_id,
                local_hw_traits: Some(resolved_hw_traits),
            },
        )?);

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
        let payroll_handler =
            crate::adapters::month_close::build_payroll_handler(&cp_issuer_sk.to_bytes());
        let command_bus: Arc<dyn CommandBus> = Arc::new(
            PgCommandBus::new_pre_admitted(Arc::clone(&router), Arc::clone(&admission))
                .with_entitlement_store(Arc::clone(&entitlement_store))
                .with_payroll_handler(payroll_handler),
        );
        let semantic_query: Arc<dyn SemanticQuery> =
            Arc::new(PgSemanticQuery::new(Arc::clone(&router)));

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
                shutdown_token,
            )
            .await?;
        }

        Ok(state)
    }
}

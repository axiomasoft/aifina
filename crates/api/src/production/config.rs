use aifina_core::ProblemDetails;
use aifina_licensing::{HwTraitKind, TrustedKeyRing, parse_hw_traits_json};
use aifina_org::pii_vault::Rkn179EntityDetails;
use std::{collections::BTreeMap, path::PathBuf};

/// Production OIDC Ed25519 JWKS configuration loaded into [`crate::router::ApiState::new_production_pg`].
#[derive(Clone, Default, Debug)]
pub struct OidcServerConfig {
    /// Optional OIDC JWKS HTTP URL (`/.well-known/jwks.json`).
    pub jwks_url: Option<String>,
    /// Optional inline OIDC JWKS JSON (`{"keys":[...]}`).
    pub jwks_json: Option<String>,
    /// Optional expected OIDC `iss` claim.
    pub issuer: Option<String>,
    /// Optional expected OIDC `aud` claim.
    pub audience: Option<String>,
}

/// Fail-closed PostgreSQL runtime configuration for production [`crate::router::ApiState::new_production_pg`].
#[derive(Clone, Default)]
pub struct PgServerConfig {
    /// Optional JSON configuration of the mTLS payroll egress gateway.
    pub payroll_egress_config_path: Option<PathBuf>,
    /// Control Plane PostgreSQL 19 DSN (`aifina_cp_runtime`).
    pub cp_dsn: String,
    /// Dedicated Control Plane entitlement applier DSN (`cp_entitlement_applier`).
    pub cp_entitlement_applier_dsn: Option<String>,
    /// Production OIDC JWKS / issuer / audience configuration.
    pub oidc: OidcServerConfig,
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

/// Placeholder printed instead of connection strings, which embed database passwords.
const REDACTED: &str = "<redacted>";

/// `Debug` is written by hand so that a stray `{:?}` of the configuration can never
/// write a database DSN, and the password inside it, to the logs.
impl std::fmt::Debug for PgServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgServerConfig")
            .field(
                "payroll_egress_config_path",
                &self.payroll_egress_config_path,
            )
            .field("cp_dsn", &REDACTED)
            .field(
                "cp_applier",
                &self.cp_entitlement_applier_dsn.as_ref().map(|_| REDACTED),
            )
            .field("oidc", &self.oidc)
            .field("default_pod_id", &self.default_pod_id)
            .field(
                "default_pod_rw_dsn",
                &self.default_pod_rw_dsn.as_ref().map(|_| REDACTED),
            )
            .field(
                "default_pod_ro_dsn",
                &self.default_pod_ro_dsn.as_ref().map(|_| REDACTED),
            )
            .field(
                "default_pod_worker_dsn",
                &self.default_pod_worker_dsn.as_ref().map(|_| REDACTED),
            )
            .field(
                "default_pod_migrator_dsn",
                &self.default_pod_migrator_dsn.as_ref().map(|_| REDACTED),
            )
            .field(
                "pii_retention_keyring_path",
                &self.pii_retention_keyring_path,
            )
            .field("pii_db_data_dir", &self.pii_db_data_dir)
            .field("pii_worm_history_path", &self.pii_worm_history_path)
            .field("pii_worm_signing_key_path", &self.pii_worm_signing_key_path)
            .field("pii_operator", &self.pii_operator)
            .field("pii_signers_config_path", &self.pii_signers_config_path)
            .field(
                "pii_retention_mandates_path",
                &self.pii_retention_mandates_path,
            )
            .field(
                "cp_authority_signing_key_path",
                &self.cp_authority_signing_key_path,
            )
            .field("cp_authority_key_id", &self.cp_authority_key_id)
            .field("axlic_verifying_keys_path", &self.axlic_verifying_keys_path)
            .field("axlic_verifying_keys_json", &self.axlic_verifying_keys_json)
            .field("axlic_schema_path", &self.axlic_schema_path)
            .field("local_instance_id", &self.local_instance_id)
            .field("local_hw_traits", &self.local_hw_traits)
            .field(
                "axlic_issuer_signing_key_path",
                &self.axlic_issuer_signing_key_path,
            )
            .field("axlic_issuer_key_id", &self.axlic_issuer_key_id)
            .field(
                "tariffler_verifying_keys_path",
                &self.tariffler_verifying_keys_path,
            )
            .field(
                "partner_assertion_signing_key_path",
                &self.partner_assertion_signing_key_path,
            )
            .field("partner_assertion_key_id", &self.partner_assertion_key_id)
            .field(
                "partner_assertion_verifying_keys_path",
                &self.partner_assertion_verifying_keys_path,
            )
            .field(
                "partner_assertion_verifying_keys_json",
                &self.partner_assertion_verifying_keys_json,
            )
            .finish()
    }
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
            payroll_egress_config_path: opt_var("AIFINA_PAYROLL_EGRESS_CONFIG").map(PathBuf::from),
            cp_dsn,
            cp_entitlement_applier_dsn: opt_var("AIFINA_CP_ENTITLEMENT_APPLIER_DSN"),
            oidc: OidcServerConfig {
                jwks_url: opt_var("AIFINA_OIDC_JWKS_URL"),
                jwks_json: opt_var("AIFINA_OIDC_JWKS_JSON"),
                issuer: opt_var("AIFINA_OIDC_ISSUER"),
                audience: opt_var("AIFINA_OIDC_AUDIENCE"),
            },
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

pub(super) fn load_verifying_key_ring(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_database_passwords() {
        let config = PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: "postgres://cp_user:cp-secret@db:5432/cp".to_owned(),
            cp_entitlement_applier_dsn: Some("postgres://ap:applier-secret@db:5432/cp".to_owned()),
            oidc: OidcServerConfig::default(),
            default_pod_id: Some("pod-1".to_owned()),
            default_pod_rw_dsn: Some("postgres://rt:rw-secret@db:6432/dp".to_owned()),
            default_pod_ro_dsn: Some("postgres://rt:ro-secret@db:6433/dp".to_owned()),
            default_pod_worker_dsn: Some("postgres://wk:worker-secret@db/dp".to_owned()),
            default_pod_migrator_dsn: Some("postgres://mg:migrator-secret@db/dp".to_owned()),
            pii_retention_keyring_path: None,
            pii_db_data_dir: None,
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: None,
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: None,
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: None,
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        };
        let printed = format!("{config:?} {config:#?}");
        for secret in [
            "cp-secret",
            "applier-secret",
            "rw-secret",
            "ro-secret",
            "worker-secret",
            "migrator-secret",
        ] {
            assert!(!printed.contains(secret), "{secret} leaked: {printed}");
        }
        assert!(printed.contains("pod-1"));
        assert!(printed.contains("<redacted>"));
    }
}

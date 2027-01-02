//! Composition root wiring jurisdiction-agnostic platform registries (`erp-sdk-*`),
//! first-party `aifina-sdk` configuration modules (`configs/*`), and feature-gated country
//! transport packs (`packs/ru/transport-{edo,bank,gov,skzi}`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use aifina_api::{ApiState, SdkCompositionOptions};
use aifina_core::ProblemDetails;
use aifina_ports::{DocumentSigningPort, MandateVerifierPort, SignatureUpgradePort};
use aifina_sdk::BuiltAifinaModule;
use aifina_sdk::erp_sdk_ports::ErpModule;
use erp_sdk_banking::BankProviderRegistry;
use erp_sdk_edo::EdoOperatorRegistry;
use erp_sdk_submission::SubmissionGatewayRegistry;

/// Runtime pack- and module-composition configuration resolved by `aifina-server`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompositionConfig {
    /// Whether the RU transport pack should be activated when compiled with `feature = "pack-ru"`.
    pub enable_ru_pack: bool,
    /// Configured Proxyma HTTPS endpoint (used only when `enable_ru_pack` is `true`).
    pub ru_proxyma_endpoint: String,
    /// Configured 64-hex-digit Proxyma TLS pin (used only when `enable_ru_pack` is `true`).
    pub ru_proxyma_pin_sha256: String,
    /// Legacy alias for [`Self::service_overrides`] (`AIFINA_SDK_OVERRIDES`).
    pub sdk_overrides: BTreeMap<String, String>,
    /// Base configuration module IDs (or short aliases like `"enterprise"`) disabled at boot.
    pub disabled_base_modules: BTreeSet<String>,
    /// Explicit DI service overrides (`service_key -> impl_name`), validated fail-closed.
    pub service_overrides: BTreeMap<String, String>,
    /// Deterministic load/patch priority per module ID (`lower` loads first; default `0`).
    pub module_priority: BTreeMap<String, i32>,
    /// Explicit development-only dynamic WASM plugin policy (env-only; never enabled from JSON).
    #[serde(skip)]
    pub dev_wasm_plugins: aifina_api::DevWasmPluginPolicy,
}

impl Default for CompositionConfig {
    fn default() -> Self {
        Self {
            enable_ru_pack: cfg!(feature = "pack-ru"),
            ru_proxyma_endpoint: "https://proxyma.invalid/api/v1".to_owned(),
            ru_proxyma_pin_sha256: "0".repeat(64),
            sdk_overrides: BTreeMap::new(),
            disabled_base_modules: BTreeSet::new(),
            service_overrides: BTreeMap::new(),
            module_priority: BTreeMap::new(),
            dev_wasm_plugins: aifina_api::DevWasmPluginPolicy::default(),
        }
    }
}

impl CompositionConfig {
    /// Reads pack activation, disabled modules, priority order, and DI overrides from env vars.
    #[must_use]
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(packs) = std::env::var("AIFINA_ENABLED_PACKS") {
            cfg.enable_ru_pack = packs
                .split(',')
                .any(|p| p.trim().eq_ignore_ascii_case("ru"));
        }
        if let Ok(ep) = std::env::var("AIFINA_RU_PROXYMA_ENDPOINT")
            && !ep.trim().is_empty()
        {
            cfg.ru_proxyma_endpoint = ep;
        }
        if let Ok(pin) = std::env::var("AIFINA_RU_PROXYMA_PIN_SHA256")
            && pin.len() == 64
        {
            cfg.ru_proxyma_pin_sha256 = pin;
        }
        if let Ok(raw) = std::env::var("AIFINA_DISABLED_BASE_MODULES") {
            for item in raw.split(',') {
                let id = item.trim();
                if !id.is_empty() {
                    cfg.disabled_base_modules.insert(id.to_owned());
                }
            }
        }
        if let Ok(raw) = std::env::var("AIFINA_SDK_OVERRIDES") {
            parse_kv_pairs(&raw, &mut cfg.sdk_overrides);
        }
        if let Ok(raw) = std::env::var("AIFINA_SERVICE_OVERRIDES") {
            parse_kv_pairs(&raw, &mut cfg.service_overrides);
        }
        if let Ok(raw) = std::env::var("AIFINA_MODULE_PRIORITY") {
            for pair in raw.split(',') {
                if let Some((key, val)) = pair.split_once(':')
                    && let Ok(prio) = val.trim().parse::<i32>()
                {
                    let k = key.trim();
                    if !k.is_empty() {
                        cfg.module_priority.insert(k.to_owned(), prio);
                    }
                }
            }
        }
        cfg.dev_wasm_plugins =
            crate::dev_wasm_env::parse_dev_wasm_policy(|k| std::env::var(k).ok());
        cfg
    }

    /// Loads composition configuration from a JSON file fail-closed.
    pub fn from_file(path: &Path) -> Result<Self, ProblemDetails> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.composition.config_unreadable",
                format!("failed to read composition file {}: {e}", path.display()),
            )
            .with_status(400)
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.composition.config_invalid",
                format!("invalid composition JSON {}: {e}", path.display()),
            )
            .with_status(400)
        })
    }

    /// Converts module-composition fields into [`SdkCompositionOptions`] for `ApiConfig`.
    #[must_use]
    pub fn to_sdk_options(&self) -> SdkCompositionOptions {
        let mut merged_overrides = self.sdk_overrides.clone();
        for (k, v) in &self.service_overrides {
            merged_overrides.insert(k.clone(), v.clone());
        }
        SdkCompositionOptions {
            disabled_base_modules: self.disabled_base_modules.clone(),
            service_overrides: merged_overrides,
            module_priority: self.module_priority.clone(),
            dev_wasm_plugins: self.dev_wasm_plugins.clone(),
        }
    }
}

fn parse_kv_pairs(raw: &str, out: &mut BTreeMap<String, String>) {
    for pair in raw.split(',') {
        if let Some((key, val)) = pair.split_once('=') {
            let k = key.trim();
            let v = val.trim();
            if !k.is_empty() && !v.is_empty() {
                out.insert(k.to_owned(), v.to_owned());
            }
        }
    }
}

/// Composed platform transport registries, SDK composition options, and optional signing ports.
pub struct ComposedPlatform {
    /// EDO operator registry (always includes built-in `offline_zip`).
    pub edo: Arc<EdoOperatorRegistry>,
    /// Banking provider registry.
    pub bank: Arc<BankProviderRegistry>,
    /// Statutory submission gateway registry.
    pub submission: Arc<SubmissionGatewayRegistry>,
    /// Optional document signing port (wired when an SKZI/HSM driver is configured).
    pub signing_port: Option<Arc<dyn DocumentSigningPort>>,
    /// Optional mandate verifier port.
    pub mandate_verifier: Option<Arc<dyn MandateVerifierPort>>,
    /// Optional signature upgrade port.
    pub signature_upgrade: Option<Arc<dyn SignatureUpgradePort>>,
    /// Names of country transport packs registered in this composition root.
    pub active_packs: Vec<&'static str>,
    /// Merged DI service override selections applied to `state.sdk_runtime`.
    pub sdk_overrides: BTreeMap<String, String>,
    /// Full declarative SDK composition options.
    pub sdk_options: SdkCompositionOptions,
}

impl ComposedPlatform {
    /// Composes platform registries according to compile-time features and runtime `config`.
    pub fn compose(config: &CompositionConfig) -> Result<Self, ProblemDetails> {
        crate::dev_wasm_env::validate_dev_wasm_policy(&config.dev_wasm_plugins)?;
        #[cfg(feature = "pack-ru")]
        let (edo, bank, submission, active_packs) = {
            let mut edo = EdoOperatorRegistry::with_builtins();
            let mut bank = BankProviderRegistry::new();
            let mut submission = SubmissionGatewayRegistry::new();
            let mut active_packs = Vec::new();
            if config.enable_ru_pack {
                register_ru_transports(&mut edo, &mut bank, &mut submission, config)?;
                active_packs.push("ru");
            }
            (edo, bank, submission, active_packs)
        };

        #[cfg(not(feature = "pack-ru"))]
        let (edo, bank, submission, active_packs) = {
            let _ = config;
            (
                EdoOperatorRegistry::with_builtins(),
                BankProviderRegistry::new(),
                SubmissionGatewayRegistry::new(),
                Vec::new(),
            )
        };

        let sdk_options = config.to_sdk_options();
        Ok(Self {
            edo: Arc::new(edo),
            bank: Arc::new(bank),
            submission: Arc::new(submission),
            signing_port: None,
            mandate_verifier: None,
            signature_upgrade: None,
            active_packs,
            sdk_overrides: sdk_options.service_overrides.clone(),
            sdk_options,
        })
    }

    /// Returns a clone of the resolved [`SdkCompositionOptions`] for `ApiConfig::sdk_composition`.
    #[must_use]
    pub fn sdk_options(&self) -> SdkCompositionOptions {
        self.sdk_options.clone()
    }

    /// Return the transport only when the pack was registered by this host.
    #[must_use]
    pub fn attachment_upload(&self) -> Option<aifina_api::production::AttachmentUpload> {
        #[cfg(feature = "pack-ru")]
        if self.active_packs.contains(&"ru") {
            return Some(aifina_pack_ru_transport_edo::DiadocV8Plugin::upload_attachment);
        }
        None
    }

    /// Mounts all enabled base `configs/*` modules plus `extra_modules` in deterministic
    /// `(priority, module_id)` order, validates disabled dependencies and DI overrides fail-closed,
    /// and attaches transport registries and signing ports onto `state`.
    pub fn apply_with_extra_modules(
        self,
        state: ApiState,
        extra_modules: Vec<Arc<BuiltAifinaModule>>,
    ) -> Result<ApiState, ProblemDetails> {
        let already_mounted: BTreeSet<String> = state
            .sdk_runtime
            .host
            .health_report()
            .into_iter()
            .map(|h| h.id.as_str().to_owned())
            .collect();

        type BaseModuleFactory = (
            &'static str,
            fn() -> Result<BuiltAifinaModule, ProblemDetails>,
        );

        let mut to_mount: Vec<Arc<BuiltAifinaModule>> = Vec::new();
        let base_candidates: Vec<BaseModuleFactory> = vec![
            (
                "aifina.config.enterprise",
                aifina_config_enterprise::sdk_module::enterprise_module,
            ),
            (
                "aifina.config.trade",
                aifina_config_trade::sdk_module::trade_module,
            ),
            (
                "aifina.config.marketplaces",
                aifina_config_marketplaces::sdk_module::marketplaces_module,
            ),
            (
                "aifina.config.construction",
                aifina_config_construction::sdk_module::construction_module,
            ),
            (
                "aifina.config.holding",
                aifina_config_holding::sdk_module::holding_module,
            ),
            (
                "aifina.config.payroll",
                aifina_config_payroll::sdk_module::payroll_module,
            ),
        ];

        for (id, factory) in base_candidates {
            if self.sdk_options.is_module_disabled(id) || already_mounted.contains(id) {
                continue;
            }
            to_mount.push(Arc::new(factory()?));
        }

        for ext in extra_modules {
            let ext_id = ErpModule::manifest(&*ext).id.as_str().to_owned();
            if self.sdk_options.is_module_disabled(&ext_id) || already_mounted.contains(&ext_id) {
                continue;
            }
            to_mount.push(ext);
        }

        to_mount.sort_by(|a, b| {
            let id_a = ErpModule::manifest(&**a).id.as_str();
            let id_b = ErpModule::manifest(&**b).id.as_str();
            let prio_a = self.sdk_options.priority_for(id_a);
            let prio_b = self.sdk_options.priority_for(id_b);
            prio_a.cmp(&prio_b).then_with(|| id_a.cmp(id_b))
        });

        for module in to_mount {
            state.sdk_runtime.register_and_boot_aifina_module(module)?;
        }

        state
            .sdk_runtime
            .validate_and_apply_overrides(&self.sdk_options)?;

        Ok(state
            .with_registries(self.edo, self.bank, self.submission)
            .with_signing_ports(
                self.signing_port,
                self.mandate_verifier,
                self.signature_upgrade,
            ))
    }

    /// Mounts all enabled base configuration modules and validates overrides fail-closed.
    pub fn apply_checked(self, state: ApiState) -> Result<ApiState, ProblemDetails> {
        self.apply_with_extra_modules(state, Vec::new())
    }

    /// Backwards-compatible infallible wrapper around [`Self::apply_checked`].
    #[must_use]
    pub fn apply(self, state: ApiState) -> ApiState {
        let edo = Arc::clone(&self.edo);
        let bank = Arc::clone(&self.bank);
        let submission = Arc::clone(&self.submission);
        let signing_port = self.signing_port.clone();
        let mandate_verifier = self.mandate_verifier.clone();
        let signature_upgrade = self.signature_upgrade.clone();
        // Keep legacy callers safe by applying registries & skipping only on error with warning.
        match self.apply_with_extra_modules_ref(&state, Vec::new()) {
            Ok(()) => {}
            Err(err) => {
                tracing::warn!(code = %err.code, detail = %err.detail, "composition apply failed");
            }
        }
        state
            .with_registries(edo, bank, submission)
            .with_signing_ports(signing_port, mandate_verifier, signature_upgrade)
    }

    fn apply_with_extra_modules_ref(
        self,
        state: &ApiState,
        extra_modules: Vec<Arc<BuiltAifinaModule>>,
    ) -> Result<(), ProblemDetails> {
        let already_mounted: BTreeSet<String> = state
            .sdk_runtime
            .host
            .health_report()
            .into_iter()
            .map(|h| h.id.as_str().to_owned())
            .collect();
        let mut to_mount = Vec::new();
        for (id, factory) in [
            (
                "aifina.config.enterprise",
                aifina_config_enterprise::sdk_module::enterprise_module
                    as fn() -> Result<BuiltAifinaModule, ProblemDetails>,
            ),
            (
                "aifina.config.trade",
                aifina_config_trade::sdk_module::trade_module,
            ),
            (
                "aifina.config.marketplaces",
                aifina_config_marketplaces::sdk_module::marketplaces_module,
            ),
            (
                "aifina.config.construction",
                aifina_config_construction::sdk_module::construction_module,
            ),
            (
                "aifina.config.holding",
                aifina_config_holding::sdk_module::holding_module,
            ),
            (
                "aifina.config.payroll",
                aifina_config_payroll::sdk_module::payroll_module,
            ),
        ] {
            if !self.sdk_options.is_module_disabled(id) && !already_mounted.contains(id) {
                to_mount.push(Arc::new(factory()?));
            }
        }
        for ext in extra_modules {
            let ext_id = ErpModule::manifest(&*ext).id.as_str().to_owned();
            if !self.sdk_options.is_module_disabled(&ext_id) && !already_mounted.contains(&ext_id) {
                to_mount.push(ext);
            }
        }
        to_mount.sort_by(|a, b| {
            let id_a = ErpModule::manifest(&**a).id.as_str();
            let id_b = ErpModule::manifest(&**b).id.as_str();
            self.sdk_options
                .priority_for(id_a)
                .cmp(&self.sdk_options.priority_for(id_b))
                .then_with(|| id_a.cmp(id_b))
        });
        for module in to_mount {
            state.sdk_runtime.register_and_boot_aifina_module(module)?;
        }
        state
            .sdk_runtime
            .validate_and_apply_overrides(&self.sdk_options)?;
        Ok(())
    }
}

#[cfg(feature = "pack-ru")]
fn register_ru_transports(
    edo: &mut EdoOperatorRegistry,
    bank: &mut BankProviderRegistry,
    submission: &mut SubmissionGatewayRegistry,
    config: &CompositionConfig,
) -> Result<(), ProblemDetails> {
    let edo_policy = Arc::new(aifina_pack_ru_transport_edo::RuEdoPolicy::load_bundled()?);
    aifina_pack_ru_transport_edo::register_ru_edo_plugins(edo, edo_policy);

    aifina_pack_ru_transport_bank::register_ru_bank_plugins(
        bank,
        aifina_pack_ru_transport_bank::ProxymaConfig {
            endpoint: config.ru_proxyma_endpoint.clone(),
            tls_pin_sha256: config.ru_proxyma_pin_sha256.clone(),
        },
    );

    aifina_pack_ru_transport_gov::register_ru_gov_gateways(submission);

    // Verify SKZI runtime config schema is linked at the composition boundary.
    let _skzi_defaults = aifina_pack_ru_transport_skzi::SkziRuntimeConfig {
        signers: Vec::new(),
        default_tsa_url: None,
        initial_cades_level: aifina_ports::CadesLevel::CadesBes,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_registers_expected_plugins_for_feature_set() -> Result<(), ProblemDetails> {
        let composed = ComposedPlatform::compose(&CompositionConfig::default())?;
        #[cfg(feature = "pack-ru")]
        {
            assert_eq!(composed.active_packs, vec!["ru"]);
            assert!(composed.attachment_upload().is_some());
            let edo_codes = composed.edo.registered_codes();
            assert!(edo_codes.contains(&"diadoc"));
            assert!(edo_codes.contains(&"saby"));
            assert!(edo_codes.contains(&"offline_zip"));
            assert!(composed.bank.contains("proxyma"));
            assert!(composed.bank.contains("tochka"));
            assert!(composed.submission.get("kontur_extern").is_some());
            assert!(composed.submission.get("sfr_sedo").is_some());
        }
        #[cfg(not(feature = "pack-ru"))]
        {
            assert!(composed.active_packs.is_empty());
            assert!(composed.attachment_upload().is_none());
            assert_eq!(composed.edo.registered_codes(), vec!["offline_zip"]);
            assert!(composed.bank.provider_codes().is_empty());
            assert!(composed.submission.is_empty());
        }
        Ok(())
    }

    #[test]
    fn runtime_disable_yields_jurisdiction_agnostic_registries() -> Result<(), ProblemDetails> {
        let cfg = CompositionConfig {
            enable_ru_pack: false,
            ..CompositionConfig::default()
        };
        let composed = ComposedPlatform::compose(&cfg)?;
        assert!(composed.active_packs.is_empty());
        assert!(composed.attachment_upload().is_none());
        assert_eq!(composed.edo.registered_codes(), vec!["offline_zip"]);
        assert!(composed.bank.provider_codes().is_empty());
        assert!(composed.submission.is_empty());
        Ok(())
    }

    #[test]
    fn sdk_options_support_short_aliases_and_priority_json_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("composition.json");
        std::fs::write(
            &path,
            r#"{
              "enableRuPack": false,
              "disabledBaseModules": ["enterprise"],
              "serviceOverrides": {"inventory.costing_strategy": "lifo"},
              "modulePriority": {"trade": 10, "acme.custom": 100}
            }"#,
        )?;
        let cfg = CompositionConfig::from_file(&path)?;
        let opts = cfg.to_sdk_options();
        assert!(opts.is_module_disabled("aifina.config.enterprise"));
        assert!(!opts.is_module_disabled("aifina.config.trade"));
        assert_eq!(opts.priority_for("aifina.config.trade"), 10);
        assert_eq!(opts.priority_for("acme.custom"), 100);
        assert_eq!(
            opts.service_overrides
                .get("inventory.costing_strategy")
                .map(String::as_str),
            Some("lifo")
        );
        Ok(())
    }
}

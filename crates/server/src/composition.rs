//! Composition root wiring jurisdiction-agnostic platform registries (`axioma-*`) with
//! feature-gated country transport packs (`packs/ru/transport-{edo,bank,gov,skzi}`).

use std::sync::Arc;

use aifina_api::ApiState;
use aifina_core::ProblemDetails;
use aifina_ports::{DocumentSigningPort, MandateVerifierPort, SignatureUpgradePort};
use erp_sdk_banking::BankProviderRegistry;
use erp_sdk_edo::EdoOperatorRegistry;
use erp_sdk_submission::SubmissionGatewayRegistry;

/// Runtime pack-composition configuration resolved by `aifina-server`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionConfig {
    /// Whether the RU transport pack should be activated when compiled with `feature = "pack-ru"`.
    pub enable_ru_pack: bool,
    /// Configured Proxyma HTTPS endpoint (used only when `enable_ru_pack` is `true`).
    pub ru_proxyma_endpoint: String,
    /// Configured 64-hex-digit Proxyma TLS pin (used only when `enable_ru_pack` is `true`).
    pub ru_proxyma_pin_sha256: String,
    /// Optional DI service override selections (`service_key -> impl_name`) for `sdk_runtime`.
    pub sdk_overrides: std::collections::BTreeMap<String, String>,
}

impl Default for CompositionConfig {
    fn default() -> Self {
        Self {
            enable_ru_pack: cfg!(feature = "pack-ru"),
            ru_proxyma_endpoint: "https://proxyma.invalid/api/v1".to_owned(),
            ru_proxyma_pin_sha256: "0".repeat(64),
            sdk_overrides: std::collections::BTreeMap::new(),
        }
    }
}

impl CompositionConfig {
    /// Reads pack activation and pinned transport settings from environment variables.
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
        if let Ok(raw) = std::env::var("AIFINA_SDK_OVERRIDES") {
            for pair in raw.split(',') {
                if let Some((key, val)) = pair.split_once('=') {
                    let k = key.trim();
                    let v = val.trim();
                    if !k.is_empty() && !v.is_empty() {
                        cfg.sdk_overrides.insert(k.to_owned(), v.to_owned());
                    }
                }
            }
        }
        cfg
    }
}

/// Composed platform transport registries and optional signing ports installed onto [`ApiState`].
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
    /// Optional DI service override selections applied to `state.sdk_runtime`.
    pub sdk_overrides: std::collections::BTreeMap<String, String>,
}

impl ComposedPlatform {
    /// Composes platform registries according to compile-time features and runtime `config`.
    pub fn compose(config: &CompositionConfig) -> Result<Self, ProblemDetails> {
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

        Ok(Self {
            edo: Arc::new(edo),
            bank: Arc::new(bank),
            submission: Arc::new(submission),
            signing_port: None,
            mandate_verifier: None,
            signature_upgrade: None,
            active_packs,
            sdk_overrides: config.sdk_overrides.clone(),
        })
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

    /// Attaches all composed registries and ports onto `state`.
    #[must_use]
    pub fn apply(self, state: ApiState) -> ApiState {
        let services = state.sdk_runtime.host.services();
        for (service_key, impl_name) in &self.sdk_overrides {
            let _ = services.select_override(service_key.clone(), impl_name.clone());
        }
        state
            .with_registries(self.edo, self.bank, self.submission)
            .with_signing_ports(
                self.signing_port,
                self.mandate_verifier,
                self.signature_upgrade,
            )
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
}

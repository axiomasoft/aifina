//! RU transport & pack-builder harness gated strictly behind `feature = "ru-harness"`.

use std::sync::Arc;

use aifina_pack_ru_transport_bank::{ProxymaConfig, register_ru_bank_plugins};
use aifina_pack_ru_transport_edo::{RuEdoPolicy, register_ru_edo_plugins};
use aifina_pack_ru_transport_gov::register_ru_gov_gateways;
use erp_sdk_banking::BankProviderRegistry;
use erp_sdk_edo::EdoOperatorRegistry;
use erp_sdk_submission::SubmissionGatewayRegistry;
use aifina_core::ProblemDetails;

pub use aifina_pack_ru_pack_builder::release_candidate;
pub use aifina_pack_ru_transport_skzi as skzi;

/// Complete RU transport registry bundle wired with `packs/ru/transport-{edo,bank,gov}`.
pub struct RuTestRegistries {
    /// EDO operator registry (built-in `offline_zip` + RU operators).
    pub edo: Arc<EdoOperatorRegistry>,
    /// Banking provider registry (RU Proxyma + bank profiles).
    pub bank: Arc<BankProviderRegistry>,
    /// Government statutory submission gateway registry.
    pub submission: Arc<SubmissionGatewayRegistry>,
}

/// Builds a complete [`RuTestRegistries`] bundle for RU integration harnesses.
pub fn build_ru_test_registries() -> Result<RuTestRegistries, ProblemDetails> {
    let mut edo = EdoOperatorRegistry::with_builtins();
    let policy = Arc::new(RuEdoPolicy::load_bundled()?);
    register_ru_edo_plugins(&mut edo, policy);

    let mut bank = BankProviderRegistry::new();
    register_ru_bank_plugins(
        &mut bank,
        ProxymaConfig {
            endpoint: "https://proxyma.test.invalid/api/v1".to_owned(),
            tls_pin_sha256: "0".repeat(64),
        },
    );

    let mut submission = SubmissionGatewayRegistry::new();
    register_ru_gov_gateways(&mut submission);

    Ok(RuTestRegistries {
        edo: Arc::new(edo),
        bank: Arc::new(bank),
        submission: Arc::new(submission),
    })
}

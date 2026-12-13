//! Desktop/mobile shell composition-root bootstrap for platform transport registries.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use axioma_banking::BankProviderRegistry;
use axioma_edo::EdoOperatorRegistry;
use axioma_submission::SubmissionGatewayRegistry;

/// Platform transport registries assembled by the desktop/mobile shell bootstrap.
#[derive(Clone)]
pub struct DesktopPlatformRegistries {
    /// Registered EDO operators (always includes built-in `offline_zip`).
    pub edo: Arc<EdoOperatorRegistry>,
    /// Registered banking providers.
    pub bank: Arc<BankProviderRegistry>,
    /// Registered statutory submission gateways.
    pub submission: Arc<SubmissionGatewayRegistry>,
}

impl DesktopPlatformRegistries {
    /// Builds jurisdiction-agnostic desktop registries (built-in `offline_zip` EDO only).
    #[must_use]
    pub fn core_only() -> Self {
        Self {
            edo: Arc::new(EdoOperatorRegistry::with_builtins()),
            bank: Arc::new(BankProviderRegistry::new()),
            submission: Arc::new(SubmissionGatewayRegistry::new()),
        }
    }

    /// Builds desktop registries, conditionally registering RU transport plugins when
    /// `feature = "pack-ru"` is enabled at compile time.
    pub fn bootstrap() -> Result<Self, ProblemDetails> {
        #[cfg(feature = "pack-ru")]
        {
            Self::bootstrap_with_ru_pack(
                "https://proxyma.local.invalid/api/v1".to_owned(),
                "0".repeat(64),
            )
        }
        #[cfg(not(feature = "pack-ru"))]
        {
            Ok(Self::core_only())
        }
    }

    /// Registers `packs/ru/transport-{edo,bank,gov}` plugins into the desktop registries.
    #[cfg(feature = "pack-ru")]
    pub fn bootstrap_with_ru_pack(
        proxyma_endpoint: String,
        proxyma_pin_sha256: String,
    ) -> Result<Self, ProblemDetails> {
        let mut edo = EdoOperatorRegistry::with_builtins();
        let policy = Arc::new(aifina_pack_ru_transport_edo::RuEdoPolicy::load_bundled()?);
        aifina_pack_ru_transport_edo::register_ru_edo_plugins(&mut edo, policy);

        let mut bank = BankProviderRegistry::new();
        aifina_pack_ru_transport_bank::register_ru_bank_plugins(
            &mut bank,
            aifina_pack_ru_transport_bank::ProxymaConfig {
                endpoint: proxyma_endpoint,
                tls_pin_sha256: proxyma_pin_sha256,
            },
        );

        let mut submission = SubmissionGatewayRegistry::new();
        aifina_pack_ru_transport_gov::register_ru_gov_gateways(&mut submission);

        Ok(Self {
            edo: Arc::new(edo),
            bank: Arc::new(bank),
            submission: Arc::new(submission),
        })
    }
}

/// Install the pack attachment transport on deployment-selected native mailboxes.
#[cfg(feature = "pack-ru")]
pub fn configure_edo_upload(
    config: &mut aifina_store_sqlite::engines::edo_sync_worker::MailboxConfig,
) {
    config.attachment_upload =
        Some(aifina_pack_ru_transport_edo::DiadocV8Plugin::upload_attachment);
}

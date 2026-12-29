//! Thin facade binding [`erp_sdk_org::pii_vault::vault_service`] to [`Ru152FzProfile`].

use std::ops::Deref;
use std::sync::Arc;

use aifina_ports::{DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort};
use ed25519_dalek::SigningKey;
use erp_sdk_org::pii_vault::PiiVaultError;
use zeroize::Zeroizing;

use crate::pii_vault::blind_index::BlindIndexFieldKind;
use crate::pii_vault::replay_and_bundle::WormDestructionHistorySink;
use crate::pii_vault::ru_profile::{
    RU_SUBJECT_SCHEMA_POLICY, Rkn179EvidenceBuilder, Ru152FzProfile, UnusedSdkRenderer,
};
use crate::pii_vault::store_port::PiiVaultStore;

/// Prepared encrypted PII subject bundle bound to [`Ru152FzProfile`].
pub type PreparedSubjectBundle = erp_sdk_org::pii_vault::PreparedSubjectBundle<Ru152FzProfile>;

/// Partitions a person's raw `piiPayload` UTF-8 JSON bytes into `(core, operational, blind_indexes)`
/// using the RU 152-FZ statutory allowlist policy.
#[allow(clippy::type_complexity)]
pub fn partition_person_pii_payload_bytes(
    raw_json_bytes: Option<&[u8]>,
) -> Result<
    (
        Zeroizing<Vec<u8>>,
        Zeroizing<Vec<u8>>,
        Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    ),
    PiiVaultError,
> {
    erp_sdk_org::pii_vault::subject_payload::partition_person_pii_payload_bytes_with_policy(
        raw_json_bytes,
        &RU_SUBJECT_SCHEMA_POLICY,
    )
}

/// Validates that `core_bytes` contains zero operational/contact fields under the RU statutory policy.
pub fn validate_core_pii_has_no_operational_fields(core_bytes: &[u8]) -> Result<(), PiiVaultError> {
    erp_sdk_org::pii_vault::subject_payload::validate_core_pii_has_no_operational_fields_with_policy(
        core_bytes,
        &RU_SUBJECT_SCHEMA_POLICY,
    )
}

/// Domain `PiiVaultService` delegating all crypto, read-audit, hold, and destruction orchestration
/// to [`erp_sdk_org::pii_vault::PiiVaultService`] parameterized by [`Ru152FzProfile`].
pub struct PiiVaultService<S: PiiVaultStore<Ru152FzProfile>> {
    inner: erp_sdk_org::pii_vault::PiiVaultService<S, Ru152FzProfile>,
}

impl<S: PiiVaultStore<Ru152FzProfile>> Deref for PiiVaultService<S> {
    type Target = erp_sdk_org::pii_vault::PiiVaultService<S, Ru152FzProfile>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<S: PiiVaultStore<Ru152FzProfile>> PiiVaultService<S> {
    /// Constructs a new [`PiiVaultService`] backed by [`Rkn179EvidenceBuilder`].
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<S>,
        keyring: Arc<dyn ExternalRetentionKeyringPort>,
        renderer: Arc<dyn DocumentRenderPort>,
        custody: Arc<dyn FileCustodyPort>,
        signing_key: SigningKey,
        operator: crate::pii_vault::Rkn179EntityDetails,
        processor: Option<crate::pii_vault::Rkn179EntityDetails>,
        signer_mode: crate::pii_vault::Rkn179SignerEvidenceMode,
    ) -> Self {
        let evidence_builder = Arc::new(Rkn179EvidenceBuilder::new(
            renderer,
            signing_key,
            operator,
            processor,
            signer_mode,
        ));
        Self {
            inner: erp_sdk_org::pii_vault::PiiVaultService::new(
                store,
                keyring,
                Arc::new(UnusedSdkRenderer),
                custody,
                evidence_builder,
            ),
        }
    }

    /// Attaches a write-ahead external [`WormDestructionHistorySink`].
    #[must_use]
    pub fn with_worm_sink(mut self, sink: Arc<dyn WormDestructionHistorySink<Ru152FzProfile>>) -> Self {
        self.inner = self.inner.with_worm_sink(sink);
        self
    }
}

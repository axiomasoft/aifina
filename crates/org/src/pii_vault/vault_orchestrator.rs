//! Thin facade binding [`erp_sdk_org::pii_vault::vault_orchestrator`] to [`Ru152FzProfile`].

use std::sync::Arc;

use aifina_ports::{DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort};
use ed25519_dalek::SigningKey;

pub use erp_sdk_org::pii_vault::vault_orchestrator::{
    CrashBoundary, DestructionOpStage, revoke_subject_keys,
};

use crate::pii_vault::replay_and_bundle::WormDestructionHistorySink;
use crate::pii_vault::ru_profile::{Rkn179EvidenceBuilder, Ru152FzProfile, UnusedSdkRenderer};
use crate::pii_vault::store_port::PiiVaultStore;

/// Durable destruction operation state bound to [`Ru152FzProfile`].
pub type DestructionOpState = erp_sdk_org::pii_vault::DestructionOpState<Ru152FzProfile>;
/// Destruction request bound to [`Ru152FzProfile`].
pub type DestructionRequest = erp_sdk_org::pii_vault::DestructionRequest<Ru152FzProfile>;
/// Destruction outcome bound to [`Ru152FzProfile`].
pub type DestructionOutcome = erp_sdk_org::pii_vault::DestructionOutcome<Ru152FzProfile>;

/// 5-phase crash-safe destruction orchestrator delegating to [`erp_sdk_org::pii_vault::PiiDestructionOrchestrator`].
pub struct PiiDestructionOrchestrator<S: PiiVaultStore<Ru152FzProfile>> {
    inner: erp_sdk_org::pii_vault::PiiDestructionOrchestrator<S, Ru152FzProfile>,
}

impl<S: PiiVaultStore<Ru152FzProfile>> PiiDestructionOrchestrator<S> {
    /// Constructs a new [`PiiDestructionOrchestrator`] backed by [`Rkn179EvidenceBuilder`].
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
            inner: erp_sdk_org::pii_vault::PiiDestructionOrchestrator::new(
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

    /// Executes or resumes a durable destruction operation for `(org_id, subject_id, target_slot)`.
    pub async fn execute(
        &self,
        req: DestructionRequest,
    ) -> Result<DestructionOutcome, erp_sdk_org::pii_vault::PiiVaultError> {
        self.inner.execute(req).await
    }
}

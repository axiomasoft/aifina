//! `RegHub` marketplace core: Stage A/B moderation, 4-role offline TUF (`tough 0.24.0`),
//! 4-barrier Kill-Switch (`ArcSwap` + `SeqCst`), and Apps 2B webhooks & circuit breaker.

#![forbid(unsafe_code)]

pub mod application;
pub mod domain;
pub mod ports;

/// Canonical crate identifier.
pub const CRATE_NAME: &str = "aifina-reghub";

pub use application::killswitch::{
    Apps2bCircuitBreaker, BreakerState, FourBarrierKillSwitchCoordinator, InFlightGuard,
    KillSwitchReconcileError, PluginEpochSnapshot, sign_standard_webhook, verify_standard_webhook,
};
pub use application::moderation::{
    AfpkgManifest, AfpkgModerationPipeline, ModerationError, StageAReport,
};
pub use application::mor_engine::{
    MoROrderRequest, MoROrderSettlement, MoRRefundOutcome, MoRRefundRequest,
    RationalTaxCommissionAdapter, RegHubMoRBillingEngine, SettledOrderEntry,
};
pub use application::pack_cas::{
    CHUNKED_DICT_SHARDS, ChunkedDictionaryIndex, PackCasError, PackCasGcReport, PackCasStore,
    PeriodPinnedPackProvider, StoredCasBlob, cas_blob_relative_path,
};
pub use application::receipt_reconciler::NpdReceiptHoldbackReconciler;
pub use application::tuf_attestation_cache::{OfflineTufAttestationCache, TufAttestationRecord};
#[cfg(feature = "tuf")]
pub use application::tuf_verifier::{
    MIN_ROOT_KEY_COUNT, MIN_ROOT_SIGNATURE_THRESHOLD, RegHubTufRepositoryAndVerifier,
    RevocationEntry, RevocationSignature, RevocationsDocument, SignedRevocations, TufVerifyError,
    VerifiedAfpkgRelease, validate_root_policy,
};
pub use domain::mor_billing::*;
pub use domain::types::*;
pub use ports::{
    ReceiptStatusProbe, RegHubStoragePort, RegHubStoreError, SelfEmployedReceiptPort,
    TaxCommissionPort,
};

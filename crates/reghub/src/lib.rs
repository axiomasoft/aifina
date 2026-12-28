//! `RegHub` marketplace facade over [`erp_sdk_marketplace`].
#![forbid(unsafe_code)]

pub use erp_sdk_marketplace::{
    AfpkgManifest, AfpkgModerationPipeline, Apps2bCircuitBreaker, BreakerState,
    CHUNKED_DICT_SHARDS, ChunkedDictionaryIndex, FourBarrierKillSwitchCoordinator, InFlightGuard,
    KillSwitchReconcileError, MoRBillingError, MoROrderRequest, MoROrderSettlement,
    MoRRefundOutcome, MoRRefundRequest, ModerationError, NpdReceiptHoldbackReconciler,
    OfflineTufAttestationCache, PackCasError, PackCasGcReport, PackCasStore,
    PeriodPinnedPackProvider, PluginEpochSnapshot, RationalTaxCommissionAdapter,
    ReceiptStatusProbe, RegHubMoRBillingEngine, RegHubStoragePort, RegHubStoreError,
    SelfEmployedReceiptPort, SettledOrderEntry, StageAReport, StoredCasBlob, TaxCommissionPort,
    TufAttestationRecord, application, cas_blob_relative_path, domain, ports,
    sign_standard_webhook, verify_standard_webhook,
};

pub use erp_sdk_marketplace::domain::mor_billing::*;
pub use erp_sdk_marketplace::domain::types::*;

#[cfg(feature = "tuf")]
pub use erp_sdk_marketplace::{
    MIN_ROOT_KEY_COUNT, MIN_ROOT_SIGNATURE_THRESHOLD, RegHubTufRepositoryAndVerifier,
    RevocationEntry, RevocationSignature, RevocationsDocument, SignedRevocations, TufVerifyError,
    VerifiedAfpkgRelease, validate_root_policy,
};

/// Canonical crate identifier.
pub const CRATE_NAME: &str = "aifina-reghub";

pub mod delivery;
pub(crate) mod instance_compat;
pub mod persistence;

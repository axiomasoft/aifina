//! 3-Plane `.axlic` (`AxiomaEntitlementEnvelope v1`) licensing, `Tariffler` slots,
//! `3-of-5` hardware quorum + Shamir secret sharing over `GF(2^256 + 297)`,
//! `MonotonicClockGuard`, crash-safe `ControLLM` quota ledger, 5-state `EntitlementStateMachine`,
//! and single-signer `AxlicIssuerService`.

#![forbid(unsafe_code)]

pub mod assistant_admission;
pub mod assistant_window;
pub mod axlic_issuer;
pub mod clock_guard;
pub mod credit_lease;
pub mod envelope_codec;
pub mod envelope_types;
pub mod gf256_297;
pub mod hw_probe;
pub mod hw_quorum_shamir;
pub mod hwm_revocation;
pub mod op_registry;
pub mod operation_classifier;
pub mod state_machine;
pub mod three_plane_evaluator;

pub use axlic_issuer::{
    AxlicIssueParams, AxlicIssuerService, TarifflerSignedSnapshotV1, TarifflerSnapshotPayloadV1,
};
pub use clock_guard::{
    ClockAnchorCheckInput, ClockGuardVerdict, MAX_CLOCK_ROLLBACK_SECS, MonotonicClockGuard,
};
pub use credit_lease::{
    CreditBudgetInvariant, CreditLeaseState, CreditLeaseToken, CreditReserveRequest,
    CreditSettleRequest, Tx1LeaseBinding, compute_operation_key_uuidv5,
};
pub use envelope_codec::{
    AXLIC_SCHEMA_JSON, AxiomaEntitlementEnvelopeV1, AxlicSchemaValidator, EnvelopePayloadV1,
    EnvelopeSeqOutcome, FundingMode, HwBindingV1, InstanceContour, LeaseMode, PlaneAInstanceV1,
    PlaneBRegcontentV1, PlaneCQuotasV1, PlaneCTarifflerV1, TksSubmissionProvider, TrustedKeyRing,
    VerifiedAxlicEnvelope, compile_axlic_schema_validator, decode_ed25519_verifying_key_b64,
    evaluate_envelope_seq, evaluate_tariffler_policy_epoch, parse_and_verify_axlic,
    parse_iso_utc_epoch_secs,
};
pub use envelope_types::DELIVERY_CHANNEL_OFFLINE_ONLY;
pub use hw_probe::{build_hw_binding_from_traits, parse_hw_traits_json, probe_local_hw_traits};
pub use hw_quorum_shamir::{
    CANONICAL_HW_TRAITS, HW_QUORUM_THRESHOLD_K, HW_QUORUM_TOTAL_N, HwQuorumVerdict,
    HwRebindRequest, HwTraitKind, ShamirShare, compute_hw_trait_digest, reconstruct_secret_3_of_5,
    split_secret_3_of_5, split_secret_3_of_5_deterministic, verify_hw_quorum,
};
pub use hwm_revocation::{
    ERR_DEVICE_REVOKED_WIPE, EpochRevocationHook, EpochRevocationVerdict, FourLayerLicenseHwmGuard,
    SyncLicenseHwmInput, SyncLicenseHwmVerdict,
};
pub use operation_classifier::{AifinaOperationClassifier, OperationClassifier};
pub use state_machine::{
    EntitlementEvaluationInput, EntitlementEvaluationResult, EntitlementStateMachine,
    OperationLicenseClass, PlaneAState, classify_command_operation, classify_http_operation,
    extract_period_ym_from_epoch_secs, parse_period_ym,
};
pub use three_plane_evaluator::{
    OrgQuotaCandidate, PlaneAVerdict, PlaneBVerdict, PlaneCVerdict, ThreePlaneEvaluator,
    ThreePlaneVerdict, select_active_orgs_under_quota,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-licensing";

#[cfg(test)]
mod assistant_metering;

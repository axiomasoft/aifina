//! 3-Plane `.axlic` (`AxiomaEntitlementEnvelope v1`) licensing facade over [`erp_sdk_licensing`].
#![forbid(unsafe_code)]

pub use erp_sdk_licensing::{
    AXLIC_PAYLOAD_SCHEMA_V1, AXLIC_PAYLOAD_SCHEMA_V1_1, AXLIC_SCHEMA_JSON,
    AxiomaEntitlementEnvelopeV1, AxlicIssueParams, AxlicIssuerService, AxlicSchemaValidator,
    AxlicVerifyOptions, CANONICAL_HW_TRAITS, ClockAnchorCheckInput, ClockGuardVerdict,
    CreditBudgetInvariant, CreditLeaseState, CreditLeaseToken, CreditReserveRequest,
    CreditSettleRequest, DELIVERY_CHANNEL_OFFLINE_ONLY, ERR_DEVICE_REVOKED_WIPE,
    EntitlementEvaluationInput, EntitlementEvaluationResult, EntitlementStateMachine,
    EnvelopePayloadV1, EnvelopeSeqOutcome, EpochRevocationHook, EpochRevocationVerdict,
    ExtraQuotaValue, FourLayerLicenseHwmGuard, FundingMode, HW_QUORUM_THRESHOLD_K,
    HW_QUORUM_TOTAL_N, HwBindingV1, HwQuorumVerdict, HwRebindRequest, HwTraitKind, InstanceContour,
    LeaseMode, MAX_CLOCK_ROLLBACK_SECS, MonotonicClockGuard, OperationClassifier,
    OperationLicenseClass, OrgQuotaCandidate, PlaneAInstanceV1, PlaneAState, PlaneAVerdict,
    PlaneBRegcontentV1, PlaneBVerdict, PlaneCQuotasV1, PlaneCTarifflerV1, PlaneCVerdict,
    PlatformOperationClassifier, ShamirShare, SyncLicenseHwmInput, SyncLicenseHwmVerdict,
    TarifflerSignedSnapshotV1, TarifflerSnapshotPayloadV1, ThreePlaneEvaluator, ThreePlaneVerdict,
    TksSubmissionProvider, TrustedKeyRing, Tx1LeaseBinding, VerifiedAxlicEnvelope,
    assistant_admission, assistant_window, axlic_issuer, build_hw_binding_from_traits,
    classify_command_operation, classify_http_operation, clock_guard,
    compile_axlic_schema_validator, compute_hw_trait_digest, compute_operation_key_uuidv5,
    credit_lease, decode_ed25519_verifying_key_b64, envelope_codec, envelope_types,
    evaluate_envelope_seq, evaluate_tariffler_policy_epoch, extract_period_ym_from_epoch_secs,
    gf256_297, hw_probe, hw_quorum_shamir, hwm_revocation, op_registry, operation_classifier,
    parse_and_verify_axlic, parse_and_verify_axlic_for_product,
    parse_and_verify_axlic_with_options, parse_hw_traits_json, parse_iso_utc_epoch_secs,
    parse_period_ym, probe_local_hw_traits, reconstruct_secret_3_of_5,
    select_active_orgs_under_optional_quota, select_active_orgs_under_quota, split_secret_3_of_5,
    split_secret_3_of_5_deterministic, state_machine, three_plane_evaluator, verify_hw_quorum,
};

/// Default AiFina accounting product [`OperationClassifier`].
pub type AifinaOperationClassifier = PlatformOperationClassifier;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-licensing";

/// Compatibility alias to the unified `erp_sdk_licensing` crate (`v1` & `v1.1`).
pub use erp_sdk_licensing as versioned;
mod product;
pub mod sdk_adapters;
pub use product::verify_installed_axlic;
pub use sdk_adapters::AxlicQuotaMeteringAdapter;

/// Product selected by this host, independent of the reusable verifier.
pub const PRODUCT_CODE: &str = "aifina";

#[cfg(test)]
mod product_vectors;

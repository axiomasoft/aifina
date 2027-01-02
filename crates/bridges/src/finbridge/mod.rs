//! FinBridge accounting facts authenticated against a caller's trusted source.

pub mod billium;
mod http;
pub use billium::{BilliumRouteProfile as SellerRoute, profile as seller_profile};
pub use http::{
    ACK_OUTCOME_SCHEMA, AckOwner, AckReceiptOutcome, EXPIRES_HEADER, MANIFEST_HEADER, NONCE_HEADER,
    REQUEST_SCHEMA, RequestProof, verify_ack_lookup, verify_ack_receipt,
};
mod profile;
pub use profile::FinBridgeProducerProfile;
mod adapters;
mod application;
mod domain;
mod ports;

pub use adapters::{
    TrustedSource,
    close::{advance_fx_version, close_debt, lock_close},
};
pub use application::{
    AdmittedDelivery, CheckpointRoute, CollectionMember, DeliveryRecord, FactValidator,
    ProjectionDecision, QuarantineReason, SignedCheckpoint, SignedCollection, SignedDelivery,
    SubscriptionSource, cursor_wire, project, project_envelope,
};
pub use domain::{
    FactDetails, FactError, FactType, ServicePeriod, SettledAdvance, TaxContext,
    UnsupportedVersion, ValidatedFact,
};

pub use domain::{
    accounting::{
        AccountBasisSummary, BalanceSide, DonorExposureBasis, ExplainedAdjustment,
        ExposureBasisDiff, ExposureKind, OpenExposureBasis, ReconciliationRuleVersion,
        RecordedPosting, ThreeWayReconciliation, ThreeWayStatus, assess_legacy_receipt,
        compare_three_way, summarize_account_basis,
    },
    posting::*,
    reconciliation::*,
    sequence::{
        DuplicateReplay, FactField, SequenceComparison, SequenceDiscrepancy, SequenceMismatch,
        SequenceReplayRequest, SequenceStart, compare_fact_sequences, compare_fact_sequences_then,
    },
};
pub use ports::{AppliedReceipt, PostingReadPort};

#[cfg(test)]
mod tests;

#[cfg(feature = "finbridge-test-fixtures")]
pub mod fixtures;

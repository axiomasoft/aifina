//! FinBridge accounting facts authenticated against a caller's trusted source.

pub mod billium;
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

pub use domain::{posting::*, reconciliation::*};
pub use ports::{AppliedReceipt, PostingReadPort};

#[cfg(test)]
mod tests;

#[cfg(feature = "finbridge-test-fixtures")]
pub mod fixtures;

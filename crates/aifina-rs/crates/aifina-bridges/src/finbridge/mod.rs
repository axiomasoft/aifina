//! Billium accounting facts authenticated against a caller's trusted source.

mod adapters;
mod application;
mod domain;
mod ports;

pub use adapters::TrustedSource;
pub use application::{
    AdmittedDelivery, DeliveryRecord, FactValidator, ProjectionDecision, QuarantineReason,
    SignedCollection, SubscriptionSource, project, project_envelope,
};
pub use domain::{
    FactDetails, FactError, FactType, ServicePeriod, SettledAdvance, TaxContext,
    UnsupportedVersion, ValidatedFact,
};

pub use domain::{posting::*, reconciliation::*};
pub use ports::{AppliedReceipt, PostingReadPort};

#[cfg(test)]
mod tests;

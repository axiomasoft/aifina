//! PostgreSQL Control Plane & Data Plane adapters for `aifina-partners` (P2.7).

pub mod brand;
pub mod epochs;
pub mod handover;
pub mod radar;
pub mod tx2;

pub use brand::PgPartnerBrandRepository;
pub use epochs::{
    ActiveCpDelegation, LiveActorPartnerStatus, PgPartnerEpochRepository,
    acquire_cp_partner_shared_lock,
};
pub use handover::{
    ActivePartnerEngagement, HandoverInitiationOutcome, HandoverIntentBinding, HandoverOutboxStep,
    PgHandoverTarifflerSnapshotProvider, PgPartnerHandoverRepository, PodRevokeOutcome,
    with_handover_binding,
};
pub use radar::PgPartnerRadarRepository;
pub use tx2::{verify_and_consume_confirmation_token_in_tx, verify_autonomy_grant_in_tx};

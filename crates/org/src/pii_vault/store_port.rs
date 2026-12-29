//! Storage port aliases bound to [`Ru152FzProfile`].

use crate::pii_vault::ru_profile::Ru152FzProfile;

pub use erp_sdk_org::pii_vault::PiiVaultStore;
pub use erp_sdk_org::pii_vault::store_port::{
    DestructionAuditAttribution, OperationalReadRequest, PiiVaultAuthzContext,
    PiiVaultReadAuditEntry, ScheduledRetentionMandate, SubjectPlaintextPayload,
};

/// Archive read request bound to [`Ru152FzProfile`].
pub type ArchiveReadRequest = erp_sdk_org::pii_vault::ArchiveReadRequest<Ru152FzProfile>;
/// Subject creation input bound to [`Ru152FzProfile`].
pub type CreateSubjectInput = erp_sdk_org::pii_vault::CreateSubjectInput<Ru152FzProfile>;
/// Loaded subject tuple bound to [`Ru152FzProfile`].
pub type LoadedSubjectState =
    erp_sdk_org::pii_vault::store_port::LoadedSubjectState<Ru152FzProfile>;
/// Fenced destruction tuple bound to [`Ru152FzProfile`].
pub type FencedDestructionState =
    erp_sdk_org::pii_vault::store_port::FencedDestructionState<Ru152FzProfile>;

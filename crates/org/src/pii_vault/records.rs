//! Type aliases binding [`erp_sdk_org::pii_vault::records`] to [`Ru152FzProfile`].

use crate::pii_vault::ru_profile::Ru152FzProfile;

pub use erp_sdk_org::pii_vault::records::{VaultCipherRecord, VaultKeyRecord};

/// Encrypted subject metadata record bound to [`Ru152FzProfile`].
pub type SubjectRecord = erp_sdk_org::pii_vault::SubjectRecord<Ru152FzProfile>;
/// Event-driven retention hold record bound to [`Ru152FzProfile`].
pub type RetentionHoldRecord = erp_sdk_org::pii_vault::RetentionHoldRecord<Ru152FzProfile>;
/// Blind index record bound to [`Ru152FzProfile`].
pub type BlindIndexRecord = erp_sdk_org::pii_vault::BlindIndexRecord<Ru152FzProfile>;
/// Immutable WORM destruction act record bound to [`Ru152FzProfile`].
pub type DestructionActRecord = erp_sdk_org::pii_vault::DestructionActRecord<Ru152FzProfile>;

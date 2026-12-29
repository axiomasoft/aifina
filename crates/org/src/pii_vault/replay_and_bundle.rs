//! Bundle export/import and post-cutoff replay aliases bound to [`Ru152FzProfile`].

use crate::pii_vault::ru_profile::Ru152FzProfile;

pub use erp_sdk_org::pii_vault::WormDestructionHistorySink;
pub use erp_sdk_org::pii_vault::replay_and_bundle::{
    ReplayReport, export_pii_vault_bundle, import_pii_vault_bundle_and_reapply,
    reapply_post_cutoff_destruction_acts,
};

/// Portable PII Vault bundle bound to [`Ru152FzProfile`].
pub type PiiVaultBundle = erp_sdk_org::pii_vault::PiiVaultBundle<Ru152FzProfile>;
/// Signed WORM destruction history entry bound to [`Ru152FzProfile`].
pub type SignedWormActEntry = erp_sdk_org::pii_vault::SignedWormActEntry<Ru152FzProfile>;
/// Signed WORM destruction history bound to [`Ru152FzProfile`].
pub type SignedWormActHistory = erp_sdk_org::pii_vault::SignedWormActHistory<Ru152FzProfile>;

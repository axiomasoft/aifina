//! Layer 2A Core SDK Organization, L0..L3 Tenancy Hierarchy, Subdivision Paths,
//! and Temporal External Identity Registry (`#![forbid(unsafe_code)]`, 0% DB/HTTP deps).
//!
//! Thin product facade over [`erp_sdk_org`] adding the 152-FZ PII Vault (`pii_vault`),
//! RKN-179 destruction act builder, and `evidence_files` persistence.

#![forbid(unsafe_code)]

pub mod pii_vault;

pub use erp_sdk_org::domain::residency::{
    EntityTimezone, OrgResidencyMetadata, PodReplicationPolicy, RegionPod,
};
pub use erp_sdk_org::tenancy_hierarchy::{
    CoreOrganization, ExtIdentityAlias, ExtIdentityLink, ExternalSystemCode, OrgDomainError,
    OrgKind, RefDirection, WriteFenceState, compute_hierarchy_path, rebase_subtree_path,
    reject_binary_uuid_as_prefixed_ulid, resolve_temporal_identity_across_merges,
    validate_non_overlapping_links,
};
pub use erp_sdk_org::{application, domain, ports, tenancy_hierarchy};

/// Organization directory command registration and PII vault evidence files.
pub mod adapters {
    pub use erp_sdk_org::adapters::dispatch;
    /// Atomic RFC 8785 JCS evidence file persistence facade over [`erp_sdk_org::adapters::evidence_files`].
    pub mod evidence_files {
        use std::path::Path;

        pub use erp_sdk_org::adapters::evidence_files::{
            load_json_evidence_file, replace_jcs_atomic,
        };

        use crate::pii_vault::{PiiVaultError, ScheduledRetentionMandate};

        /// Atomically persists scheduled retention mandates as canonical RFC 8785 JCS.
        pub fn persist_mandates_atomic_jcs(
            path: &Path,
            mandates: &[ScheduledRetentionMandate],
        ) -> Result<(), PiiVaultError> {
            replace_jcs_atomic(path, mandates, "retention mandates")
        }
    }
}

/// PostgreSQL 19.0 Dual-DB parity DDL for `core_organization`, `ref_direction`,
/// `ext_identity_link`, and `ext_identity_alias` with AiFina owner/column compatibility.
pub const PG19_HIERARCHY_DDL: &str =
    include_str!("../sql/0001_core_org_direction_and_identity_link.sql");

/// SQLite 3.54+ `STRICT` Dual-DB parity DDL for `core_organization`, `ref_direction`,
/// `ext_identity_link`, and `ext_identity_alias` with AiFina column compatibility.
pub const SQLITE_STRICT_HIERARCHY_DDL: &str =
    include_str!("../sql/0001_core_org_direction_and_identity_link_sqlite.sql");

/// PostgreSQL 19.0 Dual-DB parity DDL for the 6-table 152-FZ PII Vault, `pii_vault_org_kek`,
/// `pii_destruction_act` invoker view, legal-hold/completeness triggers, and paired `FORCE RLS`.
pub const PG19_PII_VAULT_DDL: &str = concat!(
    include_str!("../sql/0003_pii_vault_152fz_and_rkn179_act.sql"),
    include_str!("../sql/pii_vault_guards.sql")
);

/// SQLite 3.54+ `STRICT` Dual-DB parity DDL for the 6-table 152-FZ PII Vault, `pii_vault_org_kek`,
/// `pii_destruction_act` view, and parity legal-hold/WORM triggers.
pub const SQLITE_STRICT_PII_VAULT_DDL: &str = concat!(
    include_str!("../sql/0003_pii_vault_152fz_and_rkn179_act_sqlite.sql"),
    include_str!("../sql/pii_vault_guards_sqlite.sql")
);

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-org";

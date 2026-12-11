//! Pure Layer 2A domain model for L0..L3 tenancy hierarchy (`core_organization`,
//! `ref_direction` materialized paths, `ext_identity_link`, and `ext_identity_alias`).
//!
//! Strictly 0 DB/HTTP runtime dependencies (`0 sqlx`, `0 rusqlite`, `0 axum`).

mod external_identity;
pub use external_identity::ExtIdentityAlias;
pub use external_identity::ExtIdentityLink;
pub use external_identity::ExternalSystemCode;
pub use external_identity::reject_binary_uuid_as_prefixed_ulid;
pub use external_identity::resolve_temporal_identity_across_merges;
pub use external_identity::validate_non_overlapping_links;

use aifina_core::{OrgId, PartyId, PrefixedUlid, TenantId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by L0..L3 organization & identity hierarchy invariant checks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OrgDomainError {
    /// Virtual elimination entity must not have `self_party_id` or `tax_registration_id`.
    #[error(
        "VIRTUAL_ELIMINATION organization must have self_party_id = None and tax_registration_id = None"
    )]
    VirtualEliminationHasPartyOrTaxId,

    /// Invalid subdivision tax code (must be exactly 9 ASCII digits).
    #[error("invalid 9-digit branch tax code `{0}`")]
    InvalidBranchTaxCode(String),

    /// Invalid territory/municipality code (must be 8 or 11 ASCII digits).
    #[error("invalid 8/11-digit territory code `{0}`")]
    InvalidTerritoryCode(String),

    /// Invalid materialized hierarchy path.
    #[error("invalid hierarchy_path `{0}`")]
    InvalidHierarchyPath(String),

    /// Parent direction belongs to a different organization or invalid parent hierarchy.
    #[error("cross-org or cyclic direction parentage for `{0}`")]
    InvalidDirectionParentage(String),

    /// Temporal window is invalid (`valid_to <= valid_from` or superseded link without `valid_to`).
    #[error("invalid temporal window: valid_to ({valid_to}) <= valid_from ({valid_from})")]
    InvalidTemporalWindow {
        /// Window start timestamp.
        valid_from: i64,
        /// Window end timestamp.
        valid_to: i64,
    },

    /// Overlapping validity windows `[valid_from, valid_to)` detected for the same external identity.
    #[error(
        "overlapping temporal identity links for external_id `{external_id}` at timestamp {at_utc_ms}"
    )]
    OverlappingTemporalIdentity {
        /// External identifier with conflicting active links.
        external_id: String,
        /// Query or overlap start timestamp (Unix ms).
        at_utc_ms: i64,
    },

    /// Binary UUIDv7 / raw UUID casting into `PrefixedUlid` is strictly forbidden.
    #[error("binary UUID casting into PrefixedUlid is forbidden; use ext_identity_link: `{0}`")]
    BinaryUuidCastForbidden(String),

    /// Non-monotonic placement epoch rollback attempted.
    #[error("placement_epoch rollback forbidden ({current} -> {proposed})")]
    PlacementEpochRollback {
        /// Current epoch.
        current: i64,
        /// Proposed lower epoch.
        proposed: i64,
    },

    /// Invalid prefixed ULID or empty name.
    #[error("invalid identifier or field: {0}")]
    InvalidField(String),
}

/// Organization kind at Layer L2 (`ADR-011`, `DDL 02 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrgKind {
    /// Standard legal entity.
    LegalEntity,
    /// Sole proprietor.
    SoleProprietor,
    /// Virtual elimination entity for holding consolidation (must have `self_party_id = None`).
    VirtualElimination,
}

impl OrgKind {
    /// Canonical SQL enum string representation.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::LegalEntity => "LEGAL_ENTITY",
            Self::SoleProprietor => "SOLE_PROPRIETOR",
            Self::VirtualElimination => "VIRTUAL_ELIMINATION",
        }
    }
}

/// Local write fence state on `core_organization` (`ADR-009`, `DDL 02 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WriteFenceState {
    /// Normal read-write state.
    Active,
    /// Cutover drain freeze; mutations rejected with `55000 AXIOMA_PLACEMENT_FENCED`.
    DrainingFreeze,
    /// Evacuated to another pod; source copy is strictly read-only.
    MovedReadOnly,
    /// Archived read-only organization.
    ArchivedReadOnly,
}

impl WriteFenceState {
    /// Canonical SQL enum string representation.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::DrainingFreeze => "DRAINING_FREEZE",
            Self::MovedReadOnly => "MOVED_READ_ONLY",
            Self::ArchivedReadOnly => "ARCHIVED_READ_ONLY",
        }
    }
}

/// L2 Organization entity (`core_organization`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreOrganization {
    /// Primary key (`org_...`).
    pub id: OrgId,
    /// Owning L1 tenant/holding account (`ten_...`).
    pub tenant_account_id: Option<TenantId>,
    /// Organization kind.
    pub org_kind: OrgKind,
    /// Display name.
    pub name: String,
    /// Country/jurisdiction reference identifier.
    pub country_jurisdiction_id: String,
    /// Functional currency ISO 4217 code (e.g. `"RUB"`).
    pub functional_currency: String,
    /// Optional self-party (`None` required for `VirtualElimination`).
    pub self_party_id: Option<PartyId>,
    /// Optional non-unique statutory tax registration identifier (`None` for `VirtualElimination`).
    /// Multi-country identifiers and shared VAT group TRNs live in `party_identifiers` and `tax_group_memberships`.
    pub tax_registration_id: Option<String>,
    /// Monotonic placement epoch (`>= 1`).
    pub placement_epoch: i64,
    /// Local write fence state.
    pub write_fence_state: WriteFenceState,
    /// Canonical JSON settings string.
    pub settings_jcs: String,
    /// Monotonic period lock watermark (Unix ms).
    pub period_locked_until: Option<i64>,
    /// Creation timestamp (Unix ms).
    pub created_at_utc_ms: i64,
    /// Soft delete timestamp (Unix ms).
    pub deleted_at_utc_ms: Option<i64>,
}

impl CoreOrganization {
    /// Validates domain invariants for `core_organization`.
    pub fn validate(&self) -> Result<(), OrgDomainError> {
        if self.name.trim().is_empty() {
            return Err(OrgDomainError::InvalidField(
                "organization name must not be empty".to_owned(),
            ));
        }
        if self.placement_epoch < 1 {
            return Err(OrgDomainError::InvalidField(
                "placement_epoch must be >= 1".to_owned(),
            ));
        }
        if self.org_kind == OrgKind::VirtualElimination
            && (self.self_party_id.is_some() || self.tax_registration_id.is_some())
        {
            return Err(OrgDomainError::VirtualEliminationHasPartyOrTaxId);
        }
        Ok(())
    }

    /// Advances `placement_epoch` monotonically, rejecting any rollback.
    pub fn advance_placement_epoch(&mut self, next_epoch: i64) -> Result<(), OrgDomainError> {
        if next_epoch < self.placement_epoch {
            return Err(OrgDomainError::PlacementEpochRollback {
                current: self.placement_epoch,
                proposed: next_epoch,
            });
        }
        self.placement_epoch = next_epoch;
        Ok(())
    }
}

/// L3 Subdivision / Responsibility Center / Branch Unit (`ref_direction`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefDirection {
    /// Primary key (`dir_...`).
    pub id: PrefixedUlid,
    /// Owning L2 organization (`org_...`).
    pub org_id: OrgId,
    /// Optional parent direction within the same organization.
    pub parent_id: Option<PrefixedUlid>,
    /// Materialized path `/org_.../dir_.../` avoiding recursive CTEs.
    pub hierarchy_path: String,
    /// Subdivision display name.
    pub name: String,
    /// Bytewise sort key (`COLLATE "C"`).
    pub name_sort_key: String,
    /// Optional 9-digit branch tax sub-code (`kpp` SQL column).
    pub tax_sub_code: Option<String>,
    /// Optional 8- or 11-digit municipality/territory code (`oktmo` SQL column).
    pub territory_code: Option<String>,
    /// Active status flag.
    pub is_active: bool,
    /// Creation timestamp (Unix ms).
    pub created_at_utc_ms: i64,
}

impl RefDirection {
    /// Validates `RefDirection` field formats and materialized path invariants.
    pub fn validate(&self) -> Result<(), OrgDomainError> {
        if self.name.trim().is_empty() {
            return Err(OrgDomainError::InvalidField(
                "direction name must not be empty".to_owned(),
            ));
        }
        if let Some(code) = &self.tax_sub_code
            && !(code.len() == 9 && code.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(OrgDomainError::InvalidBranchTaxCode(code.clone()));
        }
        if let Some(code) = &self.territory_code
            && !((code.len() == 8 || code.len() == 11) && code.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(OrgDomainError::InvalidTerritoryCode(code.clone()));
        }
        if !self
            .hierarchy_path
            .starts_with(&format!("/{}/", self.org_id.as_str()))
            || !self
                .hierarchy_path
                .ends_with(&format!("/{}/", self.id.as_str()))
        {
            return Err(OrgDomainError::InvalidHierarchyPath(
                self.hierarchy_path.clone(),
            ));
        }
        if self.parent_id.as_ref() == Some(&self.id) {
            return Err(OrgDomainError::InvalidDirectionParentage(
                self.id.to_string(),
            ));
        }
        Ok(())
    }
}

/// Computes the deterministic materialized `hierarchy_path` for a node in `ref_direction`.
pub fn compute_hierarchy_path(
    org_id: &OrgId,
    parent: Option<&RefDirection>,
    node_id: &PrefixedUlid,
) -> Result<String, OrgDomainError> {
    match parent {
        None => Ok(format!("/{}/{}/", org_id.as_str(), node_id.as_str())),
        Some(p) => {
            if &p.org_id != org_id {
                return Err(OrgDomainError::InvalidDirectionParentage(p.id.to_string()));
            }
            if &p.id == node_id {
                return Err(OrgDomainError::InvalidDirectionParentage(
                    node_id.to_string(),
                ));
            }
            if !p.hierarchy_path.ends_with('/') {
                return Err(OrgDomainError::InvalidHierarchyPath(
                    p.hierarchy_path.clone(),
                ));
            }
            Ok(format!("{}{}/", p.hierarchy_path, node_id.as_str()))
        }
    }
}

/// Rebases a descendant `hierarchy_path` when an ancestor subtree moves from `old_prefix` to `new_prefix`.
pub fn rebase_subtree_path(
    current_path: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<String, OrgDomainError> {
    let Some(suffix) = current_path.strip_prefix(old_prefix) else {
        return Err(OrgDomainError::InvalidHierarchyPath(
            current_path.to_owned(),
        ));
    };
    Ok(format!("{new_prefix}{suffix}"))
}

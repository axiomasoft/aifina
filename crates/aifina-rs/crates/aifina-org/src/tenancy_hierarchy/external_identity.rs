use super::*;

/// Supported external systems in `ext_identity_link` (`DDL 02 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExternalSystem {
    /// FlexCRM sibling.
    Flexcrm,
    /// Billium sibling.
    Billium,
    /// Vaulter storage.
    Vaulter,
    /// Tariffler billing.
    Tariffler,
    /// AiResto sibling.
    Airesto,
    /// Agelto sibling.
    Agelto,
    /// Diadoc EDO.
    Diadoc,
    /// Saby EDO.
    Saby,
    /// Legacy ERP migration.
    OnecMigration,
    /// Marketplace WB.
    WbApi,
    /// Marketplace Ozon.
    OzonApi,
    /// Marketplace YM.
    YmApi,
}

impl ExternalSystem {
    /// Canonical SQL enum string representation.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::Flexcrm => "FLEXCRM",
            Self::Billium => "BILLIUM",
            Self::Vaulter => "VAULTER",
            Self::Tariffler => "TARIFFLER",
            Self::Airesto => "AIRESTO",
            Self::Agelto => "AGELTO",
            Self::Diadoc => "DIADOC",
            Self::Saby => "SABY",
            Self::OnecMigration => "ONEC_MIGRATION",
            Self::WbApi => "WB_API",
            Self::OzonApi => "OZON_API",
            Self::YmApi => "YM_API",
        }
    }
}

/// Temporal mapping between external UUIDv7/BIGINT IDs and internal `PrefixedUlid` (`ext_identity_link`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtIdentityLink {
    /// Primary key (`ext_...`).
    pub id: PrefixedUlid,
    /// Owning organization (`org_...`).
    pub org_id: OrgId,
    /// External source system.
    pub external_system: ExternalSystem,
    /// Logical entity kind (e.g. `"counterparty"`, `"contract"`).
    pub entity_kind: String,
    /// External string identifier (e.g. UUIDv7 string or external code).
    pub external_id: String,
    /// Optional native external BIGINT ID.
    pub external_bigint_id: Option<i64>,
    /// Target immutable internal `PrefixedUlid`.
    pub internal_ulid: PrefixedUlid,
    /// Inclusive validity start timestamp (Unix ms).
    pub valid_from: i64,
    /// Exclusive validity end timestamp (Unix ms).
    pub valid_to: Option<i64>,
    /// Superseded link ID when merged/replaced.
    pub superseded_by_link_id: Option<PrefixedUlid>,
    /// Creation timestamp (Unix ms).
    pub created_at_utc_ms: i64,
}

impl ExtIdentityLink {
    /// Validates temporal window `[valid_from, valid_to)`, closed bound for superseded links,
    /// and non-empty fields.
    pub fn validate(&self) -> Result<(), OrgDomainError> {
        if let Some(vt) = self.valid_to
            && vt <= self.valid_from
        {
            return Err(OrgDomainError::InvalidTemporalWindow {
                valid_from: self.valid_from,
                valid_to: vt,
            });
        }
        if self.superseded_by_link_id.is_some() && self.valid_to.is_none() {
            return Err(OrgDomainError::InvalidField(
                "superseded ext_identity_link must set a finite valid_to bound".to_owned(),
            ));
        }
        if self.entity_kind.trim().is_empty() || self.external_id.trim().is_empty() {
            return Err(OrgDomainError::InvalidField(
                "entity_kind and external_id must be non-empty".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns `true` if this link's `[valid_from, valid_to)` overlaps `other`'s window.
    #[must_use]
    pub fn overlaps_window(&self, other: &Self) -> bool {
        let other_starts_before_self_ends = self.valid_to.is_none_or(|vt| other.valid_from < vt);
        let self_starts_before_other_ends = other.valid_to.is_none_or(|vt| self.valid_from < vt);
        other_starts_before_self_ends && self_starts_before_other_ends
    }

    /// Returns `true` if this link is active at `at_utc_ms`.
    #[must_use]
    pub fn is_active_at(&self, at_utc_ms: i64) -> bool {
        at_utc_ms >= self.valid_from && self.valid_to.is_none_or(|vt| at_utc_ms < vt)
    }
}

/// Validates that no two [`ExtIdentityLink`] rows for the same `(org_id, external_system, entity_kind, external_id)`
/// have overlapping `[valid_from, valid_to)` windows.
pub fn validate_non_overlapping_links(links: &[ExtIdentityLink]) -> Result<(), OrgDomainError> {
    for (i, a) in links.iter().enumerate() {
        a.validate()?;
        for b in &links[(i + 1)..] {
            if a.org_id == b.org_id
                && a.external_system == b.external_system
                && a.entity_kind == b.entity_kind
                && a.external_id == b.external_id
                && a.overlaps_window(b)
            {
                return Err(OrgDomainError::OverlappingTemporalIdentity {
                    external_id: a.external_id.clone(),
                    at_utc_ms: a.valid_from.max(b.valid_from),
                });
            }
        }
    }
    Ok(())
}

/// Merge redirection entry (`ext_identity_alias`, `OPUS-Z5-21`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtIdentityAlias {
    /// Primary key (`ext_...`).
    pub id: PrefixedUlid,
    /// Owning organization (`org_...`).
    pub org_id: OrgId,
    /// External source system.
    pub external_system: ExternalSystem,
    /// Logical entity kind.
    pub entity_kind: String,
    /// Retired/merged external identifier.
    pub alias_external_id: String,
    /// Surviving canonical link identifier (`ext_...`).
    pub canonical_link_id: PrefixedUlid,
    /// Surviving canonical internal `PrefixedUlid`.
    pub canonical_internal_ulid: PrefixedUlid,
    /// Merge timestamp (Unix ms).
    pub merged_at_utc_ms: i64,
    /// Creation timestamp (Unix ms).
    pub created_at_utc_ms: i64,
}

/// Rejects any attempt to cast a raw UUIDv7 / UUID string directly into a [`PrefixedUlid`].
pub fn reject_binary_uuid_as_prefixed_ulid(
    expected_prefix: &'static str,
    raw: &str,
) -> Result<PrefixedUlid, OrgDomainError> {
    PrefixedUlid::parse_with_prefix(expected_prefix, raw)
        .map_err(|_| OrgDomainError::BinaryUuidCastForbidden(raw.to_owned()))
}

/// Resolves an external identifier at `at_utc_ms` across both `ext_identity_link` and `ext_identity_alias`.
///
/// Fails closed with [`OrgDomainError::OverlappingTemporalIdentity`] if more than one temporal
/// slice matches `(org_id, system, entity_kind, external_id)` at `at_utc_ms`.
pub fn resolve_temporal_identity_across_merges(
    links: &[ExtIdentityLink],
    aliases: &[ExtIdentityAlias],
    org_id: &OrgId,
    system: ExternalSystem,
    entity_kind: &str,
    external_id: &str,
    at_utc_ms: i64,
) -> Result<Option<PrefixedUlid>, OrgDomainError> {
    // 1. Direct temporal slice match for `external_id` at `at_utc_ms` (strictly unique!).
    let mut matched: Option<&ExtIdentityLink> = None;
    for link in links {
        if &link.org_id == org_id
            && link.external_system == system
            && link.entity_kind == entity_kind
            && link.external_id == external_id
            && link.is_active_at(at_utc_ms)
        {
            if matched.is_some() {
                return Err(OrgDomainError::OverlappingTemporalIdentity {
                    external_id: external_id.to_owned(),
                    at_utc_ms,
                });
            }
            matched = Some(link);
        }
    }
    if let Some(link) = matched {
        return Ok(Some(link.internal_ulid.clone()));
    }

    // 2. Follow merge redirection in `ext_identity_alias` when `at_utc_ms >= merged_at`.
    if let Some(alias) = aliases.iter().find(|a| {
        &a.org_id == org_id
            && a.external_system == system
            && a.entity_kind == entity_kind
            && a.alias_external_id == external_id
            && at_utc_ms >= a.merged_at_utc_ms
    }) {
        return Ok(Some(alias.canonical_internal_ulid.clone()));
    }

    Ok(None)
}

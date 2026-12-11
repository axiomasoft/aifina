//! Multi-country entity timezone and Multi-Cell Data Residency Pod metadata (`entity_timezone`, `region_pod`).
//!
//! Ensures PII remains pinned to its regional residency cell (`RU-Pod`, `KZ-Pod`, `AE-Pod`, `BY-Pod`)
//! while holding consolidation replicates only anonymized GL balances and pseudonymized IC IDs.

use serde::{Deserialize, Serialize};

use crate::tenancy_hierarchy::OrgDomainError;

/// Maximum IANA timezone identifier length.
pub const MAX_TIMEZONE_LEN: usize = 64;
/// Maximum residency pod identifier length.
pub const MAX_REGION_POD_LEN: usize = 64;

/// Validated IANA entity timezone (e.g. `"UTC"`, `"Asia/Dubai"`, `"Asia/Almaty"`, `"Europe/Minsk"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntityTimezone(String);

impl EntityTimezone {
    /// Parses and validates an IANA timezone identifier.
    pub fn parse(raw: impl Into<String>) -> Result<Self, OrgDomainError> {
        let value = raw.into();
        if value.is_empty()
            || value.len() > MAX_TIMEZONE_LEN
            || value.starts_with('/')
            || value.ends_with('/')
            || value.contains("..")
            || value.contains("//")
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
        {
            return Err(OrgDomainError::InvalidField(format!(
                "invalid entity_timezone `{value}`"
            )));
        }
        Ok(Self(value))
    }

    /// Canonical UTC timezone.
    #[must_use]
    pub fn utc() -> Self {
        Self("UTC".to_owned())
    }

    /// Underlying IANA timezone string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for EntityTimezone {
    fn default() -> Self {
        Self::utc()
    }
}

/// Cross-pod replication boundary for Multi-Cell Federated Consolidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PodReplicationPolicy {
    /// No cross-pod replication; entity operates exclusively within its home residency cell.
    LocalOnly,
    /// Holding consolidation replicates only anonymized GL balances & pseudonymized IC IDs (0 PII).
    AnonymizedGlSummaryOnly,
}

/// Data Residency Pod descriptor (`region_pod` metadata on `core_organization`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegionPod {
    /// Stable cell/pod identifier (e.g. `"ae-pod-01"`, `"kz-pod-01"`, `"ru-pod-01"`).
    pub pod_id: String,
    /// Two-letter uppercase ISO 3166-1 alpha-2 residency jurisdiction code.
    pub jurisdiction_code: String,
    /// When `true`, raw PII rows must never leave this residency pod.
    pub pii_residency_locked: bool,
    /// Cross-pod consolidation replication policy.
    pub replication_policy: PodReplicationPolicy,
}

impl RegionPod {
    /// Validates pod identifier and ISO-2 jurisdiction code.
    pub fn validate(&self) -> Result<(), OrgDomainError> {
        let valid_pod = !self.pod_id.is_empty()
            && self.pod_id.len() <= MAX_REGION_POD_LEN
            && self
                .pod_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !valid_pod {
            return Err(OrgDomainError::InvalidField(format!(
                "invalid region_pod `{}`",
                self.pod_id
            )));
        }
        let valid_iso = self.jurisdiction_code.len() == 2
            && self
                .jurisdiction_code
                .bytes()
                .all(|b| b.is_ascii_uppercase());
        if !valid_iso {
            return Err(OrgDomainError::InvalidField(format!(
                "region_pod jurisdiction_code must be 2 uppercase ASCII letters, got `{}`",
                self.jurisdiction_code
            )));
        }
        Ok(())
    }
}

/// Organization-level residency & civil-time metadata attached to `core_organization`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgResidencyMetadata {
    /// Entity civil timezone used for fiscal cutoffs and e-invoicing timestamps.
    #[serde(default)]
    pub entity_timezone: EntityTimezone,
    /// Optional Data Residency Pod assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_pod: Option<RegionPod>,
}

impl OrgResidencyMetadata {
    /// Validates both timezone and optional residency pod metadata.
    pub fn validate(&self) -> Result<(), OrgDomainError> {
        EntityTimezone::parse(self.entity_timezone.as_str())?;
        if let Some(pod) = &self.region_pod {
            pod.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_entity_timezones_and_residency_pods() -> Result<(), OrgDomainError> {
        for tz in ["UTC", "Asia/Dubai", "Asia/Almaty", "Europe/Minsk"] {
            assert_eq!(EntityTimezone::parse(tz)?.as_str(), tz);
        }
        for bad in ["", "/UTC", "Asia//Dubai", "Asia/Dubai ", "../etc"] {
            assert!(EntityTimezone::parse(bad).is_err(), "{bad}");
        }

        let pod = RegionPod {
            pod_id: "ae-pod-01".to_owned(),
            jurisdiction_code: "AE".to_owned(),
            pii_residency_locked: true,
            replication_policy: PodReplicationPolicy::AnonymizedGlSummaryOnly,
        };
        pod.validate()?;

        let meta = OrgResidencyMetadata {
            entity_timezone: EntityTimezone::parse("Asia/Dubai")?,
            region_pod: Some(pod),
        };
        meta.validate()?;

        let bad_pod = RegionPod {
            pod_id: "AE-POD".to_owned(),
            jurisdiction_code: "AE".to_owned(),
            pii_residency_locked: true,
            replication_policy: PodReplicationPolicy::LocalOnly,
        };
        assert!(bad_pod.validate().is_err());

        // Confirm UNIQUE(tax_id) was dropped from BOTH dialects in favor of non-unique lookup index.
        assert!(
            !crate::PG19_HIERARCHY_DDL
                .contains("CREATE UNIQUE INDEX IF NOT EXISTS core_organization_tax_reg_uq")
        );
        assert!(
            !crate::SQLITE_STRICT_HIERARCHY_DDL
                .contains("CREATE UNIQUE INDEX IF NOT EXISTS core_organization_tax_reg_uq")
        );
        assert!(crate::PG19_HIERARCHY_DDL.contains("entity_timezone"));
        assert!(crate::PG19_HIERARCHY_DDL.contains("region_pod"));
        assert!(crate::SQLITE_STRICT_HIERARCHY_DDL.contains("entity_timezone"));
        assert!(crate::SQLITE_STRICT_HIERARCHY_DDL.contains("region_pod"));
        Ok(())
    }
}

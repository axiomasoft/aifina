//! Portal-ready `.atcp/2.0` regulatory & compliance pack catalog contract (`PackCatalogPort`).
//!
//! Pure Layer 0 traits and RFC 8785 JCS DTOs only (`0` Portal logic, `0` country tokens).

use aifina_core::{BusinessDate, OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// Canonical schema version identifier for `.atcp` v2 manifests.
pub const ATCP_V2_SCHEMA_VERSION: &str = "atcp/2.0";

/// Inclusive-start, optional-end effective business date window for a pack manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectivePeriod {
    /// First business date (`YYYY-MM-DD`) on which this pack takes effect.
    pub valid_from: BusinessDate,
    /// Optional exclusive/terminal business date (`YYYY-MM-DD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
}

/// Content-addressed blob reference listed in an [`AtcpV2Manifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CasBlobEntry {
    /// Logical archive-relative path (POSIX forward slashes, no `..`).
    pub path: String,
    /// Lowercase SHA-256 hex digest of the blob payload.
    pub sha256_hex: String,
    /// Exact payload size in bytes.
    pub size_bytes: u64,
    /// Canonical media type (e.g. `"application/json"`, `"application/xml"`).
    pub media_type: String,
}

/// Chunked large-dictionary index entry for incremental CAS downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkedDictIndexEntry {
    /// Logical dictionary identifier (e.g. `"okved2"`, `"municipality_codes"`).
    pub dict_key: String,
    /// Zero-based chunk ordinal.
    pub chunk_index: u32,
    /// Total chunks comprising `dict_key`.
    pub chunk_count: u32,
    /// SHA-256 hex digest referencing the chunk blob in CAS.
    pub blob_sha256_hex: String,
    /// Number of logical entries stored in this chunk.
    pub entry_count: u64,
}

/// Frozen Portal-ready `.atcp` v2 manifest DTO (`atcp/2.0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AtcpV2Manifest {
    /// Schema tag; MUST equal [`ATCP_V2_SCHEMA_VERSION`] (`"atcp/2.0"`).
    pub schema_version: String,
    /// Stable logical pack identifier.
    pub pack_id: String,
    /// ISO 3166-1 alpha-2 jurisdiction code (data value only).
    pub jurisdiction: String,
    /// Monotonic pack release version string.
    pub version: String,
    /// Lowercase SHA-256 hex digest of the immutable `.atcp` archive.
    pub pack_sha256: String,
    /// Business date window covered by this pack.
    pub effective_period: EffectivePeriod,
    /// Optional `pack_sha256` of an earlier release retroactively amended by this pack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_amendment_of: Option<String>,
    /// Explicit network host/endpoint allowlist permitted for pack connectors.
    #[serde(default)]
    pub network_allowlist: Vec<String>,
    /// Optional entitlement slot key required to fetch newer releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_required: Option<String>,
    /// Content-addressed blobs included in or referenced by this pack.
    #[serde(default)]
    pub cas_blobs: Vec<CasBlobEntry>,
    /// Chunked dictionary index entries for large reference catalogs.
    #[serde(default)]
    pub chunked_dict_index: Vec<ChunkedDictIndexEntry>,
}

impl AtcpV2Manifest {
    /// Validates the frozen `atcp/2.0` schema tag and SHA-256 digest structure.
    pub fn validate_contract(&self) -> Result<(), ProblemDetails> {
        let invalid = |detail: &str| {
            ProblemDetails::from_code("aifina.pack_catalog.invalid_manifest", detail)
                .with_status(422)
        };
        if self.schema_version != ATCP_V2_SCHEMA_VERSION {
            return Err(invalid("schema_version must equal `atcp/2.0`"));
        }
        if self.pack_sha256.len() != 64 || !self.pack_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("pack_sha256 must be 64 hexadecimal chars"));
        }
        if let Some(end) = self.effective_period.valid_to
            && end < self.effective_period.valid_from
        {
            return Err(invalid("effective_period.valid_to precedes valid_from"));
        }
        Ok(())
    }
}

/// Catalog lookup filter for [`PackCatalogPort::list_manifests`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackCatalogQuery {
    /// Optional ISO jurisdiction filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    /// Optional release channel filter (e.g. `"stable"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Whether to include retroactive amendment manifests.
    #[serde(default)]
    pub include_retroactive: bool,
}

/// Catalog listing entry binding an [`AtcpV2Manifest`] to its TUF target path and publish time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackCatalogEntry {
    /// Verified `.atcp/2.0` manifest metadata.
    pub manifest: AtcpV2Manifest,
    /// Publication timestamp in Unix epoch milliseconds.
    pub published_at_utc_ms: i64,
    /// TUF target path within the repository metadata.
    pub tuf_target_path: String,
}

/// Portal-ready read-only pack catalog port (`0` Portal implementation logic in Layer 0).
pub trait PackCatalogPort: Send + Sync {
    /// Lists available pack manifests visible to `org_id` matching `query`.
    fn list_manifests<'a>(
        &'a self,
        org_id: &'a OrgId,
        query: &'a PackCatalogQuery,
    ) -> BoxFuture<'a, Result<Vec<PackCatalogEntry>, ProblemDetails>>;

    /// Resolves a specific pack manifest by its exact `pack_sha256` digest.
    fn fetch_manifest_by_sha256<'a>(
        &'a self,
        org_id: &'a OrgId,
        pack_sha256: &'a str,
    ) -> BoxFuture<'a, Result<Option<AtcpV2Manifest>, ProblemDetails>>;

    /// Downloads a content-addressed blob referenced by `cas_blobs` or `chunked_dict_index`.
    fn fetch_cas_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, ProblemDetails>>;
}

#[cfg(test)]
mod tests {
    use aifina_core::canonicalize_jcs_string;

    use super::*;

    #[test]
    fn atcp_v2_manifest_validates_and_roundtrips_jcs() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = AtcpV2Manifest {
            schema_version: ATCP_V2_SCHEMA_VERSION.to_owned(),
            pack_id: "jurisdiction-base-2026".to_owned(),
            jurisdiction: "ZZ".to_owned(),
            version: "2026.4.1".to_owned(),
            pack_sha256: "b".repeat(64),
            effective_period: EffectivePeriod {
                valid_from: BusinessDate::parse("2026-01-01")?,
                valid_to: Some(BusinessDate::parse("2027-01-01")?),
            },
            retroactive_amendment_of: Some("a".repeat(64)),
            network_allowlist: vec!["api.example.invalid".to_owned()],
            slot_required: Some("regcontent.base".to_owned()),
            cas_blobs: vec![CasBlobEntry {
                path: "rules/rates.json".to_owned(),
                sha256_hex: "c".repeat(64),
                size_bytes: 1024,
                media_type: "application/json".to_owned(),
            }],
            chunked_dict_index: vec![ChunkedDictIndexEntry {
                dict_key: "activity_codes".to_owned(),
                chunk_index: 0,
                chunk_count: 2,
                blob_sha256_hex: "d".repeat(64),
                entry_count: 5000,
            }],
        };
        assert!(manifest.validate_contract().is_ok());

        let jcs = canonicalize_jcs_string(&manifest)?;
        let decoded: AtcpV2Manifest = serde_json::from_str(&jcs)?;
        assert_eq!(decoded, manifest);

        let mut bad = manifest;
        bad.schema_version = "atcp/1.0".to_owned();
        assert!(bad.validate_contract().is_err());
        Ok(())
    }
}

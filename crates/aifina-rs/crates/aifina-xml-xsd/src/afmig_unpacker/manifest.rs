use super::*;

/// Single file entry declaration inside `.afmig` `manifest.json`
/// (`extraction-manifest.v1.schema.json#/$defs/fileDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifestFile {
    /// Relative path inside the `.afmig` archive (`archive_path` in v1 schema; `path` accepted as alias).
    #[serde(alias = "path")]
    pub archive_path: String,
    /// Optional semantic slice role (`COA_CUSTOM`, `CONTROL_OSV`, `SUBLEDGER_*`, etc.).
    #[serde(default)]
    pub role: Option<String>,
    /// Optional extractor adapter status (`EXTRACTED`, `NOT_APPLICABLE`, `UNIMPLEMENTED_ADAPTER`).
    #[serde(default)]
    pub adapter_status: Option<String>,
    /// Optional expected row count for JSONL slices.
    #[serde(default)]
    pub row_count: Option<u64>,
    /// Optional expected uncompressed byte count (`uncompressed_bytes` in v1 schema; `bytes` alias).
    #[serde(default, alias = "bytes")]
    pub uncompressed_bytes: Option<u64>,
    /// Expected lowercase hex `SHA-256` digest (at least one of `sha256` or `blake3` is mandatory).
    #[serde(default)]
    pub sha256: Option<String>,
    /// Optional expected lowercase hex `BLAKE3` digest.
    #[serde(default)]
    pub blake3: Option<String>,
    /// Optional debit control sum in exact stringified kopecks.
    #[serde(default)]
    pub sum_debit_minor_str: Option<String>,
    /// Optional credit control sum in exact stringified kopecks.
    #[serde(default)]
    pub sum_credit_minor_str: Option<String>,
}

/// Parsed `.afmig` container `manifest.json` matching `extraction-manifest.v1.schema.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifest {
    /// Semantic version of the extraction manifest schema (`"1.0.0"`).
    #[serde(default)]
    pub schema_version: Option<String>,
    /// Canonical container identifier (`"afmig/1"`).
    #[serde(default, alias = "schema")]
    pub package_format: Option<String>,
    /// Optional unique 1C UUID or 26-char ULID of the extraction run.
    #[serde(default)]
    pub extraction_id: Option<String>,
    /// Optional ISO-8601 UTC seal timestamp.
    #[serde(default)]
    pub extracted_at_utc: Option<String>,
    /// Optional `AiFina_Extractor.epf` release version.
    #[serde(default)]
    pub extractor_version: Option<String>,
    /// Optional 1C donor topology (`ACCOUNTING_SINGLE`, `COMPOSITE_MULTI_BASE`, `OPERATIONAL_ONLY`).
    #[serde(default)]
    pub donor_topology: Option<String>,
    /// Optional structured `donor_infobase` metadata object.
    #[serde(default)]
    pub donor_infobase: Option<serde_json::Value>,
    /// Optional `cutoff_boundary` metadata object.
    #[serde(default)]
    pub cutoff_boundary: Option<serde_json::Value>,
    /// Optional `control_totals` metadata object.
    #[serde(default)]
    pub control_totals: Option<serde_json::Value>,
    /// Declared archive payload files with mandatory expected digests.
    #[serde(default)]
    pub files: Vec<AfmigManifestFile>,
}

impl AfmigManifest {
    pub(super) fn validate_contract(&self) -> Result<String, XmlXsdError> {
        let pkg_fmt = self
            .package_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                XmlXsdError::AfmigContainerInvalid(
                    "manifest.json missing required 'package_format' (expected 'afmig/1')"
                        .to_owned(),
                )
            })?;
        if pkg_fmt != "afmig/1" {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "unsupported manifest package_format '{pkg_fmt}' (expected 'afmig/1')"
            )));
        }

        let schema_ver = self
            .schema_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                XmlXsdError::AfmigContainerInvalid(
                    "manifest.json missing required 'schema_version' (expected '1.0.0')".to_owned(),
                )
            })?;
        if schema_ver != "1.0.0" {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "unsupported manifest schema_version '{schema_ver}' (expected '1.0.0')"
            )));
        }

        if self.files.is_empty() {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "manifest.json 'files' array must not be empty".to_owned(),
            ));
        }

        let mut seen = BTreeSet::new();
        for f in &self.files {
            validate_archive_entry_path(&f.archive_path)?;
            if f.archive_path == "manifest.json" {
                return Err(XmlXsdError::AfmigContainerInvalid(
                    "manifest.json must not list itself in 'files'".to_owned(),
                ));
            }
            if !seen.insert(f.archive_path.clone()) {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "duplicate file entry '{}' in manifest.json",
                    f.archive_path
                )));
            }
            let has_sha = f.sha256.as_deref().is_some_and(is_valid_hex_64);
            let has_b3 = f.blake3.as_deref().is_some_and(is_valid_hex_64);
            if f.sha256.is_some() && !has_sha {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid sha256 hex digest for '{}' in manifest.json (expected 64 hex chars)",
                    f.archive_path
                )));
            }
            if f.blake3.is_some() && !has_b3 {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid blake3 hex digest for '{}' in manifest.json (expected 64 hex chars)",
                    f.archive_path
                )));
            }
            if !has_sha && !has_b3 {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "manifest file '{}' must declare a valid 64-hex sha256 or blake3 digest",
                    f.archive_path
                )));
            }
        }

        Ok(format!("{pkg_fmt}@{schema_ver}"))
    }
}

fn is_valid_hex_64(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Unpack policy for `.afmig` containers (`ADR-055`). Caller-supplied values are strictly clamped
/// to the hard ceilings in `ZipGuardPolicy::afmig_strict()` (`128 MiB`, `4096` entries, `50:1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AfmigUnpackPolicy {
    /// Maximum cumulative decompressed bytes (clamped to `<= 128 MiB`).
    pub max_unpacked_bytes: u64,
    /// Maximum compression ratio (clamped to `<= 50:1`).
    pub max_compression_ratio: u64,
    /// Maximum entries in the archive (clamped to `<= 4096`).
    pub max_entries: usize,
    /// Require `manifest.json` to be present and every declared/observed chunk digest to match.
    pub require_manifest: bool,
}

impl Default for AfmigUnpackPolicy {
    fn default() -> Self {
        let strict = ZipGuardPolicy::afmig_strict();
        Self {
            max_unpacked_bytes: strict.max_unpacked_bytes,
            max_compression_ratio: strict.max_compression_ratio,
            max_entries: strict.max_entries,
            require_manifest: true,
        }
    }
}

impl AfmigUnpackPolicy {
    /// Converts to a `ZipGuardPolicy` strictly clamped to hard `.afmig` ceilings.
    #[must_use]
    pub fn to_clamped_zip_policy(&self) -> ZipGuardPolicy {
        let hard = ZipGuardPolicy::afmig_strict();
        let requested = ZipGuardPolicy {
            max_unpacked_bytes: self.max_unpacked_bytes,
            max_single_entry_bytes: self.max_unpacked_bytes,
            max_compression_ratio: self.max_compression_ratio,
            max_entries: self.max_entries,
            forbid_macros: true,
        };
        requested.clamped_to(hard)
    }
}

/// Streaming verification summary for a single `.afmig` payload entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigChunkReport {
    /// Relative path inside `.afmig`.
    pub path: String,
    /// Actual streamed uncompressed byte count.
    pub bytes: u64,
    /// Computed lowercase hex `SHA-256` digest.
    pub sha256: String,
    /// Computed lowercase hex `BLAKE3` digest.
    pub blake3: String,
    /// Number of JSONL records (for `.jsonl`/`.ndjson`) or XML objects (for `.xml`).
    pub record_count: u64,
    /// Detected `EnterpriseData` version if the entry was an `EnterpriseData` XML batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enterprise_data_version: Option<String>,
}

/// Complete verification & unpack report for an `.afmig` container (RFC 8785 JCS serializable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigUnpackReport {
    /// Manifest format & schema identifier (e.g. `afmig/1@1.0.0`).
    pub manifest_schema: String,
    /// Total unpacked bytes across all entries.
    pub total_unpacked_bytes: u64,
    /// Total number of verified entries.
    pub entry_count: usize,
    /// Per-chunk streaming reports.
    pub chunks: Vec<AfmigChunkReport>,
}

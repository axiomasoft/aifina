//! Organization full-archive manifest contract (`aifina.org_archive.v1`, I34).
//!
//! Strictly separates three independent artifacts:
//! - Full organization archive (`aifina.org_archive.v1`) — single-org consistent snapshot with
//!   explicit class inventories, original blobs, reconciliation queue, and exclusions.
//! - Local encrypted database backup (`aifina.backup.v1`) — node-level SQLite snapshot.
//! - Single-document sealed manifest (`doc_archive_manifest`) — one primary document + signature.
//! - F14 report export (`reports.osv`) — filtered analytical projection only.

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Canonical schema version for full organization archive manifests.
pub const ORG_ARCHIVE_SCHEMA_VERSION: &str = "aifina.org_archive.v1";
/// Canonical archive kind marker for full organization exports.
pub const ORG_ARCHIVE_KIND: &str = "organization_full_archive";
/// Legacy local backup format recognized by the reduced reader.
pub const LEGACY_BACKUP_FORMAT_VERSION: &str = "aifina.backup.v1";
/// Capability required to request or download a full organization archive.
pub const FULL_EXPORT_CAPABILITY: &str = "org.archive.full_export";

/// Mandatory sections required by every compliant `aifina.org_archive.v1` reader.
pub const KNOWN_REQUIRED_SECTIONS: &[&str] = &[
    "classes",
    "controlTotalsByBookCurrency",
    "documents",
    "artifacts",
    "pendingQueue",
    "exclusions",
    "requestIdentity",
];

/// Items that MUST NEVER be carried as live/included data in an organization archive.
pub const FORBIDDEN_INCLUDED_SECTIONS: &[&str] = &[
    "active_sessions",
    "service_secrets",
    "delegate_grants",
    "active_payment_orders",
    "retention_keyring",
    "foreign_orgs",
];

/// Canonical data classes inventoried inside an organization full archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveDataClass {
    /// Reference catalogs scoped to the organization.
    ReferenceData,
    /// Primary and accounting documents and versions.
    Documents,
    /// Inter-document, advance, settlement, and attachment links.
    Links,
    /// Ledger movements and control balances per book and currency.
    Movements,
    /// Raw original files and detached cryptographic signatures.
    Originals,
    /// Change audit trail and changelog history.
    AuditHistory,
    /// Command and external-effect receipts.
    Receipts,
    /// Pending queue items and idempotency keys (reconciliation only, never replayed).
    Queue,
}

/// All 8 required data classes.
pub const ALL_DATA_CLASSES: &[ArchiveDataClass] = &[
    ArchiveDataClass::ReferenceData,
    ArchiveDataClass::Documents,
    ArchiveDataClass::Links,
    ArchiveDataClass::Movements,
    ArchiveDataClass::Originals,
    ArchiveDataClass::AuditHistory,
    ArchiveDataClass::Receipts,
    ArchiveDataClass::Queue,
];

/// Completeness flag; MUST be `Incomplete` whenever any required item is missing or corrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveCompleteness {
    /// Every class and mandatory original verified at `snapshot_position`.
    Complete,
    /// One or more items missing, corrupt, or excluded; act MUST NOT be issued.
    Incomplete,
}

/// Last confirmed operation recorded for fail-closed reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LastConfirmedOp {
    /// Command or operation identifier.
    pub op_id: String,
    /// Monotonic position at commit time.
    pub position: u64,
    /// Commit timestamp in Unix epoch seconds UTC.
    pub committed_at_utc: u64,
}

/// Position of an external stream captured alongside the database snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalLogPosition {
    /// Stream name (e.g. `edo.outbox`, `tks.receipts`).
    pub stream: String,
    /// Stream watermark string.
    pub position: String,
}

/// Explicit exception preventing completeness confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveException {
    /// Affected data class name.
    pub data_class: String,
    /// Missing or failing item ID.
    pub item_id: String,
    /// Machine/human-readable reason.
    pub reason: String,
    /// Responsible role/owner to resolve the gap.
    pub owner: String,
}

/// External dependency required or excluded when opening the archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalDependency {
    /// Dependency identifier.
    pub name: String,
    /// Kind (`external_keyring`, `signed_pack`, `skzi_verifier`, etc.).
    pub kind: String,
    /// Whether the recipient needs it just to read the archive.
    pub required_for_read: bool,
    /// Notes for recipient verification.
    pub notes: String,
}

/// Agreement on how a verified recipient opens protected originals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtectedOriginalsAccess {
    /// Wrapping/access mode.
    pub mode: String,
    /// Whether the recipient identity was verified server-side.
    pub recipient_verified: bool,
    /// Key-wrapping specification identifier (zero secret material).
    pub key_wrapping_spec: String,
}

/// Idempotent archive request binding and E60 post-termination metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveRequestIdentity {
    /// Request identifier.
    pub request_id: String,
    /// Client/caller idempotency key for safe replay of the exact snapshot.
    pub idempotency_key: String,
    /// SHA-256 hex digest of the canonical request parameters.
    pub content_digest_hex: String,
    /// Request timestamp in Unix epoch seconds UTC.
    pub requested_at_utc: u64,
    /// Expiry timestamp in Unix epoch seconds UTC.
    pub expires_at_utc: u64,
    /// Separate E60 post-termination archive authorization reference, when terminated.
    pub post_termination_auth_ref: Option<String>,
}

/// Compatibility declaration allowing older readers to fail closed safely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReaderCompat {
    /// Minimum reader version allowed to restore this bundle.
    pub min_reader_version: String,
    /// Writer version that produced this manifest.
    pub current_writer_version: String,
    /// Sections that MUST be understood by a reader before restore proceeds.
    pub required_sections: Vec<String>,
    /// Sections that an older compatible reader may safely ignore.
    pub optional_sections: Vec<String>,
}

/// Independent verification inventory for one archive data class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveClassInventory {
    /// Data class identifier.
    pub data_class: ArchiveDataClass,
    /// Number of rows/items in this class.
    pub row_count: u64,
    /// Total uncompressed bytes of this class.
    pub size_bytes: u64,
    /// Lowercase SHA-256 hex digest.
    pub sha256_hex: String,
    /// Lowercase BLAKE3 hex digest.
    pub blake3_hex: String,
    /// Minimum sorted key or sequence inside the class.
    pub range_min: Option<String>,
    /// Maximum sorted key or sequence inside the class.
    pub range_max: Option<String>,
    /// Number of foreign/internal references verified.
    pub checked_refs: u64,
    /// Number of broken or unresolved references.
    pub broken_refs: u64,
    /// How an independent verifier checks this class without trusting the writer.
    pub independent_check: String,
}

/// Wire money representation (decimal string minor units + ISO 4217 currency; zero floats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveMoney {
    /// Exact minor-unit amount as a decimal string.
    pub minor: String,
    /// Three-letter ISO 4217 currency code.
    pub currency: String,
}

/// Control total for one `(book_code, currency)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BookCurrencyControlTotal {
    /// Accounting book code (e.g. `BU`).
    pub book_code: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Count of documents/entries contributing to this total.
    pub entry_count: u64,
    /// Exact summed minor-unit total as a decimal string.
    pub total_minor: String,
}

/// Summarized source document entry bound to a snapshot position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveDocumentEntry {
    /// Prefixed ULID document ID (`doc_...`).
    pub doc_id: String,
    /// Owning organization ID (`org_...`).
    pub org_id: String,
    /// Business direction ID.
    pub direction_id: String,
    /// Accounting book code.
    pub book_code: String,
    /// Commit position of this document (`<= snapshot_position`).
    pub position: u64,
    /// Document monetary total.
    pub amount: ArchiveMoney,
    /// Referenced original artifact IDs.
    pub attachment_ids: Vec<String>,
}

/// Raw original or detached signature artifact entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveArtifactEntry {
    /// Artifact ID.
    pub artifact_id: String,
    /// Owning organization ID (`org_...`).
    pub org_id: String,
    /// Owning document ID (`doc_...`).
    pub doc_id: String,
    /// Filename inside the archive.
    pub filename: String,
    /// Canonical `vault://sha256/<hex>` reference.
    pub blob_ref: String,
    /// Exact byte size.
    pub size_bytes: u64,
    /// Lowercase SHA-256 hex digest.
    pub sha256_hex: String,
    /// Lowercase BLAKE3 hex digest.
    pub blake3_hex: String,
}

/// Pending queue item included strictly as read-only reconciliation data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveQueueEntry {
    /// Queue item ID.
    pub queue_id: String,
    /// Owning organization ID (`org_...`).
    pub org_id: String,
    /// Operation/outbox kind.
    pub kind: String,
    /// Idempotency key for reconciliation.
    pub idempotency_key: String,
    /// Recorded status (`PENDING`, `UNKNOWN_OUTCOME`, etc.).
    pub status: String,
    /// Position where this item entered the queue (`<= snapshot_position`).
    pub created_at_position: u64,
}

/// Full organization archive manifest v1 (`aifina.org_archive.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgArchiveManifestV1 {
    /// Must equal [`ORG_ARCHIVE_SCHEMA_VERSION`].
    pub schema_version: String,
    /// Must equal [`ORG_ARCHIVE_KIND`].
    pub archive_kind: String,
    /// Single owning organization ID (`org_...`).
    pub org_id: String,
    /// Placement node assignment epoch.
    pub placement_epoch: u64,
    /// Partner delegation version.
    pub delegation_version: u64,
    /// Entitlement/tariff version.
    pub entitlement_version: u64,
    /// Database schema version string.
    pub db_schema_version: String,
    /// Build git revision.
    pub build_revision: String,
    /// SHA-256 hex of effective configuration.
    pub config_hash: String,
    /// SHA-256 hex of active period/regulatory pack pins.
    pub period_rules_hash: String,
    /// Agreed consistent snapshot position.
    pub snapshot_position: u64,
    /// Last confirmed operation at or before the snapshot boundary.
    pub last_confirmed_op: LastConfirmedOp,
    /// External journal positions observed at snapshot capture.
    pub external_log_positions: Vec<ExternalLogPosition>,
    /// Completeness verdict (`complete` or `incomplete`).
    pub completeness: ArchiveCompleteness,
    /// Explicit exceptions (must be empty when `complete`).
    pub exceptions: Vec<ArchiveException>,
    /// External dependencies declaration.
    pub external_dependencies: Vec<ExternalDependency>,
    /// Excluded sensitive/non-portable classes.
    pub exclusions: Vec<String>,
    /// Protocol for recipient access to protected originals.
    pub protected_originals_access: ProtectedOriginalsAccess,
    /// Request identity and E60 post-termination grant reference.
    pub request_identity: ArchiveRequestIdentity,
    /// Reader compatibility declaration.
    pub reader_compat: ReaderCompat,
    /// Inventories for all 8 required data classes.
    pub classes: Vec<ArchiveClassInventory>,
    /// Control totals grouped by `(book_code, currency)`.
    pub control_totals_by_book_currency: Vec<BookCurrencyControlTotal>,
    /// Included source documents.
    pub documents: Vec<ArchiveDocumentEntry>,
    /// Included raw original/signature artifacts.
    pub artifacts: Vec<ArchiveArtifactEntry>,
    /// Included read-only pending queue entries.
    pub pending_queue: Vec<ArchiveQueueEntry>,
}

/// Caller context checked on every export, resume, and download step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveAccessCtx {
    /// Expected organization ID (`org_...`).
    pub org_id: String,
    /// Visible direction IDs (`"*"` required for full org archive).
    pub visible_direction_ids: String,
    /// Whether caller possesses `org.archive.full_export` (or verified owner grant).
    pub has_full_export_capability: bool,
    /// Whether org service is terminated under E60 rules.
    pub service_terminated: bool,
    /// Whether caller's authorization has been revoked.
    pub grant_revoked: bool,
    /// Current wall clock UTC epoch seconds.
    pub now_utc: u64,
}

/// Successful verification result returned by [`verify_org_archive_v1`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedOrgArchive {
    /// Canonical BLAKE3 digest of the RFC 8785 JCS manifest bytes.
    pub manifest_blake3_hex: String,
    /// Verified snapshot position.
    pub snapshot_position: u64,
    /// Unknown *optional* sections preserved for forward compatibility.
    pub ignored_optional_sections: Vec<String>,
    /// Verified artifact count.
    pub verified_artifact_count: usize,
    /// Verified document count.
    pub verified_document_count: usize,
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn err_code(status: u16, code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}

fn check_access(
    manifest: &OrgArchiveManifestV1,
    access: &ArchiveAccessCtx,
) -> Result<(), ProblemDetails> {
    if access.grant_revoked {
        return Err(err_code(
            403,
            "aifina.archive.grant_revoked",
            "archive export grant was revoked",
        ));
    }
    if manifest.org_id != access.org_id {
        return Err(err_code(
            403,
            "aifina.archive.org_mismatch",
            "archive belongs to a different organization",
        ));
    }
    if !access.has_full_export_capability || access.visible_direction_ids != "*" {
        return Err(err_code(
            403,
            "aifina.archive.direction_scope_denied",
            "full organization archive requires full-export capability across all directions",
        ));
    }
    if access.now_utc > manifest.request_identity.expires_at_utc {
        return Err(err_code(
            403,
            "aifina.archive.request_expired",
            "archive download window expired",
        ));
    }
    if access.service_terminated
        && manifest
            .request_identity
            .post_termination_auth_ref
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(err_code(
            403,
            "aifina.archive.post_termination_auth_required",
            "post-termination archive export requires separate E60 authorization",
        ));
    }
    Ok(())
}

/// Validates canonical JSON, access/E60 gates, schema/section compatibility, org isolation,
/// snapshot boundary, class completeness, control totals, and every original blob digest.
pub fn verify_org_archive_v1(
    manifest_json: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
    access: &ArchiveAccessCtx,
    supported_required_sections: &[&str],
) -> Result<VerifiedOrgArchive, ProblemDetails> {
    scan_json_strict(manifest_json).map_err(crate::invalid)?;
    let raw: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(manifest_json).map_err(crate::invalid)?;
    let canonical = canonicalize_jcs_bytes(&raw).map_err(crate::invalid)?;
    let manifest: OrgArchiveManifestV1 =
        serde_json::from_slice(&canonical).map_err(crate::invalid)?;

    if manifest.schema_version != ORG_ARCHIVE_SCHEMA_VERSION
        || manifest.archive_kind != ORG_ARCHIVE_KIND
    {
        return Err(err_code(
            409,
            "aifina.archive.unsupported_schema",
            format!("unsupported archive schema '{}'", manifest.schema_version),
        ));
    }

    // Fail-closed on unknown mandatory sections; tolerate unknown optional ones.
    let supported: BTreeSet<&str> = supported_required_sections.iter().copied().collect();
    for section in &manifest.reader_compat.required_sections {
        if !supported.contains(section.as_str()) {
            return Err(err_code(
                409,
                "aifina.archive.unknown_required_section",
                format!("reader does not understand required section '{section}'"),
            ));
        }
    }
    let known_optional: BTreeSet<&str> = manifest
        .reader_compat
        .optional_sections
        .iter()
        .map(String::as_str)
        .collect();
    let ignored_optional_sections: Vec<String> = raw
        .keys()
        .filter(|k| known_optional.contains(k.as_str()))
        .cloned()
        .collect();

    check_access(&manifest, access)?;

    // Reject missing exclusions or forbidden live sections present at top level.
    for forbidden in FORBIDDEN_INCLUDED_SECTIONS {
        if raw.contains_key(*forbidden) {
            return Err(err_code(
                409,
                "aifina.archive.forbidden_section_present",
                format!("forbidden live section '{forbidden}' must not be packaged"),
            ));
        }
    }
    if manifest.completeness != ArchiveCompleteness::Complete || !manifest.exceptions.is_empty() {
        return Err(err_code(
            409,
            "aifina.archive.incomplete",
            format!(
                "archive is incomplete (last confirmed op: {} at pos {})",
                manifest.last_confirmed_op.op_id, manifest.last_confirmed_op.position
            ),
        ));
    }

    // All 8 classes must be present with zero broken references.
    let mut seen_classes = BTreeSet::new();
    for cls in &manifest.classes {
        if cls.broken_refs > 0 {
            return Err(err_code(
                409,
                "aifina.archive.broken_references",
                format!(
                    "data class {:?} has {} broken references",
                    cls.data_class, cls.broken_refs
                ),
            ));
        }
        seen_classes.insert(cls.data_class);
    }
    for required in ALL_DATA_CLASSES {
        if !seen_classes.contains(required) {
            return Err(err_code(
                409,
                "aifina.archive.missing_data_class",
                format!("missing required data class {required:?}"),
            ));
        }
    }

    // Snapshot boundary and strict single-org isolation on documents, artifacts, and queue.
    if manifest.last_confirmed_op.position > manifest.snapshot_position {
        return Err(err_code(
            409,
            "aifina.archive.snapshot_boundary_exceeded",
            "lastConfirmedOp exceeds snapshotPosition",
        ));
    }
    let mut totals: BTreeMap<(String, String), (u64, i128)> = BTreeMap::new();
    let mut doc_ids = BTreeSet::new();
    let mut expected_artifacts = BTreeSet::new();
    for doc in &manifest.documents {
        if doc.org_id != manifest.org_id {
            return Err(err_code(
                403,
                "aifina.archive.cross_org_leak",
                format!(
                    "foreign org {} found in document {}",
                    doc.org_id, doc.doc_id
                ),
            ));
        }
        if doc.position > manifest.snapshot_position {
            return Err(err_code(
                409,
                "aifina.archive.snapshot_boundary_exceeded",
                format!(
                    "document {} at pos {} exceeds snapshot {}",
                    doc.doc_id, doc.position, manifest.snapshot_position
                ),
            ));
        }
        let minor: i128 = doc
            .amount
            .minor
            .parse()
            .map_err(|_| crate::invalid("invalid document minor amount"))?;
        let slot = totals
            .entry((doc.book_code.clone(), doc.amount.currency.clone()))
            .or_insert((0, 0));
        slot.0 = slot
            .0
            .checked_add(1)
            .ok_or_else(|| crate::invalid("count overflow"))?;
        slot.1 = slot
            .1
            .checked_add(minor)
            .ok_or_else(|| crate::invalid("money overflow"))?;
        doc_ids.insert(doc.doc_id.as_str());
        for art in &doc.attachment_ids {
            expected_artifacts.insert(art.as_str());
        }
    }
    for ct in &manifest.control_totals_by_book_currency {
        let expected_minor: i128 = ct
            .total_minor
            .parse()
            .map_err(|_| crate::invalid("invalid control total minor amount"))?;
        let actual = totals
            .get(&(ct.book_code.clone(), ct.currency.clone()))
            .copied()
            .unwrap_or((0, 0));
        if actual != (ct.entry_count, expected_minor) {
            return Err(err_code(
                409,
                "aifina.archive.control_total_mismatch",
                format!(
                    "control total mismatch for {}/{}: expected ({}, {}), got ({}, {})",
                    ct.book_code, ct.currency, ct.entry_count, expected_minor, actual.0, actual.1
                ),
            ));
        }
    }

    // Verify every artifact identity, org isolation, exact byte size, SHA-256, and BLAKE3.
    let mut present_artifacts = BTreeSet::new();
    for art in &manifest.artifacts {
        if art.org_id != manifest.org_id {
            return Err(err_code(
                403,
                "aifina.archive.cross_org_leak",
                format!(
                    "foreign org {} found in artifact {}",
                    art.org_id, art.artifact_id
                ),
            ));
        }
        if !doc_ids.contains(art.doc_id.as_str()) {
            return Err(err_code(
                409,
                "aifina.archive.broken_references",
                format!(
                    "artifact {} references missing doc {}",
                    art.artifact_id, art.doc_id
                ),
            ));
        }
        let data = blobs.get(&art.blob_ref).ok_or_else(|| {
            err_code(
                409,
                "aifina.archive.missing_original",
                format!(
                    "missing original blob '{}' for artifact {}",
                    art.blob_ref, art.artifact_id
                ),
            )
        })?;
        let size = u64::try_from(data.len()).unwrap_or(u64::MAX);
        let sha = hex_lower(&Sha256::digest(data));
        let b3 = blake3::hash(data).to_hex().to_string();
        if size != art.size_bytes
            || sha != art.sha256_hex
            || b3 != art.blake3_hex
            || art.blob_ref != format!("vault://sha256/{sha}")
        {
            return Err(err_code(
                409,
                "aifina.archive.original_digest_mismatch",
                format!("digest or size mismatch for artifact {}", art.artifact_id),
            ));
        }
        present_artifacts.insert(art.artifact_id.as_str());
    }
    if let Some(missing_id) = expected_artifacts.difference(&present_artifacts).next() {
        return Err(err_code(
            409,
            "aifina.archive.missing_original",
            format!("document references missing artifact '{missing_id}'"),
        ));
    }

    for q in &manifest.pending_queue {
        if q.org_id != manifest.org_id {
            return Err(err_code(
                403,
                "aifina.archive.cross_org_leak",
                format!(
                    "foreign org {} found in queue item {}",
                    q.org_id, q.queue_id
                ),
            ));
        }
        if q.created_at_position > manifest.snapshot_position {
            return Err(err_code(
                409,
                "aifina.archive.snapshot_boundary_exceeded",
                format!(
                    "queue item {} exceeds snapshot {}",
                    q.queue_id, manifest.snapshot_position
                ),
            ));
        }
    }

    Ok(VerifiedOrgArchive {
        manifest_blake3_hex: blake3::hash(&canonical).to_hex().to_string(),
        snapshot_position: manifest.snapshot_position,
        ignored_optional_sections,
        verified_artifact_count: manifest.artifacts.len(),
        verified_document_count: manifest.documents.len(),
    })
}

/// Legacy reader compatibility outcome for pre-I34 consumers (`aifina.backup.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyReadOutcome {
    /// Reduced legacy backup archive accepted (explicitly NOT a full org archive v1).
    LegacyBackupAccepted {
        /// Format version string (`aifina.backup.v1`).
        format_version: String,
    },
}

/// Simulates a pre-I34 reader: accepts only reduced `aifina.backup.v1` envelopes and refuses
/// full `aifina.org_archive.v1` bundles so rollback keeps the original bundle untouched.
pub fn read_with_legacy_reader(manifest_json: &[u8]) -> Result<LegacyReadOutcome, ProblemDetails> {
    scan_json_strict(manifest_json).map_err(crate::invalid)?;
    let raw: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(manifest_json).map_err(crate::invalid)?;
    if raw.get("schemaVersion").and_then(|v| v.as_str()) == Some(ORG_ARCHIVE_SCHEMA_VERSION) {
        return Err(err_code(
            409,
            "aifina.archive.reader_upgrade_required",
            format!(
                "legacy reader cannot restore '{ORG_ARCHIVE_SCHEMA_VERSION}'; keep bundle intact and use compatible reader"
            ),
        ));
    }
    match raw.get("formatVersion").and_then(|v| v.as_str()) {
        Some(LEGACY_BACKUP_FORMAT_VERSION) => Ok(LegacyReadOutcome::LegacyBackupAccepted {
            format_version: LEGACY_BACKUP_FORMAT_VERSION.to_owned(),
        }),
        _ => Err(err_code(
            409,
            "aifina.archive.unsupported_schema",
            "unrecognized archive format for legacy reader",
        )),
    }
}

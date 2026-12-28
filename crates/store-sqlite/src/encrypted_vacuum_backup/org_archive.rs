//! SQLite single-organization full-archive slice builder (`I35b`, Z92/Z93).
//!
//! Captures a consistent single-org WAL snapshot (`BEGIN DEFERRED`) pinned at
//! `sys_tenant_sync_seq.last_commit_seq`, validates every original blob in `custody_blob`
//! against `doc_archive_artifact`, writes a self-contained portable `aifina.org_archive.v1`
//! ZIP bundle (no `retention-keyring`, no operator secrets), and persists staging/quarantine
//! state on disk so crash/restart replays stay pinned to the original snapshot position.

use super::{is_forbidden_retention_keyring_name, validate_archive_entry_path, write_file_atomic};
use aifina_docs::archive::org_archive_v1::{
    ALL_DATA_CLASSES, ArchiveAccessCtx, ArchiveArtifactEntry, ArchiveClassInventory,
    ArchiveCompleteness, ArchiveDataClass, ArchiveDocumentEntry, ArchiveException, ArchiveMoney,
    ArchiveQueueEntry, ArchiveRequestIdentity, BookCurrencyControlTotal, ExternalDependency,
    ExternalLogPosition, FORBIDDEN_INCLUDED_SECTIONS, KNOWN_REQUIRED_SECTIONS, LastConfirmedOp,
    ORG_ARCHIVE_KIND, ORG_ARCHIVE_SCHEMA_VERSION, OrgArchiveManifestV1, ProtectedOriginalsAccess,
    ReaderCompat, VerifiedOrgArchive, verify_org_archive_v1,
};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Canonical manifest filename inside a portable `aifina.org_archive.v1` bundle.
pub const ORG_ARCHIVE_MANIFEST_ENTRY: &str = "org-archive-manifest.jcs.json";
const SLICE_INDEX_FILE: &str = "slices-index.jcs.json";

/// Request parameters pinned before staging an organization archive slice.
#[derive(Debug, Clone)]
pub struct SqliteSliceRequest {
    /// Target organization ID (`org_...`).
    pub org_id: String,
    /// Placement node assignment epoch.
    pub placement_epoch: u64,
    /// Delegation version captured at pin time.
    pub delegation_version: u64,
    /// Entitlement/tariff version captured at pin time.
    pub entitlement_version: u64,
    /// Idempotency key scoped to `(org_id, idempotency_key)`.
    pub idempotency_key: String,
    /// SHA-256 hex digest of canonical request payload.
    pub content_digest_hex: String,
    /// Request timestamp UTC epoch seconds.
    pub requested_at_utc: u64,
    /// Download window expiry UTC epoch seconds.
    pub expires_at_utc: u64,
    /// Optional E60 post-termination archive authorization reference.
    pub post_termination_auth_ref: Option<String>,
    /// Build git SHA.
    pub build_revision: String,
    /// Database schema version string.
    pub db_schema_version: String,
    /// Config hash (64 lowercase hex).
    pub config_hash: String,
    /// Active regulatory/period rules hash (64 lowercase hex).
    pub period_rules_hash: String,
    /// External journal watermarks pinned with the DB snapshot.
    pub external_log_positions: Vec<ExternalLogPosition>,
    /// Pause immediately after staging the snapshot on disk, before publishing.
    pub stop_before_publish: bool,
}

/// Lifecycle state of a staged SQLite organization archive slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteSliceState {
    /// Manifest and available blobs staged on disk; bundle not yet published.
    Staged,
    /// Verified against I34 contract and atomically published to `output_path`.
    Published,
    /// Missing or corrupt original detected; isolated in `quarantine_path` and blocked.
    Quarantined,
    /// Download permission revoked by rollback operator.
    Revoked,
}

/// Persisted snapshot coordination record for `(org_id, idempotency_key)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteSliceRecord {
    /// Request identifier.
    pub request_id: String,
    /// Owning organization ID.
    pub org_id: String,
    /// Idempotency key.
    pub idempotency_key: String,
    /// Content digest pinned on initial request.
    pub content_digest_hex: String,
    /// Pinned placement epoch.
    pub placement_epoch: u64,
    /// Pinned monotonic snapshot position (`sys_tenant_sync_seq.last_commit_seq`).
    pub snapshot_position: u64,
    /// Current lifecycle state.
    pub state: SqliteSliceState,
    /// Directory containing staged manifest and original blobs for this request.
    pub staging_dir: PathBuf,
    /// Published ZIP archive path when `state == Published`.
    pub output_path: Option<PathBuf>,
    /// Quarantined incomplete ZIP path when `state == Quarantined`.
    pub quarantine_path: Option<PathBuf>,
    /// Last confirmed operation at or before `snapshot_position`.
    pub last_confirmed_op: LastConfirmedOp,
    /// Recorded exceptions when incomplete or quarantined.
    pub exceptions: Vec<ArchiveException>,
    /// Canonical BLAKE3 digest once published.
    pub manifest_blake3_hex: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedIndex {
    records: BTreeMap<String, SqliteSliceRecord>,
}

/// Disk-backed SQLite archive slice coordinator surviving process restarts.
#[derive(Debug)]
pub struct SqliteOrgArchiveStore {
    state_dir: PathBuf,
    records: BTreeMap<String, SqliteSliceRecord>,
}

impl SqliteOrgArchiveStore {
    /// Opens or initializes a persistent slice coordinator directory.
    pub fn open(state_dir: impl Into<PathBuf>) -> Result<Self, ProblemDetails> {
        let state_dir = state_dir.into();
        fs::create_dir_all(&state_dir).map_err(io_err)?;
        let index_path = state_dir.join(SLICE_INDEX_FILE);
        let records = if index_path.exists() {
            let bytes = fs::read(&index_path).map_err(io_err)?;
            let idx: PersistedIndex = serde_json::from_slice(&bytes)
                .map_err(|e| err(500, "aifina.archive.state_corrupt", e.to_string()))?;
            idx.records
        } else {
            BTreeMap::new()
        };
        Ok(Self { state_dir, records })
    }

    fn key(org_id: &str, idempotency_key: &str) -> String {
        format!("{org_id}::{idempotency_key}")
    }

    fn persist(&self) -> Result<(), ProblemDetails> {
        let idx = PersistedIndex {
            records: self.records.clone(),
        };
        let bytes = canonicalize_jcs_bytes(&idx)
            .map_err(|e| err(500, "aifina.archive.encode_error", e.to_string()))?;
        write_file_atomic(&self.state_dir.join(SLICE_INDEX_FILE), &bytes)
            .map_err(|e| err(500, "aifina.archive.io_error", e.to_string()))
    }

    /// Reads an existing record without mutating state.
    #[must_use]
    pub fn get(&self, org_id: &str, idempotency_key: &str) -> Option<&SqliteSliceRecord> {
        self.records.get(&Self::key(org_id, idempotency_key))
    }

    /// Rollback guard: revokes release permission on a slice so it cannot be served.
    pub fn revoke_incomplete_release(
        &mut self,
        org_id: &str,
        idempotency_key: &str,
    ) -> Result<(), ProblemDetails> {
        let key = Self::key(org_id, idempotency_key);
        let rec = self
            .records
            .get_mut(&key)
            .ok_or_else(|| err(404, "aifina.archive.not_found", "slice record not found"))?;
        rec.state = SqliteSliceState::Revoked;
        rec.manifest_blake3_hex = None;
        self.persist()
    }

    /// Opens a published bundle only when `state == Published` and caller access checks pass.
    pub fn fetch_published(
        &self,
        org_id: &str,
        idempotency_key: &str,
        access: &ArchiveAccessCtx,
    ) -> Result<(SqliteSliceRecord, VerifiedOrgArchive), ProblemDetails> {
        let rec = self
            .records
            .get(&Self::key(org_id, idempotency_key))
            .ok_or_else(|| err(404, "aifina.archive.not_found", "slice record not found"))?;
        match rec.state {
            SqliteSliceState::Published => {
                let path = rec
                    .output_path
                    .as_deref()
                    .ok_or_else(|| err(500, "aifina.archive.io_error", "missing published path"))?;
                let verified = verify_and_read_org_archive_bundle(path, access)?;
                Ok((rec.clone(), verified))
            }
            SqliteSliceState::Quarantined => Err(err(
                409,
                "aifina.archive.incomplete",
                format!(
                    "slice quarantined (last confirmed op: {} at pos {})",
                    rec.last_confirmed_op.op_id, rec.last_confirmed_op.position
                ),
            )),
            SqliteSliceState::Staged => Err(err(
                409,
                "aifina.archive.not_published",
                "slice staged but not yet published",
            )),
            SqliteSliceState::Revoked => Err(err(
                403,
                "aifina.archive.release_revoked",
                "archive release revoked",
            )),
        }
    }
}

/// Captures or replays a single-organization consistent SQLite snapshot as a portable
/// `aifina.org_archive.v1` ZIP bundle.
///
/// Replaying the same `(org_id, idempotency_key, content_digest_hex)` after staging or publishing
/// stays strictly pinned to the original snapshot position and never absorbs newer commits.
pub fn capture_org_slice_sqlite(
    conn: &Connection,
    access: &ArchiveAccessCtx,
    req: &SqliteSliceRequest,
    output_path: &Path,
    store: &mut SqliteOrgArchiveStore,
) -> Result<SqliteSliceRecord, ProblemDetails> {
    check_pre_access(access, req)?;
    let key = SqliteOrgArchiveStore::key(&req.org_id, &req.idempotency_key);

    if let Some(existing) = store.records.get(&key).cloned() {
        if existing.content_digest_hex != req.content_digest_hex
            || existing.placement_epoch != req.placement_epoch
        {
            return Err(err(
                409,
                "aifina.archive.idempotency_conflict",
                "idempotency key reused with different request digest or placement epoch",
            ));
        }
        match existing.state {
            SqliteSliceState::Published => {
                let path = existing.output_path.as_deref().unwrap_or(output_path);
                verify_and_read_org_archive_bundle(path, access)?;
                return Ok(existing);
            }
            SqliteSliceState::Revoked => {
                return Err(err(
                    403,
                    "aifina.archive.release_revoked",
                    "slice release was revoked; start a new request",
                ));
            }
            SqliteSliceState::Staged if req.stop_before_publish => {
                return Ok(existing);
            }
            SqliteSliceState::Staged | SqliteSliceState::Quarantined => {
                let mut resumed = existing;
                let res =
                    finalize_from_staging(&store.state_dir, &mut resumed, access, output_path);
                store.records.insert(key, resumed.clone());
                store.persist()?;
                return res.map(|()| resumed);
            }
        }
    }

    let request_id = format!("req_{}", req.idempotency_key);
    let staging_dir = store.state_dir.join("staging").join(&request_id);
    let (mut rec, manifest_json, blobs) =
        read_sqlite_snapshot(conn, req, &request_id, &staging_dir)?;
    stage_to_disk(&staging_dir, &manifest_json, &blobs)?;

    if req.stop_before_publish {
        rec.state = SqliteSliceState::Staged;
        store.records.insert(key, rec.clone());
        store.persist()?;
        return Ok(rec);
    }

    let res = finalize_from_staging(&store.state_dir, &mut rec, access, output_path);
    store.records.insert(key, rec.clone());
    store.persist()?;
    res.map(|()| rec)
}

/// Independently opens and verifies a portable `aifina.org_archive.v1` ZIP bundle without any
/// source database, keystore, OS secret store, or `retention-keyring`.
pub fn verify_and_read_org_archive_bundle(
    archive_path: &Path,
    access: &ArchiveAccessCtx,
) -> Result<VerifiedOrgArchive, ProblemDetails> {
    let file = File::open(archive_path).map_err(io_err)?;
    let mut zip = ZipArchive::new(file)
        .map_err(|e| err(409, "aifina.archive.corrupt_bundle", e.to_string()))?;

    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| err(409, "aifina.archive.corrupt_bundle", e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| err(409, "aifina.archive.zip_slip", e.to_string()))?
            .into_owned();
        if entry.is_symlink() || entry.enclosed_name().is_none() {
            return Err(err(409, "aifina.archive.zip_slip", name));
        }
        validate_archive_entry_path(Path::new(&name))
            .map_err(|e| err(409, "aifina.archive.zip_slip", e.to_string()))?;
        if is_forbidden_retention_keyring_name(&name) {
            return Err(err(409, "aifina.archive.forbidden_section_present", name));
        }
        if entry.is_dir() {
            continue;
        }
        if entries.contains_key(&name) {
            return Err(err(
                409,
                "aifina.archive.corrupt_bundle",
                format!("duplicate entry '{name}'"),
            ));
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(io_err)?;
        entries.insert(name, buf);
    }

    let manifest_bytes = entries.remove(ORG_ARCHIVE_MANIFEST_ENTRY).ok_or_else(|| {
        err(
            409,
            "aifina.archive.missing_manifest",
            format!("missing '{ORG_ARCHIVE_MANIFEST_ENTRY}'"),
        )
    })?;
    let manifest: OrgArchiveManifestV1 = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| err(409, "aifina.archive.corrupt_bundle", e.to_string()))?;

    let mut allowed_blob_entries = BTreeMap::new();
    for art in &manifest.artifacts {
        allowed_blob_entries.insert(
            format!("cas/sha256/{}", art.sha256_hex),
            art.blob_ref.clone(),
        );
    }
    let mut blobs = BTreeMap::new();
    for (name, data) in entries {
        let Some(blob_ref) = allowed_blob_entries.get(&name) else {
            return Err(err(
                409,
                "aifina.archive.unlisted_entry",
                format!("unlisted entry '{name}' absent from manifest"),
            ));
        };
        blobs.insert(blob_ref.clone(), data);
    }

    verify_org_archive_v1(&manifest_bytes, &blobs, access, KNOWN_REQUIRED_SECTIONS)
}

fn err(status: u16, code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}

fn io_err(e: impl ToString) -> ProblemDetails {
    err(500, "aifina.archive.io_error", e.to_string())
}

fn db_err(e: rusqlite::Error) -> ProblemDetails {
    err(500, "aifina.archive.sqlite_error", e.to_string())
}

fn check_pre_access(
    access: &ArchiveAccessCtx,
    req: &SqliteSliceRequest,
) -> Result<(), ProblemDetails> {
    if access.grant_revoked {
        return Err(err(403, "aifina.archive.grant_revoked", "grant revoked"));
    }
    if access.org_id != req.org_id {
        return Err(err(403, "aifina.archive.org_mismatch", "org mismatch"));
    }
    if !access.has_full_export_capability || access.visible_direction_ids != "*" {
        return Err(err(
            403,
            "aifina.archive.direction_scope_denied",
            "full organization archive requires all-direction full export capability",
        ));
    }
    if access.service_terminated
        && req
            .post_termination_auth_ref
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(err(
            403,
            "aifina.archive.post_termination_auth_required",
            "terminated organization requires E60 authorization",
        ));
    }
    Ok(())
}

fn stage_to_disk(
    staging_dir: &Path,
    manifest_json: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<(), ProblemDetails> {
    fs::create_dir_all(staging_dir.join("cas").join("sha256")).map_err(io_err)?;
    write_file_atomic(&staging_dir.join(ORG_ARCHIVE_MANIFEST_ENTRY), manifest_json)
        .map_err(io_err)?;
    for (blob_ref, data) in blobs {
        let sha = blob_ref
            .strip_prefix("vault://sha256/")
            .ok_or_else(|| err(500, "aifina.archive.invalid_blob_ref", blob_ref.clone()))?;
        write_file_atomic(&staging_dir.join("cas").join("sha256").join(sha), data)
            .map_err(io_err)?;
    }
    Ok(())
}

fn write_bundle_zip(
    dest: &Path,
    manifest_json: &[u8],
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<(), ProblemDetails> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    let tmp = dest.with_extension("org-archive.tmp");
    {
        let file = File::create(&tmp).map_err(io_err)?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(ORG_ARCHIVE_MANIFEST_ENTRY, opts)
            .map_err(io_err)?;
        zip.write_all(manifest_json).map_err(io_err)?;
        for (blob_ref, data) in blobs {
            let Some(sha) = blob_ref.strip_prefix("vault://sha256/") else {
                continue;
            };
            let rel = format!("cas/sha256/{sha}");
            validate_archive_entry_path(Path::new(&rel)).map_err(io_err)?;
            zip.start_file(&rel, opts).map_err(io_err)?;
            zip.write_all(data).map_err(io_err)?;
        }
        zip.finish().map_err(io_err)?.sync_all().map_err(io_err)?;
    }
    fs::rename(&tmp, dest).map_err(io_err)?;
    Ok(())
}

fn finalize_from_staging(
    state_dir: &Path,
    rec: &mut SqliteSliceRecord,
    access: &ArchiveAccessCtx,
    output_path: &Path,
) -> Result<(), ProblemDetails> {
    let manifest_bytes =
        fs::read(rec.staging_dir.join(ORG_ARCHIVE_MANIFEST_ENTRY)).map_err(io_err)?;
    let manifest: OrgArchiveManifestV1 = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| err(409, "aifina.archive.corrupt_bundle", e.to_string()))?;

    let mut blobs = BTreeMap::new();
    let mut missing_or_corrupt = Vec::new();
    for art in &manifest.artifacts {
        let p = rec
            .staging_dir
            .join("cas")
            .join("sha256")
            .join(&art.sha256_hex);
        match fs::read(&p) {
            Ok(data) => {
                let sha = hex::encode(Sha256::digest(&data));
                let b3 = blake3::hash(&data).to_hex().to_string();
                let sz = u64::try_from(data.len()).unwrap_or(u64::MAX);
                if sz != art.size_bytes || sha != art.sha256_hex || b3 != art.blake3_hex {
                    missing_or_corrupt.push(ArchiveException {
                        data_class: "originals".to_owned(),
                        item_id: art.artifact_id.clone(),
                        reason: format!("digest or size mismatch for '{}'", art.blob_ref),
                        owner: "storage_owner".to_owned(),
                    });
                }
                blobs.insert(art.blob_ref.clone(), data);
            }
            Err(_) => {
                missing_or_corrupt.push(ArchiveException {
                    data_class: "originals".to_owned(),
                    item_id: art.artifact_id.clone(),
                    reason: format!("missing staged original '{}'", art.blob_ref),
                    owner: "storage_owner".to_owned(),
                });
            }
        }
    }

    if !missing_or_corrupt.is_empty() {
        let qpath = state_dir
            .join("quarantine")
            .join(format!("{}.incomplete.zip", rec.request_id));
        write_bundle_zip(&qpath, &manifest_bytes, &blobs)?;
        rec.state = SqliteSliceState::Quarantined;
        rec.quarantine_path = Some(qpath);
        rec.output_path = None;
        rec.manifest_blake3_hex = None;
        rec.exceptions = missing_or_corrupt;
        return Err(err(
            409,
            "aifina.archive.incomplete",
            format!(
                "incomplete archive quarantined ({} exception(s)); last confirmed op: {} at pos {}",
                rec.exceptions.len(),
                rec.last_confirmed_op.op_id,
                rec.last_confirmed_op.position
            ),
        ));
    }

    let verified = verify_org_archive_v1(&manifest_bytes, &blobs, access, KNOWN_REQUIRED_SECTIONS)
        .inspect_err(|e| {
            rec.state = SqliteSliceState::Quarantined;
            rec.manifest_blake3_hex = None;
            rec.exceptions = vec![ArchiveException {
                data_class: "originals".to_owned(),
                item_id: rec.request_id.clone(),
                reason: e.detail.clone(),
                owner: "storage_owner".to_owned(),
            }];
        })?;

    write_bundle_zip(output_path, &manifest_bytes, &blobs)?;
    // Verify published file independently before marking Published.
    verify_and_read_org_archive_bundle(output_path, access)?;

    rec.state = SqliteSliceState::Published;
    rec.output_path = Some(output_path.to_path_buf());
    rec.quarantine_path = None;
    rec.exceptions.clear();
    rec.manifest_blake3_hex = Some(verified.manifest_blake3_hex);
    Ok(())
}

type SnapshotTuple = (SqliteSliceRecord, Vec<u8>, BTreeMap<String, Vec<u8>>);

fn read_sqlite_snapshot(
    conn: &Connection,
    req: &SqliteSliceRequest,
    request_id: &str,
    staging_dir: &Path,
) -> Result<SnapshotTuple, ProblemDetails> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred).map_err(db_err)?;
    let sync_seq: i64 = tx
        .query_row(
            "SELECT COALESCE((SELECT last_commit_seq FROM sys_tenant_sync_seq WHERE org_id = ?1), 0)",
            [req.org_id.as_str()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let snapshot_pos = u64::try_from(sync_seq.max(0)).unwrap_or(0);

    let mut doc_stmt = tx
        .prepare(
            "SELECT id, org_id, COALESCE(direction_id, ''), currency, total_minor
             FROM doc_header WHERE org_id = ?1 ORDER BY id ASC",
        )
        .map_err(db_err)?;
    let doc_rows: Vec<(String, String, String, String, i64)> = doc_stmt
        .query_map([req.org_id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    drop(doc_stmt);

    struct ArtifactRow {
        id: String,
        org_id: String,
        doc_id: String,
        filename: String,
        blob_ref: String,
        expected_sha: Vec<u8>,
        stored_size: Option<i64>,
        payload_hex: Option<String>,
    }
    let mut art_stmt = tx
        .prepare(
            "SELECT a.id, a.org_id, m.document_id, a.filename, a.blob_ref, a.artifact_sha256,
                    c.size_bytes, c.payload_bytes
             FROM doc_archive_artifact a
             JOIN doc_archive_manifest m ON m.org_id = a.org_id AND m.id = a.manifest_id
             LEFT JOIN custody_blob c ON c.org_id = a.org_id AND c.blob_ref = a.blob_ref
             WHERE a.org_id = ?1 ORDER BY a.id ASC",
        )
        .map_err(db_err)?;
    let art_rows: Vec<ArtifactRow> = art_stmt
        .query_map([req.org_id.as_str()], |r| {
            Ok(ArtifactRow {
                id: r.get(0)?,
                org_id: r.get(1)?,
                doc_id: r.get(2)?,
                filename: r.get(3)?,
                blob_ref: r.get(4)?,
                expected_sha: r.get(5)?,
                stored_size: r.get(6)?,
                payload_hex: r.get(7)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    drop(art_stmt);

    let mut q_stmt = tx
        .prepare(
            "SELECT event_id, org_id, topic, status FROM sys_outbox
             WHERE org_id = ?1 AND status IN ('PENDING', 'DISPATCHING') ORDER BY event_id ASC",
        )
        .map_err(db_err)?;
    let q_rows: Vec<(String, String, String, String)> = q_stmt
        .query_map([req.org_id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    drop(q_stmt);

    let mut r_stmt = tx
        .prepare("SELECT id, created_at FROM cmd_receipt WHERE org_id = ?1 ORDER BY id ASC")
        .map_err(db_err)?;
    let r_rows: Vec<(String, i64)> = r_stmt
        .query_map([req.org_id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    drop(r_stmt);

    tx.commit().map_err(db_err)?;

    let mut blobs = BTreeMap::new();
    let mut artifacts = Vec::new();
    let mut doc_to_arts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut exceptions = Vec::new();
    let mut broken_art_refs = 0u64;

    for ArtifactRow {
        id: art_id,
        org_id: row_org,
        doc_id,
        filename,
        blob_ref,
        expected_sha,
        stored_size,
        payload_hex,
    } in &art_rows
    {
        let Some(hex_str) = payload_hex else {
            broken_art_refs += 1;
            exceptions.push(ArchiveException {
                data_class: "originals".to_owned(),
                item_id: art_id.clone(),
                reason: format!("missing custody_blob '{blob_ref}'"),
                owner: "storage_owner".to_owned(),
            });
            continue;
        };
        let Ok(bytes) = hex::decode(hex_str) else {
            broken_art_refs += 1;
            exceptions.push(ArchiveException {
                data_class: "originals".to_owned(),
                item_id: art_id.clone(),
                reason: format!("corrupt hex payload for '{blob_ref}'"),
                owner: "storage_owner".to_owned(),
            });
            continue;
        };
        let actual_sha = Sha256::digest(&bytes);
        let actual_sha_hex = hex::encode(actual_sha);
        let actual_b3_hex = blake3::hash(&bytes).to_hex().to_string();
        let actual_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let size_ok = stored_size.is_none_or(|s| u64::try_from(s).ok() == Some(actual_size));

        if actual_sha.as_slice() != expected_sha.as_slice()
            || !size_ok
            || *blob_ref != format!("vault://sha256/{actual_sha_hex}")
        {
            broken_art_refs += 1;
            exceptions.push(ArchiveException {
                data_class: "originals".to_owned(),
                item_id: art_id.clone(),
                reason: format!("digest or size mismatch for '{blob_ref}'"),
                owner: "storage_owner".to_owned(),
            });
            continue;
        }
        doc_to_arts
            .entry(doc_id.clone())
            .or_default()
            .push(art_id.clone());
        blobs.insert(blob_ref.clone(), bytes);
        artifacts.push(ArchiveArtifactEntry {
            artifact_id: art_id.clone(),
            org_id: row_org.clone(),
            doc_id: doc_id.clone(),
            filename: filename.clone(),
            blob_ref: blob_ref.clone(),
            size_bytes: actual_size,
            sha256_hex: actual_sha_hex,
            blake3_hex: actual_b3_hex,
        });
    }

    let mut documents = Vec::with_capacity(doc_rows.len());
    let mut totals: BTreeMap<(String, String), (u64, i128)> = BTreeMap::new();
    for (doc_id, row_org, dir_id, currency, total_minor) in doc_rows {
        let slot = totals
            .entry(("BU".to_owned(), currency.clone()))
            .or_insert((0, 0));
        slot.0 = slot.0.saturating_add(1);
        slot.1 = slot.1.saturating_add(i128::from(total_minor));
        documents.push(ArchiveDocumentEntry {
            attachment_ids: doc_to_arts.remove(&doc_id).unwrap_or_default(),
            doc_id,
            org_id: row_org,
            direction_id: dir_id,
            book_code: "BU".to_owned(),
            position: snapshot_pos,
            amount: ArchiveMoney {
                minor: total_minor.to_string(),
                currency,
            },
        });
    }

    let control_totals = totals
        .into_iter()
        .map(
            |((book_code, currency), (entry_count, total_minor))| BookCurrencyControlTotal {
                book_code,
                currency,
                entry_count,
                total_minor: total_minor.to_string(),
            },
        )
        .collect();

    let pending_queue: Vec<ArchiveQueueEntry> = q_rows
        .into_iter()
        .map(|(queue_id, org_id, kind, status)| ArchiveQueueEntry {
            idempotency_key: queue_id.clone(),
            queue_id,
            org_id,
            kind,
            status,
            created_at_position: snapshot_pos,
        })
        .collect();

    let last_confirmed_op = r_rows
        .last()
        .map(|(id, ts)| LastConfirmedOp {
            op_id: id.clone(),
            position: snapshot_pos,
            committed_at_utc: u64::try_from((*ts).max(0)).unwrap_or(0) / 1000,
        })
        .unwrap_or(LastConfirmedOp {
            op_id: "none".to_owned(),
            position: snapshot_pos,
            committed_at_utc: req.requested_at_utc,
        });

    let digest_placeholder = "00".repeat(32);
    let classes: Vec<ArchiveClassInventory> = ALL_DATA_CLASSES
        .iter()
        .map(|&dc| {
            let (count, broken) = match dc {
                ArchiveDataClass::Documents => (documents.len() as u64, 0),
                ArchiveDataClass::Originals => (art_rows.len() as u64, broken_art_refs),
                ArchiveDataClass::Queue => (pending_queue.len() as u64, 0),
                ArchiveDataClass::Receipts => (r_rows.len() as u64, 0),
                ArchiveDataClass::Links => (artifacts.len() as u64, 0),
                _ => (0, 0),
            };
            ArchiveClassInventory {
                data_class: dc,
                row_count: count,
                size_bytes: 0,
                sha256_hex: digest_placeholder.clone(),
                blake3_hex: digest_placeholder.clone(),
                range_min: None,
                range_max: Some(snapshot_pos.to_string()),
                checked_refs: count,
                broken_refs: broken,
                independent_check: "sqlite-wal-deferred single-org snapshot + SHA-256/BLAKE3"
                    .to_owned(),
            }
        })
        .collect();

    let completeness = if exceptions.is_empty() {
        ArchiveCompleteness::Complete
    } else {
        ArchiveCompleteness::Incomplete
    };
    let manifest = OrgArchiveManifestV1 {
        schema_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
        archive_kind: ORG_ARCHIVE_KIND.to_owned(),
        org_id: req.org_id.clone(),
        placement_epoch: req.placement_epoch,
        delegation_version: req.delegation_version,
        entitlement_version: req.entitlement_version,
        db_schema_version: req.db_schema_version.clone(),
        build_revision: req.build_revision.clone(),
        config_hash: req.config_hash.clone(),
        period_rules_hash: req.period_rules_hash.clone(),
        snapshot_position: snapshot_pos,
        last_confirmed_op: last_confirmed_op.clone(),
        external_log_positions: req.external_log_positions.clone(),
        completeness,
        exceptions: exceptions.clone(),
        external_dependencies: vec![ExternalDependency {
            name: "retention-keyring".to_owned(),
            kind: "external_keyring".to_owned(),
            required_for_read: false,
            notes: "excluded for 152-FZ crypto-shredding".to_owned(),
        }],
        exclusions: FORBIDDEN_INCLUDED_SECTIONS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        protected_originals_access: ProtectedOriginalsAccess {
            mode: "portable_verified_originals".to_owned(),
            recipient_verified: true,
            key_wrapping_spec: "no-operator-secret-required-v1".to_owned(),
        },
        request_identity: ArchiveRequestIdentity {
            request_id: request_id.to_owned(),
            idempotency_key: req.idempotency_key.clone(),
            content_digest_hex: req.content_digest_hex.clone(),
            requested_at_utc: req.requested_at_utc,
            expires_at_utc: req.expires_at_utc,
            post_termination_auth_ref: req.post_termination_auth_ref.clone(),
        },
        reader_compat: ReaderCompat {
            min_reader_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
            current_writer_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
            required_sections: KNOWN_REQUIRED_SECTIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            optional_sections: vec!["externalLogPositions".to_owned()],
        },
        classes,
        control_totals_by_book_currency: control_totals,
        documents,
        artifacts,
        pending_queue,
    };
    let manifest_json = canonicalize_jcs_bytes(&manifest)
        .map_err(|e| err(500, "aifina.archive.encode_error", e.to_string()))?;

    let rec = SqliteSliceRecord {
        request_id: request_id.to_owned(),
        org_id: req.org_id.clone(),
        idempotency_key: req.idempotency_key.clone(),
        content_digest_hex: req.content_digest_hex.clone(),
        placement_epoch: req.placement_epoch,
        snapshot_position: snapshot_pos,
        state: SqliteSliceState::Staged,
        staging_dir: staging_dir.to_path_buf(),
        output_path: None,
        quarantine_path: None,
        last_confirmed_op,
        exceptions,
        manifest_blake3_hex: None,
    };
    Ok((rec, manifest_json, blobs))
}

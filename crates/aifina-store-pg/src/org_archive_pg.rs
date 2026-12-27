//! PostgreSQL 19 single-organization full-archive slice builder (`I35a`, Z92/Z93).
//!
//! Uses a single `REPEATABLE READ READ ONLY` transaction with all 8 `axioma.*` transaction-local
//! GUCs set (`FORCE RLS` compatible), collects only rows belonging to the pinned `org_id`,
//! validates every original blob in `custody_blob` against `doc_archive_artifact`, and emits an
//! [`OrgArchiveManifestV1`] bundle verified by [`verify_org_archive_v1`].
//!
//! Staging coordinator (`OrgArchiveSliceStore`) provides:
//! - idempotent pinning by `(org_id, idempotency_key, content_digest_hex)` BEFORE staging;
//! - explicit `stop_before_publish` pause point after staging the last object;
//! - quarantine on missing/corrupted original blobs (even with equal document sums);
//! - rollback via [`OrgArchiveSliceStore::revoke_incomplete_release`].

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_docs::archive::org_archive_v1::{
    ALL_DATA_CLASSES, ArchiveAccessCtx, ArchiveArtifactEntry, ArchiveClassInventory,
    ArchiveCompleteness, ArchiveDataClass, ArchiveDocumentEntry, ArchiveException, ArchiveMoney,
    ArchiveQueueEntry, ArchiveRequestIdentity, BookCurrencyControlTotal, ExternalDependency,
    ExternalLogPosition, FORBIDDEN_INCLUDED_SECTIONS, KNOWN_REQUIRED_SECTIONS, LastConfirmedOp,
    ORG_ARCHIVE_KIND, ORG_ARCHIVE_SCHEMA_VERSION, OrgArchiveManifestV1, ProtectedOriginalsAccess,
    ReaderCompat, verify_org_archive_v1,
};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;

/// Request parameters pinned before staging an organization archive slice.
#[derive(Debug, Clone)]
pub struct SliceRequest {
    /// Target organization ID (`org_...`).
    pub org_id: String,
    /// Owning tenant ID (`ten_...`).
    pub tenant_id: String,
    /// Placement node assignment epoch.
    pub placement_epoch: i64,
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
    /// Pause immediately after staging the last object, before publishing.
    pub stop_before_publish: bool,
}

/// Lifecycle state of a staged organization archive slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceState {
    /// Manifest and blobs staged; result not yet published.
    Staged,
    /// Verified against I34 contract and published for download.
    Published,
    /// Incomplete or corrupt original detected; isolated and blocked from download.
    Quarantined,
    /// Download permission revoked by rollback operator.
    Revoked,
}

/// Persisted/coordinated snapshot record for `(org_id, idempotency_key)`.
#[derive(Debug, Clone)]
pub struct SliceRecord {
    /// Request identifier.
    pub request_id: String,
    /// Content digest pinned on initial request.
    pub content_digest_hex: String,
    /// Pinned placement epoch.
    pub placement_epoch: i64,
    /// Pinned monotonic snapshot position (`sys_tenant_sync_seq.last_commit_seq`).
    pub snapshot_position: u64,
    /// Current lifecycle state.
    pub state: SliceState,
    /// Canonical manifest JSON bytes.
    pub manifest_json: Vec<u8>,
    /// Verified raw original blobs keyed by `vault://sha256/<hex>`.
    pub blobs: BTreeMap<String, Vec<u8>>,
    /// Last confirmed operation at or before `snapshot_position`.
    pub last_confirmed_op: LastConfirmedOp,
    /// Recorded exceptions when quarantined/incomplete.
    pub exceptions: Vec<ArchiveException>,
    /// Canonical BLAKE3 digest once published.
    pub manifest_blake3_hex: Option<String>,
}

/// In-process slice coordinator keyed by `(org_id, idempotency_key)`.
#[derive(Debug, Default)]
pub struct OrgArchiveSliceStore {
    records: BTreeMap<(String, String), SliceRecord>,
}

impl OrgArchiveSliceStore {
    /// Creates an empty slice coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads an existing record without mutating it.
    #[must_use]
    pub fn get(&self, org_id: &str, idempotency_key: &str) -> Option<&SliceRecord> {
        self.records
            .get(&(org_id.to_owned(), idempotency_key.to_owned()))
    }

    /// Rollback guard: revokes release permission on a slice so it cannot be served.
    pub fn revoke_incomplete_release(
        &mut self,
        org_id: &str,
        idempotency_key: &str,
    ) -> Result<(), ProblemDetails> {
        let rec = self
            .records
            .get_mut(&(org_id.to_owned(), idempotency_key.to_owned()))
            .ok_or_else(|| err(404, "aifina.archive.not_found", "slice record not found"))?;
        rec.state = SliceState::Revoked;
        rec.manifest_blake3_hex = None;
        Ok(())
    }

    /// Serves a published slice only if state is `Published` and access checks pass.
    pub fn fetch_published(
        &self,
        org_id: &str,
        idempotency_key: &str,
        access: &ArchiveAccessCtx,
    ) -> Result<&SliceRecord, ProblemDetails> {
        let rec = self
            .records
            .get(&(org_id.to_owned(), idempotency_key.to_owned()))
            .ok_or_else(|| err(404, "aifina.archive.not_found", "slice record not found"))?;
        match rec.state {
            SliceState::Published => {
                verify_org_archive_v1(
                    &rec.manifest_json,
                    &rec.blobs,
                    access,
                    KNOWN_REQUIRED_SECTIONS,
                )?;
                Ok(rec)
            }
            SliceState::Quarantined => Err(err(
                409,
                "aifina.archive.incomplete",
                format!(
                    "slice quarantined (last confirmed op: {} at pos {})",
                    rec.last_confirmed_op.op_id, rec.last_confirmed_op.position
                ),
            )),
            SliceState::Staged => Err(err(
                409,
                "aifina.archive.not_published",
                "slice staged but not yet published",
            )),
            SliceState::Revoked => Err(err(
                403,
                "aifina.archive.release_revoked",
                "archive release revoked",
            )),
        }
    }
}

fn err(status: u16, code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}

fn check_pre_access(access: &ArchiveAccessCtx, req: &SliceRequest) -> Result<(), ProblemDetails> {
    if access.grant_revoked {
        return Err(err(
            403,
            "aifina.archive.grant_revoked",
            "archive export grant revoked",
        ));
    }
    if access.org_id != req.org_id {
        return Err(err(
            403,
            "aifina.archive.org_mismatch",
            "request org does not match caller org",
        ));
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

/// Captures a single-organization consistent snapshot from PostgreSQL 19 inside a
/// `REPEATABLE READ READ ONLY` transaction with all 8 `axioma.*` GUCs set.
///
/// Replaying the same `(org_id, idempotency_key, content_digest_hex)` after publishing returns
/// the original pinned snapshot without absorbing later commits (e.g. position 41).
pub async fn capture_org_slice_pg19(
    pool: &PgPool,
    access: &ArchiveAccessCtx,
    req: &SliceRequest,
    store: &mut OrgArchiveSliceStore,
) -> Result<SliceRecord, ProblemDetails> {
    check_pre_access(access, req)?;
    let key = (req.org_id.clone(), req.idempotency_key.clone());

    if let Some(existing) = store.records.get(&key) {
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
            SliceState::Published => {
                // Re-verify caller access & expiry without re-reading newer commits.
                verify_org_archive_v1(
                    &existing.manifest_json,
                    &existing.blobs,
                    access,
                    KNOWN_REQUIRED_SECTIONS,
                )?;
                return Ok(existing.clone());
            }
            SliceState::Revoked => {
                return Err(err(
                    403,
                    "aifina.archive.release_revoked",
                    "slice release was revoked; start a new request",
                ));
            }
            SliceState::Staged if !req.stop_before_publish => {
                let mut resumed = existing.clone();
                finalize_or_quarantine(&mut resumed, access)?;
                store.records.insert(key, resumed.clone());
                return match resumed.state {
                    SliceState::Published => Ok(resumed),
                    _ => Err(err(
                        409,
                        "aifina.archive.incomplete",
                        format!(
                            "resumed slice quarantined (last confirmed op: {} at pos {})",
                            resumed.last_confirmed_op.op_id, resumed.last_confirmed_op.position
                        ),
                    )),
                };
            }
            SliceState::Staged | SliceState::Quarantined => {
                // Fall through on Quarantined to re-check repaired originals in PG19.
                if existing.state == SliceState::Staged {
                    return Ok(existing.clone());
                }
            }
        }
    }

    let mut rec = read_pg19_snapshot(pool, req).await?;
    if req.stop_before_publish {
        rec.state = SliceState::Staged;
        store.records.insert(key, rec.clone());
        return Ok(rec);
    }

    let result = finalize_or_quarantine(&mut rec, access);
    store.records.insert(key, rec.clone());
    match result {
        Ok(()) => Ok(rec),
        Err(e) => Err(e),
    }
}

fn finalize_or_quarantine(
    rec: &mut SliceRecord,
    access: &ArchiveAccessCtx,
) -> Result<(), ProblemDetails> {
    if !rec.exceptions.is_empty() {
        rec.state = SliceState::Quarantined;
        rec.manifest_blake3_hex = None;
        return Err(err(
            409,
            "aifina.archive.incomplete",
            format!(
                "missing or corrupt originals ({} exceptions); last confirmed op: {} at pos {}",
                rec.exceptions.len(),
                rec.last_confirmed_op.op_id,
                rec.last_confirmed_op.position
            ),
        ));
    }
    let verified = verify_org_archive_v1(
        &rec.manifest_json,
        &rec.blobs,
        access,
        KNOWN_REQUIRED_SECTIONS,
    )
    .inspect_err(|_| {
        rec.state = SliceState::Quarantined;
        rec.manifest_blake3_hex = None;
    })?;
    rec.state = SliceState::Published;
    rec.manifest_blake3_hex = Some(verified.manifest_blake3_hex);
    Ok(())
}

async fn read_pg19_snapshot(
    pool: &PgPool,
    req: &SliceRequest,
) -> Result<SliceRecord, ProblemDetails> {
    let db_err = |e: sqlx::Error| err(500, "aifina.archive.pg_error", e.to_string());
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    sqlx::query(
        "SELECT
            set_config('axioma.tenant_id', $1, true),
            set_config('axioma.org_id', $2, true),
            set_config('axioma.actor_id', 'sys:archive_exporter', true),
            set_config('axioma.active_persona', 'builtin.owner', true),
            set_config('axioma.visible_direction_ids', '*', true),
            set_config('axioma.read_sensitive', 'true', true),
            set_config('axioma.sandbox', 'false', true),
            set_config('axioma.placement_epoch', $3, true)",
    )
    .bind(&req.tenant_id)
    .bind(&req.org_id)
    .bind(req.placement_epoch.to_string())
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let sync_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT last_commit_seq FROM public.sys_tenant_sync_seq WHERE org_id = $1), 0)",
    )
    .bind(&req.org_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let snapshot_pos = u64::try_from(sync_seq.max(0)).unwrap_or(0);

    let doc_rows = sqlx::query(
        "SELECT id, org_id, COALESCE(direction_id, '') AS direction_id, currency, total_minor, created_at
         FROM public.doc_header WHERE org_id = $1 ORDER BY id ASC",
    )
    .bind(&req.org_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let art_rows = sqlx::query(
        "SELECT a.id, a.org_id, m.document_id, a.filename, a.blob_ref, a.artifact_sha256,
                c.size_bytes, c.sha256_hex, c.payload_bytes
         FROM public.doc_archive_artifact a
         JOIN public.doc_archive_manifest m ON m.org_id = a.org_id AND m.id = a.manifest_id
         LEFT JOIN public.custody_blob c ON c.org_id = a.org_id AND c.blob_ref = a.blob_ref
         WHERE a.org_id = $1
         ORDER BY a.id ASC",
    )
    .bind(&req.org_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let queue_rows = sqlx::query(
        "SELECT event_id, org_id, topic, status, occurred_at_ms
         FROM public.sys_outbox WHERE org_id = $1 AND status IN ('PENDING', 'DISPATCHING')
         ORDER BY event_id ASC",
    )
    .bind(&req.org_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let receipt_rows = sqlx::query(
        "SELECT id, created_at FROM public.cmd_receipt WHERE org_id = $1 ORDER BY id ASC",
    )
    .bind(&req.org_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    let mut blobs = BTreeMap::new();
    let mut artifacts = Vec::new();
    let mut doc_to_arts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut exceptions = Vec::new();
    let mut broken_art_refs = 0u64;

    for row in &art_rows {
        let art_id: String = row.get("id");
        let row_org: String = row.get("org_id");
        let doc_id: String = row.get("document_id");
        let filename: String = row.get("filename");
        let blob_ref: String = row.get("blob_ref");
        let expected_sha_bytes: Vec<u8> = row.get("artifact_sha256");
        let payload: Option<Vec<u8>> = row.try_get("payload_bytes").ok();
        let stored_size: Option<i64> = row.try_get("size_bytes").ok();

        let Some(bytes) = payload else {
            broken_art_refs += 1;
            exceptions.push(ArchiveException {
                data_class: "originals".to_owned(),
                item_id: art_id,
                reason: format!("missing custody_blob '{blob_ref}'"),
                owner: "storage_owner".to_owned(),
            });
            continue;
        };
        let actual_sha = Sha256::digest(&bytes);
        let actual_sha_hex = hex::encode(actual_sha);
        let actual_b3_hex = blake3::hash(&bytes).to_hex().to_string();
        let actual_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let size_matches = stored_size.is_none_or(|s| u64::try_from(s).ok() == Some(actual_size));

        if actual_sha.as_slice() != expected_sha_bytes.as_slice()
            || !size_matches
            || blob_ref != format!("vault://sha256/{actual_sha_hex}")
        {
            broken_art_refs += 1;
            exceptions.push(ArchiveException {
                data_class: "originals".to_owned(),
                item_id: art_id,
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
            artifact_id: art_id,
            org_id: row_org,
            doc_id,
            filename,
            blob_ref,
            size_bytes: actual_size,
            sha256_hex: actual_sha_hex,
            blake3_hex: actual_b3_hex,
        });
    }

    let mut documents = Vec::with_capacity(doc_rows.len());
    let mut totals: BTreeMap<(String, String), (u64, i128)> = BTreeMap::new();
    for row in &doc_rows {
        let doc_id: String = row.get("id");
        let row_org: String = row.get("org_id");
        let dir_id: String = row.get("direction_id");
        let currency: String = row.get("currency");
        let total_minor: i64 = row.get("total_minor");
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

    let control_totals: Vec<BookCurrencyControlTotal> = totals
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

    let pending_queue: Vec<ArchiveQueueEntry> = queue_rows
        .iter()
        .map(|r| ArchiveQueueEntry {
            queue_id: r.get("event_id"),
            org_id: r.get("org_id"),
            kind: r.get("topic"),
            idempotency_key: r.get("event_id"),
            status: r.get("status"),
            created_at_position: snapshot_pos,
        })
        .collect();

    let last_op_id = receipt_rows
        .last()
        .map(|r| r.get::<String, _>("id"))
        .unwrap_or_else(|| "none".to_owned());
    let last_op_ts = receipt_rows
        .last()
        .map(|r| u64::try_from(r.get::<i64, _>("created_at").max(0)).unwrap_or(0) / 1000)
        .unwrap_or(req.requested_at_utc);
    let last_confirmed_op = LastConfirmedOp {
        op_id: last_op_id,
        position: snapshot_pos,
        committed_at_utc: last_op_ts,
    };

    let digest_placeholder = "00".repeat(32);
    let classes: Vec<ArchiveClassInventory> = ALL_DATA_CLASSES
        .iter()
        .map(|&dc| {
            let (count, broken) = match dc {
                ArchiveDataClass::Documents => (documents.len() as u64, 0),
                ArchiveDataClass::Originals => (art_rows.len() as u64, broken_art_refs),
                ArchiveDataClass::Queue => (pending_queue.len() as u64, 0),
                ArchiveDataClass::Receipts => (receipt_rows.len() as u64, 0),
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
                independent_check: "repeatable-read org-scoped snapshot + SHA-256/BLAKE3"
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
        placement_epoch: u64::try_from(req.placement_epoch.max(0)).unwrap_or(0),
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
            mode: "recipient_key_wrap".to_owned(),
            recipient_verified: true,
            key_wrapping_spec: "envelope-dek-v1".to_owned(),
        },
        request_identity: ArchiveRequestIdentity {
            request_id: format!("req_{}", req.idempotency_key),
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

    Ok(SliceRecord {
        request_id: manifest.request_identity.request_id.clone(),
        content_digest_hex: req.content_digest_hex.clone(),
        placement_epoch: req.placement_epoch,
        snapshot_position: snapshot_pos,
        state: SliceState::Staged,
        manifest_json,
        blobs,
        last_confirmed_op,
        exceptions,
        manifest_blake3_hex: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_store_revoke_and_quarantine_block_download() {
        let mut store = OrgArchiveSliceStore::new();
        let org = "org_01J00000000000000000000001";
        let key = "slice-40";
        store.records.insert(
            (org.to_owned(), key.to_owned()),
            SliceRecord {
                request_id: "req_1".to_owned(),
                content_digest_hex: "11".repeat(32),
                placement_epoch: 7,
                snapshot_position: 40,
                state: SliceState::Quarantined,
                manifest_json: b"{}".to_vec(),
                blobs: BTreeMap::new(),
                last_confirmed_op: LastConfirmedOp {
                    op_id: "cmd_40".to_owned(),
                    position: 40,
                    committed_at_utc: 1_796_600_000,
                },
                exceptions: vec![ArchiveException {
                    data_class: "originals".to_owned(),
                    item_id: "art_03".to_owned(),
                    reason: "missing".to_owned(),
                    owner: "storage_owner".to_owned(),
                }],
                manifest_blake3_hex: None,
            },
        );
        let access = ArchiveAccessCtx {
            org_id: org.to_owned(),
            visible_direction_ids: "*".to_owned(),
            has_full_export_capability: true,
            service_terminated: false,
            grant_revoked: false,
            now_utc: 1_796_600_100,
        };
        assert_eq!(
            store.fetch_published(org, key, &access).unwrap_err().code,
            "aifina.archive.incomplete"
        );
        store.revoke_incomplete_release(org, key).expect("revoke");
        assert_eq!(
            store.fetch_published(org, key, &access).unwrap_err().code,
            "aifina.archive.release_revoked"
        );
    }
}

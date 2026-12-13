//! Mirror sealed transactional custody into the encrypted native vault.
use crate::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::{CustodyHoldMode, FileCustodyPort};
use aifina_tax::adapters::storage::failure;
use futures_util::FutureExt;
use rusqlite::Connection;

/// Called by the admitted native writer before the seal transaction commits.
pub fn retain_files(
    conn: &Connection,
    cas: &LocalVaultCasAdapter,
    org: &OrgId,
    doc: &str,
) -> Result<(), ProblemDetails> {
    let mut q = conn
        .prepare(
            "SELECT c.blob_ref,c.payload_bytes,c.content_type,c.hold_mode,c.retain_until_epoch_secs
         FROM doc_archive_artifact a
         LEFT JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref
         WHERE a.org_id=?1 AND a.manifest_id=?2",
        )
        .map_err(failure)?;
    let mut rows = q.query([org.as_str(), doc]).map_err(failure)?;
    let mut retained = false;
    while let Some(row) = rows.next().map_err(failure)? {
        let blob: String = row.get(0).map_err(failure)?;
        let bytes = hex::decode(row.get::<_, String>(1).map_err(failure)?).map_err(failure)?;
        let mime: String = row.get(2).map_err(failure)?;
        let mode: String = row.get(3).map_err(failure)?;
        let end: i64 = row.get(4).map_err(failure)?;
        let stored = cas
            .put_immutable_blob(org, &bytes, &mime, doc)
            .now_or_never()
            .ok_or_else(|| failure("local CAS yielded"))??;
        if stored.blob_ref.0 != blob {
            return Err(failure("archive custody reference mismatch"));
        }
        let mode = if mode == "LEGAL_HOLD" {
            CustodyHoldMode::LegalHold
        } else {
            CustodyHoldMode::WormRetention
        };
        let receipt = cas
            .apply_retention_hold(org, &stored.blob_ref, mode, end)
            .now_or_never()
            .ok_or_else(|| failure("local hold yielded"))??;
        // A surviving vault can be newer than the restored database. Carry
        // its stronger lock into future VACUUM snapshots as well.
        if receipt.mode != mode || receipt.retain_until_epoch_seconds > end {
            let effective = match receipt.mode {
                CustodyHoldMode::LegalHold => "LEGAL_HOLD",
                CustodyHoldMode::WormRetention => "WORM_RETENTION",
            };
            conn.execute(
                "UPDATE custody_blob SET hold_mode=?3, retain_until_epoch_secs=?4
                 WHERE org_id=?1 AND blob_ref=?2",
                rusqlite::params![
                    org.as_str(),
                    blob,
                    effective,
                    receipt.retain_until_epoch_seconds
                ],
            )
            .map_err(failure)?;
        }
        retained = true;
    }
    if !retained {
        return Err(failure("archive manifest without custody artifacts"));
    }
    Ok(())
}

/// A pending restore stays retryable if the native writer rolls back or crashes.
#[must_use = "acknowledge the restore only after committing the custody updates"]
pub struct RestoreMarker(Option<std::path::PathBuf>);

impl RestoreMarker {
    /// Clear the retry marker after the database has persisted all stronger holds.
    pub fn acknowledge(self) -> Result<(), ProblemDetails> {
        if let Some(path) = self.0 {
            std::fs::remove_file(path).map_err(failure)?;
        }
        Ok(())
    }
}

/// Recreate the native vault with its unlocked device master key after a verified restore.
pub fn restore_files(
    conn: &Connection,
    cas: &LocalVaultCasAdapter,
    base: &std::path::Path,
) -> Result<RestoreMarker, ProblemDetails> {
    let marker = base.join(RESTORE_MARKER);
    if !marker.try_exists().map_err(failure)? {
        return Ok(RestoreMarker(None));
    }
    let mut manifests = conn
        .prepare("SELECT org_id,id FROM doc_archive_manifest ORDER BY org_id,id")
        .map_err(failure)?;
    let mut rows = manifests.query([]).map_err(failure)?;
    while let Some(row) = rows.next().map_err(failure)? {
        let org = OrgId::parse(&row.get::<_, String>(0).map_err(failure)?).map_err(failure)?;
        retain_files(conn, cas, &org, &row.get::<_, String>(1).map_err(failure)?)?;
    }
    Ok(RestoreMarker(Some(marker)))
}
pub(crate) const RESTORE_MARKER: &str = ".archive-vault-restore";

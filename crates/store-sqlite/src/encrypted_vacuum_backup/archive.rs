//! Close the CAS manifest over the sealed artifacts in the exact VACUUM snapshot.
use super::*;
use crate::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_core::OrgId;

fn corrupt(e: impl ToString) -> BackupError {
    BackupError::CasBlobMissingOrCorrupt(e.to_string())
}
pub(super) fn visit(
    conn: &Connection,
    mut consume: impl FnMut(&OrgId, &str, &str, &[u8]) -> Result<(), BackupError>,
) -> Result<(), BackupError> {
    let installed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='doc_archive_artifact')",
            [],
            |r| r.get(0),
        )
        .map_err(corrupt)?;
    if !installed {
        return Ok(());
    }
    let mut q=conn.prepare("SELECT DISTINCT a.org_id,a.blob_ref,lower(hex(a.artifact_sha256)),c.payload_bytes FROM doc_archive_artifact a LEFT JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref").map_err(corrupt)?;
    let mut rows = q.query([]).map_err(corrupt)?;
    while let Some(row) = rows.next().map_err(corrupt)? {
        let org = OrgId::parse(&row.get::<_, String>(0).map_err(corrupt)?).map_err(corrupt)?;
        let blob: String = row.get(1).map_err(corrupt)?;
        let sha: String = row.get(2).map_err(corrupt)?;
        let payload_hex: Option<String> = row.get(3).map_err(corrupt)?;
        let Some(payload_hex) = payload_hex else {
            return Err(corrupt(format!("missing custody_blob '{blob}'")));
        };
        let bytes = hex::decode(payload_hex).map_err(corrupt)?;
        if hex::encode(Sha256::digest(&bytes)) != sha || blob != format!("vault://sha256/{sha}") {
            return Err(corrupt("sealed digest mismatch"));
        }
        consume(&org, &sha, &format!("cas/sha256/{org}/{sha}.enc"), &bytes)?;
    }
    Ok(())
}
pub(super) fn collect(
    conn: &Connection,
    cas: &LocalVaultCasAdapter,
    files: &mut BTreeMap<String, Vec<u8>>,
    blobs: &mut BTreeMap<String, ArchiveEntryDigest>,
) -> Result<(), BackupError> {
    visit(conn, |org, sha, path, bytes| {
        let encrypted = cas.encrypt_content(org, sha, bytes).map_err(corrupt)?;
        blobs.insert(path.into(), digest_bytes(&encrypted));
        files.insert(path.into(), encrypted);
        Ok(())
    })
}
pub(super) fn verify(
    conn: &Connection,
    cas: &LocalVaultCasAdapter,
    entries: &BTreeMap<String, Vec<u8>>,
    manifest: &CasManifest,
) -> Result<(), BackupError> {
    visit(conn, |org, sha, path, bytes| {
        let encrypted = entries
            .get(path)
            .filter(|_| manifest.blobs.contains_key(path))
            .ok_or_else(|| corrupt(path))?;
        if cas.decrypt_content(org, sha, encrypted).map_err(corrupt)? != bytes {
            return Err(corrupt(path));
        }
        Ok(())
    })
}

use crate::api::ProblemDetailsDto;
use aifina_store_sqlite::local_authority_anchor::LocalDbAuthorityState;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

static CORE_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(super) fn write_authority_key_new_exclusive(
    path: &Path,
    signing_key: &SigningKey,
) -> Result<(), ProblemDetailsDto> {
    if path.symlink_metadata().is_ok() {
        return Err(ProblemDetailsDto::from_parts(
            409,
            "urn:aifina:problem:storage:authority_anchor_already_exists",
            "aifina.storage.authority_anchor_already_exists",
            "Authority Anchor Already Exists",
            "authority.key already exists in authority_seal_dir; refusing to overwrite existing anchor"
                .to_owned(),
            Some("Use a dedicated authority_seal_dir per standalone database.".to_owned()),
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Dir Create Failed",
                e.to_string(),
                None,
            )
        })?;
    }
    let key_hex = Zeroizing::new(hex::encode(signing_key.to_bytes()));
    let tmp = path.with_file_name(format!(
        ".authority.{}.{}.key.tmp",
        std::process::id(),
        CORE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:storage-io",
                    "aifina.infra.storage_io",
                    "Authority Key Write Failed",
                    e.to_string(),
                    None,
                )
            })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = f.set_permissions(fs::Permissions::from_mode(0o600)) {
                drop(f);
                let _ = fs::remove_file(&tmp);
                return Err(ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:storage-io",
                    "aifina.infra.storage_io",
                    "Authority Key Chmod Failed",
                    e.to_string(),
                    None,
                ));
            }
        }
        if let Err(e) = f.write_all(key_hex.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Write Failed",
                e.to_string(),
                None,
            ));
        }
    }
    match fs::hard_link(&tmp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:storage:authority_anchor_already_exists",
                "aifina.storage.authority_anchor_already_exists",
                "Authority Anchor Already Exists",
                "authority.key already exists in authority_seal_dir; refusing to overwrite existing anchor"
                    .to_owned(),
                Some("Use a dedicated authority_seal_dir per standalone database.".to_owned()),
            ));
        }
        Err(e) if e.kind() == ErrorKind::Unsupported => {
            let _ = fs::remove_file(&tmp);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|err| {
                    if err.kind() == ErrorKind::AlreadyExists {
                        ProblemDetailsDto::from_parts(
                            409,
                            "urn:aifina:problem:storage:authority_anchor_already_exists",
                            "aifina.storage.authority_anchor_already_exists",
                            "Authority Anchor Already Exists",
                            "authority.key already exists in authority_seal_dir".to_owned(),
                            Some(
                                "Use a dedicated authority_seal_dir per standalone database."
                                    .to_owned(),
                            ),
                        )
                    } else {
                        ProblemDetailsDto::from_parts(
                            500,
                            "urn:aifina:problem:infra:storage-io",
                            "aifina.infra.storage_io",
                            "Authority Key Create Failed",
                            err.to_string(),
                            None,
                        )
                    }
                })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(|err| {
                        ProblemDetailsDto::from_parts(
                            500,
                            "urn:aifina:problem:infra:storage-io",
                            "aifina.infra.storage_io",
                            "Authority Key Chmod Failed",
                            err.to_string(),
                            None,
                        )
                    })?;
            }
            f.write_all(key_hex.as_bytes())
                .and_then(|()| f.sync_all())
                .map_err(|err| {
                    ProblemDetailsDto::from_parts(
                        500,
                        "urn:aifina:problem:infra:storage-io",
                        "aifina.infra.storage_io",
                        "Authority Key Write Failed",
                        err.to_string(),
                        None,
                    )
                })?;
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Publish Failed",
                e.to_string(),
                None,
            ));
        }
    }
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub(super) fn load_authority_signing_key(
    path: &Path,
    expected_verifying: &VerifyingKey,
) -> Result<SigningKey, ProblemDetailsDto> {
    let raw_hex = Zeroizing::new(fs::read_to_string(path).map_err(|e| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Missing",
            format!("cannot read external authority.key: {e}"),
            Some("Restore external authority anchor or run DR reconciliation.".to_owned()),
        )
    })?);
    let raw = Zeroizing::new(hex::decode(raw_hex.trim()).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Corrupt",
            "external authority.key contains invalid hex".to_owned(),
            None,
        )
    })?);
    let seed: [u8; 32] = raw.as_slice().try_into().map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Corrupt",
            "external authority.key must be 32 bytes".to_owned(),
            None,
        )
    })?;
    let sk = SigningKey::from_bytes(&seed);
    if &sk.verifying_key() != expected_verifying {
        return Err(ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Key Mismatch",
            "external authority.key does not match DB verifying key".to_owned(),
            Some(
                "Database or external authority anchor may have been cloned or tampered."
                    .to_owned(),
            ),
        ));
    }
    Ok(sk)
}

pub(super) fn read_db_authority_state_readonly(
    db_path: &Path,
    dek: &Zeroizing<[u8; 32]>,
) -> Result<(LocalDbAuthorityState, VerifyingKey), ProblemDetailsDto> {
    let (conn, _guard) = open_hardened_connection(
        db_path,
        dek,
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| {
        ProblemDetailsDto::from_parts(
            500,
            "urn:aifina:problem:infra:sqlite-open-failed",
            "aifina.infra.sqlite_open_failed",
            "Read-Only Authority Inspection Failed",
            e.to_string(),
            None,
        )
    })?;

    let (active_lineage_id, writer_epoch_i64, effect_seq_i64, vk_hex): (String, i64, i64, String) =
        conn.query_row(
            "SELECT active_lineage_id, writer_epoch, effect_seq, verifying_key_hex
             FROM _aifina_authority_state WHERE id = 1;",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                423,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Database Authority State Missing",
                format!("failed reading _aifina_authority_state: {e}"),
                Some("Database was not initialized with a valid LocalAuthorityAnchor.".to_owned()),
            )
        })?;

    let mut doc_numbers = BTreeMap::new();
    let mut stmt = conn
        .prepare("SELECT series_key, last_number FROM sys_doc_sequence;")
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                423,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Document Sequence Table Missing",
                e.to_string(),
                None,
            )
        })?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-open-failed",
                "aifina.infra.sqlite_open_failed",
                "Document Sequence Read Failed",
                e.to_string(),
                None,
            )
        })?;
    for row in rows {
        let (series, num) = row.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-open-failed",
                "aifina.infra.sqlite_open_failed",
                "Document Sequence Row Error",
                e.to_string(),
                None,
            )
        })?;
        doc_numbers.insert(
            series,
            authority_counter(num, "sys_doc_sequence.last_number")?,
        );
    }

    let vk_bytes = hex::decode(&vk_hex).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "corrupted verifying_key_hex inside database".to_owned(),
            None,
        )
    })?;
    let vk_arr: [u8; 32] = vk_bytes.try_into().map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "verifying_key_hex length != 32 bytes".to_owned(),
            None,
        )
    })?;
    let verifying_key = VerifyingKey::from_bytes(&vk_arr).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "invalid Ed25519 verifying key bytes".to_owned(),
            None,
        )
    })?;

    Ok((
        LocalDbAuthorityState {
            lineage_id: active_lineage_id,
            writer_epoch: authority_counter(writer_epoch_i64, "writer_epoch")?,
            effect_seq: authority_counter(effect_seq_i64, "effect_seq")?,
            doc_numbers,
        },
        verifying_key,
    ))
}

/// A negative persisted counter is corruption: reading it as `0` would let a rolled-back
/// epoch or sequence pass the seal comparison.
fn authority_counter(value: i64, column: &str) -> Result<u64, ProblemDetailsDto> {
    u64::try_from(value).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Corrupt Authority Counter",
            format!("negative value {value} in {column}"),
            None,
        )
    })
}

#[cfg(test)]
mod counter_tests {
    use super::authority_counter;

    #[test]
    fn negative_counters_are_rejected_not_reset_to_zero() {
        assert_eq!(authority_counter(3, "writer_epoch").ok(), Some(3));
        assert!(authority_counter(-3, "writer_epoch").is_err());
    }
}

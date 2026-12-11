use crate::api::ProblemDetailsDto;
use aifina_store_sqlite::local_authority_anchor::{LocalAuthorityAnchor, LocalDbAuthorityState};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use zeroize::Zeroizing;

pub(super) fn write_authority_key_new_exclusive(
    path: &Path,
    signing_key: &SigningKey,
) -> Result<(), ProblemDetailsDto> {
    LocalAuthorityAnchor::write_signing_key_new(path, signing_key).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:storage:authority_anchor_already_exists",
                "aifina.storage.authority_anchor_already_exists",
                "Authority Anchor Already Exists",
                "authority.key already exists in authority_seal_dir; refusing to overwrite existing anchor".to_owned(),
                Some("Use a dedicated authority_seal_dir per standalone database.".to_owned()),
            )
        } else {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Publish Failed",
                e.to_string(),
                None,
            )
        }
    })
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

#[cfg(test)]
mod key_tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn concurrent_initializers_publish_only_the_winning_authority_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("authority.key");
        let start = Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            let start = &start;
            let path = &path;
            [0x19, 0x72]
                .map(|seed| {
                    scope.spawn(move || {
                        let key = SigningKey::from_bytes(&[seed; 32]);
                        start.wait();
                        let result = write_authority_key_new_exclusive(path, &key);
                        (key, result)
                    })
                })
                .map(|thread| thread.join())
        });
        let mut winner = None;
        for outcome in outcomes {
            let (key, result) = outcome.map_err(|_| "authority key initializer panicked")?;
            match result {
                Ok(()) => assert!(winner.replace(key).is_none()),
                Err(error) => {
                    assert_eq!(error.status, 409);
                    assert_eq!(error.code, "aifina.storage.authority_anchor_already_exists");
                }
            }
        }
        let winner = winner.ok_or("no authority key was published")?;
        assert_eq!(fs::read_to_string(&path)?, hex::encode(winner.as_bytes()));
        load_authority_signing_key(&path, &winner.verifying_key())?;
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
        }
        Ok(())
    }
}

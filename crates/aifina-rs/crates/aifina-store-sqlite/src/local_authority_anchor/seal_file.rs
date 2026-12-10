use super::*;
use std::io::{self, Write};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

fn io_error(error: io::Error) -> AuthorityAnchorError {
    AuthorityAnchorError::Io(error.to_string())
}

/// The staged file and its directory reside on the same filesystem as the final name.
struct StagedFile {
    temp: NamedTempFile,
    #[cfg(unix)]
    directory: fs::File,
}

impl StagedFile {
    fn write(path: &Path, bytes: &[u8]) -> io::Result<Self> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        #[cfg(unix)]
        let directory = fs::File::open(parent)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        // NamedTempFile requests 0600 at creation. Reject volumes that ignore Unix file modes.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = temp.as_file().metadata()?.permissions().mode() & 0o777;
            if mode & !0o600 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "authority file requires owner-only permissions",
                ));
            }
            if mode != 0o600 {
                // A restrictive umask can also clear the owner's read or write bit.
                temp.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o600))?;
            }
        }
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        Ok(Self {
            temp,
            #[cfg(unix)]
            directory,
        })
    }

    fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
        // Preserve the conflict response for an existing file, directory or dangling symlink.
        match path.symlink_metadata() {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Self::write(path, bytes)?.publish_new(path)
    }

    fn publish_new(self, path: &Path) -> io::Result<()> {
        self.temp.persist_noclobber(path).map_err(|e| e.error)?;
        // Only the initializer that acquired the name may undo its own failed publication.
        #[cfg(unix)]
        if let Err(error) = self.directory.sync_all() {
            fs::remove_file(path)
                .and_then(|()| self.directory.sync_all())
                .map_err(|rollback| {
                    io::Error::new(
                        error.kind(),
                        format!("authority directory sync failed ({error}), rollback failed ({rollback})"),
                    )
                })?;
            return Err(error);
        }
        Ok(())
    }
}

impl LocalAuthorityAnchor {
    /// Validates that `seal_path` resides strictly outside `db_dir` without creating any
    /// directories or files on disk.
    pub fn validate_seal_outside_db_dir(
        seal_path: &Path,
        db_dir: &Path,
    ) -> Result<(), AuthorityAnchorError> {
        let canon_db = Self::resolve_path_lexically(db_dir)?;
        let parent = seal_path
            .parent()
            .ok_or_else(|| AuthorityAnchorError::Io("seal path has no parent directory".into()))?;
        let canon_parent = Self::resolve_path_lexically(parent)?;
        if canon_parent.starts_with(&canon_db) {
            return Err(AuthorityAnchorError::SealInsideDbDirectory);
        }
        Ok(())
    }

    fn resolve_path_lexically(path: &Path) -> Result<PathBuf, AuthorityAnchorError> {
        if let Ok(canon) = fs::canonicalize(path) {
            return Ok(canon);
        }
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?
                .join(path)
        };
        let mut existing = abs.as_path();
        let mut suffix: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                break;
            };
            suffix.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                break;
            };
            existing = parent;
        }
        let mut resolved = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
        for seg in suffix.into_iter().rev() {
            match Path::new(&seg).components().next() {
                Some(Component::ParentDir) => {
                    resolved.pop();
                }
                Some(Component::CurDir) => {}
                _ => resolved.push(seg),
            }
        }
        Ok(resolved)
    }

    pub(super) fn assert_seal_outside_db_dir(
        seal_path: &Path,
        db_dir: &Path,
    ) -> Result<(), AuthorityAnchorError> {
        Self::validate_seal_outside_db_dir(seal_path, db_dir)?;
        let canon_db = fs::canonicalize(db_dir).unwrap_or_else(|_| db_dir.to_path_buf());
        let parent = seal_path
            .parent()
            .ok_or_else(|| AuthorityAnchorError::Io("seal path has no parent directory".into()))?;
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        }
        let canon_parent =
            fs::canonicalize(parent).map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        if canon_parent.starts_with(&canon_db) {
            return Err(AuthorityAnchorError::SealInsideDbDirectory);
        }
        Ok(())
    }

    /// Publish the standalone Ed25519 signing seed under a fresh external authority key name.
    /// An existing file or symlink returns [`io::ErrorKind::AlreadyExists`].
    pub fn write_signing_key_new(path: &Path, signing_key: &SigningKey) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let key_hex = Zeroizing::new(hex::encode(signing_key.as_bytes()));
        StagedFile::create(path, key_hex.as_bytes())
    }

    pub(super) fn write_seal_new_exclusive(
        path: &Path,
        seal: &SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        let bytes = canonicalize_jcs_bytes(seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        StagedFile::create(path, &bytes).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                AuthorityAnchorError::SealAlreadyExists
            } else {
                io_error(e)
            }
        })
    }

    pub(super) fn replace_seal(
        &mut self,
        seal: SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        let bytes = canonicalize_jcs_bytes(&seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let staged = StagedFile::write(&self.seal_path, &bytes).map_err(io_error)?;
        self.publish_replacement(staged, seal)
    }

    fn publish_replacement(
        &mut self,
        staged: StagedFile,
        seal: SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        staged
            .temp
            .persist(&self.seal_path)
            .map_err(|e| io_error(e.error))?;
        self.last_verified_seal = seal;
        #[cfg(unix)]
        if let Err(e) = staged.directory.sync_all() {
            // The new high-water mark is visible. SQLite must roll back, and this live writer
            // must be fenced even if the device cannot confirm that the rename is durable.
            self.fence_after_commit_failure(format!(
                "published authority seal directory sync failed: {e}"
            ));
            return Err(io_error(e));
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;

    fn staged_with_failed_directory_sync(path: &Path, bytes: &[u8]) -> io::Result<StagedFile> {
        let mut staged = StagedFile::write(path, bytes)?;
        // A pipe deterministically rejects fsync, even when tests run as root.
        let (reader, _writer) = io::pipe()?;
        staged.directory = fs::File::from(OwnedFd::from(reader));
        Ok(staged)
    }

    #[test]
    fn failed_authority_publication_leaves_the_name_available() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("authority.key");
        let data = b"complete candidate";
        let staged = staged_with_failed_directory_sync(&path, data)?;
        assert!(!path.try_exists()?);
        assert!(staged.publish_new(&path).is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);

        StagedFile::create(&path, data)?;
        assert_eq!(fs::read(path)?, data);
        Ok(())
    }

    #[test]
    fn uncertain_seal_replacement_fences_the_live_writer() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let db = root.path().join("db");
        fs::create_dir(&db)?;
        let path = root.path().join("seal.jcs");
        let key = SigningKey::from_bytes(&[0x34; 32]);
        let mut payload = AuthoritySealPayload {
            origin_lineage_id: "original".to_owned(),
            active_lineage_id: "original".to_owned(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: BTreeMap::new(),
        };
        let mut anchor =
            LocalAuthorityAnchor::initialize_new(path.clone(), &db, payload.clone(), &key)?;
        payload.high_water_effect_seq = 1;
        let signed = SignedAuthoritySeal::sign(payload, &key)?;
        let bytes = canonicalize_jcs_bytes(&signed)?;
        let staged = staged_with_failed_directory_sync(&path, &bytes)?;
        assert!(anchor.publish_replacement(staged, signed).is_err());
        assert_eq!(fs::read(path)?, bytes);
        assert_eq!(anchor.seal().high_water_effect_seq, 1);
        assert_eq!(anchor.mode(), InstanceWriteMode::ClonedInstanceReadOnly);
        assert_eq!(
            anchor.assert_write_allowed().err().map(|e| e.status),
            Some(423)
        );
        Ok(())
    }
}

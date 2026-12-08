use super::*;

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

    fn unique_tmp_path(path: &Path) -> PathBuf {
        let n = SEAL_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("seal.jcs");
        path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
    }

    fn write_new_file_with_perms(tmp: &Path, bytes: &[u8]) -> Result<(), AuthorityAnchorError> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        }
        f.write_all(bytes)
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        f.sync_all()
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        Ok(())
    }

    pub(super) fn write_seal_new_exclusive(
        path: &Path,
        seal: &SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        if path.symlink_metadata().is_ok() {
            return Err(AuthorityAnchorError::SealAlreadyExists);
        }
        let bytes = canonicalize_jcs_bytes(seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let tmp = Self::unique_tmp_path(path);
        if let Err(e) = Self::write_new_file_with_perms(&tmp, &bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        match fs::hard_link(&tmp, path) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                return Err(AuthorityAnchorError::SealAlreadyExists);
            }
            Err(e) if e.kind() == ErrorKind::Unsupported => {
                let _ = fs::remove_file(&tmp);
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map_err(|err| {
                        if err.kind() == ErrorKind::AlreadyExists {
                            AuthorityAnchorError::SealAlreadyExists
                        } else {
                            AuthorityAnchorError::Io(err.to_string())
                        }
                    })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    f.set_permissions(fs::Permissions::from_mode(0o600))
                        .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
                }
                f.write_all(&bytes)
                    .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
                f.sync_all()
                    .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(AuthorityAnchorError::Io(e.to_string()));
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

    pub(super) fn write_seal_atomic(
        path: &Path,
        seal: &SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        let bytes = canonicalize_jcs_bytes(seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let tmp = Self::unique_tmp_path(path);
        if let Err(e) = Self::write_new_file_with_perms(&tmp, &bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AuthorityAnchorError::Io(e.to_string())
        })?;
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

use super::*;

/// Atomic staging transaction: writes streamed chunks into a private temporary directory inside
/// `staging_root` via `create_new(true)`. On `commit()`, performs two-phase validation, backs up
/// any pre-existing destination files into `tmp_dir/.backup`, and rolls back ALL previously
/// published files (restoring backups and removing newly created files/dirs) if ANY step fails,
/// preventing a half-old / half-new staging state.
pub(super) struct StagingTxn<'a> {
    staging_root: &'a Path,
    tmp_dir: PathBuf,
    staged_pairs: Vec<(PathBuf, String)>,
    published: Vec<(PathBuf, Option<PathBuf>)>,
    created_dirs: Vec<PathBuf>,
    committed: bool,
    preserve_tmp_dir: bool,
}

impl<'a> StagingTxn<'a> {
    pub(super) fn begin(staging_root: &'a Path) -> Result<Self, XmlXsdError> {
        let seq = STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_dir = staging_root.join(format!(".afmig_staging_tmp_{pid}_{seq}"));
        fs::create_dir(&tmp_dir).map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to create atomic staging temp dir '{}': {err}",
                tmp_dir.display()
            ))
        })?;
        Ok(Self {
            staging_root,
            tmp_dir,
            staged_pairs: Vec::new(),
            published: Vec::new(),
            created_dirs: Vec::new(),
            committed: false,
            preserve_tmp_dir: false,
        })
    }

    pub(super) fn create_temp_file(&mut self, rel_path: &str) -> Result<File, XmlXsdError> {
        // Pre-validate that final destination has no symlink components.
        let _ = verify_no_symlink_escape(self.staging_root, rel_path)?;

        let idx = self.staged_pairs.len();
        let temp_path = self.tmp_dir.join(format!("chunk_{idx}.part"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|err| {
                XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to create atomic temp file for '{rel_path}': {err}"
                ))
            })?;
        self.staged_pairs.push((temp_path, rel_path.to_owned()));
        Ok(file)
    }

    fn ensure_parent_dirs_tracked(
        &mut self,
        parent: &Path,
        rel_path: &str,
    ) -> Result<(), XmlXsdError> {
        let Ok(rel_parent) = parent.strip_prefix(self.staging_root) else {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "staging escape blocked for '{rel_path}'"
            )));
        };
        let mut cur = self.staging_root.to_path_buf();
        for comp in rel_parent.components() {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "staging parent '{}' is a symlink or non-directory",
                            cur.display()
                        )));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur).map_err(|e| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to create staging parent '{}': {e}",
                            cur.display()
                        ))
                    })?;
                    self.created_dirs.push(cur.clone());
                }
                Err(err) => {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to stat staging parent '{}': {err}",
                        cur.display()
                    )));
                }
            }
        }
        let canon_parent = fs::canonicalize(parent).map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to canonicalize staging parent for '{rel_path}': {err}"
            ))
        })?;
        if !canon_parent.starts_with(self.staging_root) {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "staging escape blocked for '{rel_path}'"
            )));
        }
        Ok(())
    }

    fn rollback(&mut self) {
        while let Some((final_dest, backup_opt)) = self.published.pop() {
            match backup_opt {
                Some(backup_path) => {
                    if fs::rename(&backup_path, &final_dest).is_err() {
                        // Preserve `tmp_dir` and its `.backup` contents so the original file is
                        // never destroyed if the reverse rename fails.
                        self.preserve_tmp_dir = true;
                    }
                }
                None => {
                    let _ = fs::remove_file(&final_dest);
                }
            }
        }
        while let Some(dir) = self.created_dirs.pop() {
            let _ = fs::remove_dir(&dir);
        }
        if !self.preserve_tmp_dir {
            let _ = fs::remove_dir_all(&self.tmp_dir);
        }
    }

    pub(super) fn commit(mut self) -> Result<(), XmlXsdError> {
        // Phase 0: Pre-validate EVERY destination path before touching any existing file.
        let mut planned: Vec<(PathBuf, PathBuf, String)> =
            Vec::with_capacity(self.staged_pairs.len());
        let mut seen_dests: BTreeSet<PathBuf> = BTreeSet::new();
        for (temp_path, rel_path) in &self.staged_pairs {
            let final_dest = verify_no_symlink_escape(self.staging_root, rel_path)?;
            if !seen_dests.insert(final_dest.clone()) {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "duplicate staging destination '{rel_path}'"
                )));
            }
            if let Ok(meta) = fs::symlink_metadata(&final_dest)
                && (meta.file_type().is_symlink() || meta.is_dir())
            {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "refusing to overwrite symlink or directory at '{}'",
                    final_dest.display()
                )));
            }
            planned.push((temp_path.clone(), final_dest, rel_path.clone()));
        }

        let backup_dir = self.tmp_dir.join(".backup");
        fs::create_dir(&backup_dir).map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to create atomic staging backup dir: {err}"
            ))
        })?;

        // Phase 1: Backup pre-existing files and rename staged files into place. Any failure
        // immediately rolls back ALL previously published files to their exact prior state.
        for (idx, (temp_path, final_dest, rel_path)) in planned.into_iter().enumerate() {
            if let Some(parent) = final_dest.parent()
                && let Err(err) = self.ensure_parent_dirs_tracked(parent, &rel_path)
            {
                self.rollback();
                return Err(err);
            }

            let backup_path = match fs::symlink_metadata(&final_dest) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || meta.is_dir() {
                        self.rollback();
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "refusing to overwrite symlink or directory at '{}'",
                            final_dest.display()
                        )));
                    }
                    let bak = backup_dir.join(format!("orig_{idx}.bak"));
                    if let Err(err) = fs::rename(&final_dest, &bak) {
                        self.rollback();
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to back up existing '{rel_path}' during atomic commit: {err}"
                        )));
                    }
                    Some(bak)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) => {
                    self.rollback();
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to stat destination '{rel_path}' during atomic commit: {err}"
                    )));
                }
            };

            if let Err(err) = fs::rename(&temp_path, &final_dest) {
                if let Some(ref bak) = backup_path
                    && fs::rename(bak, &final_dest).is_err()
                {
                    self.preserve_tmp_dir = true;
                }
                self.rollback();
                let backup_note = if self.preserve_tmp_dir {
                    format!(
                        " (rollback restore failed; backup preserved in '{}')",
                        self.tmp_dir.display()
                    )
                } else {
                    String::new()
                };
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to atomically commit '{rel_path}' into staging: {err}{backup_note}"
                )));
            }

            self.published.push((final_dest, backup_path));
        }

        // Phase 2: All files published cleanly — discard backups and temp directory.
        self.committed = true;
        let _ = fs::remove_dir_all(&self.tmp_dir);
        Ok(())
    }
}

impl Drop for StagingTxn<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.rollback();
        }
    }
}

#[cfg(test)]
mod tests;

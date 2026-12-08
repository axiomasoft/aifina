use super::*;

// ============================================================================
// Symlink-Safe Atomic Staging Transaction (Major 6 & Major 7)
// ============================================================================

/// Rejects any pre-existing symlink along every component of `rel_path` under `staging_root`
/// (including both intermediate directories and the final filename!) and ensures any existing
/// ancestor resolves strictly inside `staging_root`.
pub(super) fn verify_no_symlink_escape(
    staging_root: &Path,
    rel_path: &str,
) -> Result<PathBuf, XmlXsdError> {
    validate_archive_entry_path(rel_path)?;

    let mut cur = staging_root.to_path_buf();
    for segment in rel_path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        cur.push(segment);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "symlink destination escape blocked at '{}'",
                        cur.display()
                    )));
                }
                if meta.is_dir() {
                    let canon = fs::canonicalize(&cur).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to canonicalize staging subdir '{}': {err}",
                            cur.display()
                        ))
                    })?;
                    if !canon.starts_with(staging_root) {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "staging escape blocked for '{rel_path}'"
                        )));
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to stat staging target '{}': {err}",
                    cur.display()
                )));
            }
        }
    }
    Ok(cur)
}

use super::*;

/// Validates an archive entry path against traversal (`..`), absolute prefixes, backslashes,
/// drive prefixes, and control characters.
pub fn validate_archive_entry_path(raw_name: &str) -> Result<(), XmlXsdError> {
    if raw_name.is_empty() {
        return Err(XmlXsdError::ZipBombOrPathTraversal(
            "empty archive entry path".to_owned(),
        ));
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "leading path separator forbidden in entry '{raw_name}'"
        )));
    }
    if raw_name.contains('\0') || raw_name.contains('\\') {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "forbidden separator or NUL byte in entry '{raw_name}'"
        )));
    }
    if raw_name.bytes().any(|b| b < 0x20) {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "control character forbidden in entry '{raw_name}'"
        )));
    }
    // Reject Windows drive letter prefixes such as `C:foo`.
    if raw_name.len() >= 2 && raw_name.as_bytes()[1] == b':' {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "drive prefix forbidden in entry '{raw_name}'"
        )));
    }
    for segment in raw_name.split('/') {
        if segment == ".." {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "path traversal '..' forbidden in entry '{raw_name}'"
            )));
        }
    }
    for component in Path::new(raw_name).components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "disallowed path component forbidden in entry '{raw_name}'"
                )));
            }
        }
    }
    Ok(())
}

/// Checks whether a ZIP entry's POSIX mode indicates a symbolic link.
#[must_use]
pub const fn is_symlink_mode(unix_mode: Option<u32>) -> bool {
    match unix_mode {
        Some(mode) => (mode & POSIX_FILE_TYPE_MASK) == POSIX_SYMLINK_BITS,
        None => false,
    }
}

/// Checks whether an archive entry path references an Office VBA macro payload.
pub(super) fn is_macro_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("vbaproject.bin")
        || lower.ends_with(".bin") && lower.contains("vba")
        || lower.contains("/macros/")
        || lower.starts_with("macros/")
}

use super::*;

/// Locates the `aifina-parser-worker` binary adjacent to the current executable or via env override.
#[must_use]
pub fn resolve_parser_worker_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("AIFINA_PARSER_WORKER_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let bin_name = if cfg!(windows) {
        "aifina-parser-worker.exe"
    } else {
        "aifina-parser-worker"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let direct = parent.join(bin_name);
        if direct.is_file() {
            return Some(direct);
        }
        if let Some(gp) = parent.parent() {
            let target_bin = gp.join(bin_name);
            if target_bin.is_file() {
                return Some(target_bin);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(super) fn resolve_bwrap_binary() -> Option<PathBuf> {
    if std::path::Path::new("/opt/aifina/MANAGED_DEB").exists() {
        let shim = PathBuf::from("/opt/aifina/libexec/aifina-bwrap-shim");
        return shim.is_file().then_some(shim);
    }
    for candidate in ["/usr/bin/bwrap", "/bin/bwrap"] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

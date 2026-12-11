use super::*;

/// RAII guard removing the per-worker leaf cgroup directory once the worker has exited.
#[cfg(target_os = "linux")]
pub struct LeafCgroupGuard {
    path: PathBuf,
}

#[cfg(target_os = "linux")]
impl Drop for LeafCgroupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[cfg(target_os = "linux")]
fn verify_cgroup2_path(path: &Path) -> Result<(), String> {
    let st = nix::sys::statfs::statfs(path)
        .map_err(|e| format!("statfs failed on `{}`: {e}", path.display()))?;
    if st.filesystem_type() != nix::sys::statfs::CGROUP2_SUPER_MAGIC {
        return Err(format!(
            "directory `{}` is not on Linux cgroup2fs (fs_type={:?}, expected CGROUP2_SUPER_MAGIC=0x63677270)",
            path.display(),
            st.filesystem_type()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_cgroup2_fd(file: &std::fs::File, path: &Path) -> Result<(), String> {
    let st = nix::sys::statfs::fstatfs(file)
        .map_err(|e| format!("fstatfs failed on `{}`: {e}", path.display()))?;
    if st.filesystem_type() != nix::sys::statfs::CGROUP2_SUPER_MAGIC {
        return Err(format!(
            "file `{}` is not on Linux cgroup2fs (fs_type={:?}, expected CGROUP2_SUPER_MAGIC=0x63677270)",
            path.display(),
            st.filesystem_type()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn write_existing_cgroup2_control(path: &Path, value: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            format!(
                "failed to open existing cgroup v2 control `{}`: {e}",
                path.display()
            )
        })?;
    verify_cgroup2_fd(&file, path)?;
    file.write_all(value).map_err(|e| {
        format!(
            "failed to write cgroup v2 control `{}`: {e}",
            path.display()
        )
    })
}

#[cfg(target_os = "linux")]
fn cgroup_dir_has_required_controllers(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;

    verify_cgroup2_path(dir)?;
    let subtree_path = dir.join("cgroup.subtree_control");
    let mut subtree_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&subtree_path)
        .map_err(|e| format!("cannot open `{}`: {e}", subtree_path.display()))?;
    verify_cgroup2_fd(&subtree_file, &subtree_path)?;
    let mut subtree = String::new();
    subtree_file
        .read_to_string(&mut subtree)
        .map_err(|e| format!("cannot read `{}`: {e}", subtree_path.display()))?;
    let controllers: Vec<&str> = subtree.split_whitespace().collect();
    if !controllers.contains(&"pids") || !controllers.contains(&"memory") {
        return Err(format!(
            "cgroup v2 directory `{}` lacks required delegated `pids` and `memory` controllers in cgroup.subtree_control (`{}`)",
            dir.display(),
            subtree.trim()
        ));
    }
    Ok(())
}

/// Resolves a writable Linux cgroup v2 parent directory with `pids` and `memory` delegation.
///
/// Order: explicit `override_base` -> `AIFINA_CGROUP_LEAF_BASE` env var -> auto-discovery from
/// `/proc/self/cgroup` walking up to the nearest delegated cgroup directory under `/sys/fs/cgroup`.
/// Strictly fails closed if no writable delegated cgroup v2 directory is available.
#[cfg(target_os = "linux")]
pub fn resolve_cgroup_leaf_base(override_base: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(base) = override_base {
        cgroup_dir_has_required_controllers(base)?;
        return Ok(base.to_path_buf());
    }
    if let Some(env_val) = std::env::var_os("AIFINA_CGROUP_LEAF_BASE")
        && !env_val.is_empty()
    {
        let base = PathBuf::from(env_val);
        cgroup_dir_has_required_controllers(&base)?;
        return Ok(base);
    }

    let proc_cg = std::fs::read_to_string("/proc/self/cgroup")
        .map_err(|e| format!("failed to read /proc/self/cgroup: {e}"))?;
    let rel = proc_cg
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
        .ok_or_else(|| {
            "cgroup v2 unified hierarchy entry `0::` not found in /proc/self/cgroup".to_owned()
        })?;

    let cgroup_root = Path::new("/sys/fs/cgroup");
    let mut cur = cgroup_root.join(rel.trim_start_matches('/'));
    loop {
        use std::os::unix::fs::OpenOptionsExt;
        if cgroup_dir_has_required_controllers(&cur).is_ok()
            && std::fs::OpenOptions::new()
                .write(true)
                .create(false)
                .custom_flags(libc::O_NOFOLLOW)
                .open(cur.join("cgroup.procs"))
                .is_ok()
        {
            return Ok(cur);
        }
        if cur == cgroup_root {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }

    Err(format!(
        "writable Linux cgroup v2 delegation with `pids`+`memory` controllers unavailable for `{rel}` (set AIFINA_CGROUP_LEAF_BASE to a delegated cgroup v2 directory)"
    ))
}

/// Creates a fresh leaf cgroup under `base`, sets `pids.max=1` and `memory.max`, and attaches
/// `child_pid` strictly fail-closed (returns `Err` if any step fails).
#[cfg(target_os = "linux")]
pub fn attach_leaf_cgroup_in_base(
    base: &Path,
    child_pid: u32,
    memory_max_bytes: u64,
) -> Result<LeafCgroupGuard, String> {
    cgroup_dir_has_required_controllers(base)?;
    let seq = CGROUP_LEAF_SEQ.fetch_add(1, Ordering::Relaxed);
    let leaf = base.join(format!(
        "af-worker-{}-{child_pid}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir(&leaf)
        .map_err(|e| format!("failed to create cgroup v2 leaf `{}`: {e}", leaf.display()))?;
    let guard = LeafCgroupGuard { path: leaf.clone() };
    verify_cgroup2_path(&leaf)?;
    write_existing_cgroup2_control(&leaf.join("pids.max"), b"1\n").map_err(|e| {
        format!(
            "failed to enforce cgroup v2 `pids.max=1` in `{}`: {e}",
            leaf.display()
        )
    })?;
    write_existing_cgroup2_control(
        &leaf.join("memory.max"),
        format!("{memory_max_bytes}\n").as_bytes(),
    )
    .map_err(|e| {
        format!(
            "failed to enforce cgroup v2 `memory.max={memory_max_bytes}` in `{}`: {e}",
            leaf.display()
        )
    })?;
    write_existing_cgroup2_control(
        &leaf.join("cgroup.procs"),
        format!("{child_pid}\n").as_bytes(),
    )
    .map_err(|e| {
        format!(
            "failed to attach child pid {child_pid} to cgroup v2 leaf `{}`: {e}",
            leaf.display()
        )
    })?;
    Ok(guard)
}

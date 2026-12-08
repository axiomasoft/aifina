use super::*;

// ============================================================================
// Step 4: Process-Wide Exclusive Lock Registry (`<canonical_db_path>.aifina.lock`)
// ============================================================================

#[cfg(unix)]
struct HeldLock {
    _flock: nix::fcntl::Flock<File>,
}

#[cfg(target_os = "windows")]
struct HeldLock {
    file: File,
}

#[cfg(target_os = "windows")]
impl Drop for HeldLock {
    fn drop(&mut self) {
        win32_native::unlock_file(&self.file);
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
struct HeldLock {
    _file: File,
}

fn lock_registry() -> &'static Mutex<HashMap<PathBuf, HeldLock>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, HeldLock>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Computes the deterministic lock file path `<canonical_db_path>.aifina.lock`.
#[must_use]
pub fn lock_path_for(canonical_db_path: &Path) -> PathBuf {
    let mut os = canonical_db_path.as_os_str().to_os_string();
    os.push(".aifina.lock");
    PathBuf::from(os)
}

pub(super) fn acquire_exclusive_lock_file(
    canonical_db_path: &Path,
) -> Result<PathBuf, StorageSafetyError> {
    let lock_path = lock_path_for(canonical_db_path);

    let mut reg = lock_registry().lock().map_err(|_| {
        StorageSafetyError::StorageIo("storage lock registry mutex poisoned".to_owned())
    })?;
    if reg.contains_key(&lock_path) {
        return Err(StorageSafetyError::LockContention(
            lock_path.display().to_string(),
        ));
    }

    if let Some(parent) = lock_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "failed to create parent directory for lock '{}': {err}",
                lock_path.display()
            ))
        })?;
    }

    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "failed to open lock file '{}': {err}",
                lock_path.display()
            ))
        })?;

    #[cfg(unix)]
    let held = {
        use nix::fcntl::{Flock, FlockArg};
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(flocked) => HeldLock { _flock: flocked },
            Err((_, nix::errno::Errno::EWOULDBLOCK)) => {
                return Err(StorageSafetyError::LockContention(
                    lock_path.display().to_string(),
                ));
            }
            Err((_, err)) => {
                return Err(StorageSafetyError::StorageIo(format!(
                    "flock(LOCK_EX | LOCK_NB) failed on '{}': {err}",
                    lock_path.display()
                )));
            }
        }
    };

    #[cfg(target_os = "windows")]
    let held = {
        win32_native::lock_file_exclusive_nonblock(&file, &lock_path)?;
        HeldLock { file }
    };

    #[cfg(not(any(unix, target_os = "windows")))]
    let held = HeldLock { _file: file };

    reg.insert(lock_path.clone(), held);
    Ok(lock_path)
}

/// Releases an exclusive `<db>.aifina.lock` previously acquired by `check_storage_safety` in this
/// process. Returns `true` if a lock entry was released.
pub fn release_storage_lock(db_path: &Path) -> bool {
    let canonical = canonicalize_db_path(db_path).unwrap_or_else(|_| db_path.to_path_buf());
    let lock_path = lock_path_for(&canonical);
    if let Ok(mut reg) = lock_registry().lock() {
        reg.remove(&lock_path).is_some()
    } else {
        false
    }
}

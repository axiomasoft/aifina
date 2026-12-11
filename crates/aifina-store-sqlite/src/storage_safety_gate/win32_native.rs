use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use super::{
    StorageSafetyError, WindowsPathKind, classify_windows_path,
    is_blocked_windows_cloud_attributes, is_blocked_windows_drive_type,
};

const INVALID_HANDLE_VALUE: isize = -1;
const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
const ERROR_LOCK_VIOLATION: u32 = 33;
const ERROR_IO_PENDING: u32 = 997;

#[repr(C)]
struct FileTime {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

#[repr(C)]
struct Win32FindDataW {
    dw_file_attributes: u32,
    ft_creation_time: FileTime,
    ft_last_access_time: FileTime,
    ft_last_write_time: FileTime,
    n_file_size_high: u32,
    n_file_size_low: u32,
    dw_reserved0: u32,
    dw_reserved1: u32,
    c_file_name: [u16; 260],
    c_alternate_file_name: [u16; 14],
}

#[repr(C)]
pub(super) struct Win32Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: isize,
}

impl Win32Overlapped {
    pub(super) const fn zeroed() -> Self {
        Self {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: 0,
        }
    }
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    fn FindFirstFileW(lp_file_name: *const u16, lp_find_file_data: *mut Win32FindDataW) -> isize;
    fn FindClose(h_find_file: isize) -> i32;
    fn LockFileEx(
        h_file: isize,
        dw_flags: u32,
        dw_reserved: u32,
        n_number_of_bytes_to_lock_low: u32,
        n_number_of_bytes_to_lock_high: u32,
        lp_overlapped: *mut Win32Overlapped,
    ) -> i32;
    fn UnlockFileEx(
        h_file: isize,
        dw_reserved: u32,
        n_number_of_bytes_to_unlock_low: u32,
        n_number_of_bytes_to_unlock_high: u32,
        lp_overlapped: *mut Win32Overlapped,
    ) -> i32;
    fn GetLastError() -> u32;
}

fn to_wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_wide().collect();
    wide.push(0);
    wide
}

#[allow(unsafe_code)]
pub(super) fn check_kernel_fs(
    probe_path: &Path,
    canonical_path: &Path,
) -> Result<String, StorageSafetyError> {
    let path_str = probe_path.to_string_lossy();
    let drive_label = match classify_windows_path(&path_str) {
        WindowsPathKind::UncNetwork => {
            return Err(StorageSafetyError::NetworkFsBlocked(format!(
                "Windows UNC network path blocked: '{}'",
                canonical_path.display()
            )));
        }
        WindowsPathKind::DriveRoot(root) => {
            let wide_root = to_wide_nul(std::ffi::OsStr::new(&root));
            // SAFETY: `wide_root` is a valid NUL-terminated UTF-16 drive root string (e.g. `C:\`).
            let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
            if is_blocked_windows_drive_type(drive_type) {
                return Err(StorageSafetyError::NetworkFsBlocked(format!(
                    "Windows mapped network drive '{root}' blocked (DRIVE_REMOTE)"
                )));
            }
            format!("win32_drive (root={root}, type={drive_type})")
        }
        WindowsPathKind::Other => "win32_local".to_owned(),
    };

    // Check CFAPI reparse tags (`0x9000001A..=0x9000601A`) and OneDrive recall attributes on
    // the target path and every ancestor directory up to the drive root.
    for ancestor in probe_path.ancestors() {
        if ancestor.file_name().is_none() {
            break;
        }
        let wide_path = to_wide_nul(ancestor.as_os_str());
        let mut find_data: Win32FindDataW = unsafe { std::mem::zeroed() };
        // SAFETY: `wide_path` is NUL-terminated UTF-16 and `find_data` is valid writable storage.
        let handle = unsafe { FindFirstFileW(wide_path.as_ptr(), &raw mut find_data) };
        if handle != INVALID_HANDLE_VALUE {
            // SAFETY: `handle` is a valid search handle returned by `FindFirstFileW`.
            unsafe {
                let _ = FindClose(handle);
            }
            if is_blocked_windows_cloud_attributes(
                find_data.dw_file_attributes,
                find_data.dw_reserved0,
            ) {
                return Err(StorageSafetyError::CloudSyncBlocked(format!(
                    "Windows CFAPI/OneDrive cloud placeholder blocked at '{}' (attrs=0x{:X}, reparse_tag=0x{:X})",
                    ancestor.display(),
                    find_data.dw_file_attributes,
                    find_data.dw_reserved0
                )));
            }
        }
    }

    Ok(drive_label)
}

#[allow(unsafe_code)]
pub(super) fn lock_file_exclusive_nonblock(
    file: &std::fs::File,
    lock_path: &Path,
) -> Result<(), StorageSafetyError> {
    let mut overlapped = Win32Overlapped::zeroed();
    let handle = file.as_raw_handle() as isize;
    // SAFETY: `handle` is an open Win32 file handle owned by `file` and `overlapped` is initialized.
    let ok = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            u32::MAX,
            &raw mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
    let code = unsafe { GetLastError() };
    if code == ERROR_LOCK_VIOLATION || code == ERROR_IO_PENDING {
        Err(StorageSafetyError::LockContention(
            lock_path.display().to_string(),
        ))
    } else {
        Err(StorageSafetyError::StorageIo(format!(
            "Win32 LockFileEx failed on '{}' with error {code}",
            lock_path.display()
        )))
    }
}

#[allow(unsafe_code)]
pub(super) fn unlock_file(file: &std::fs::File) {
    let mut overlapped = Win32Overlapped::zeroed();
    let handle = file.as_raw_handle() as isize;
    // SAFETY: `handle` is an open Win32 file handle previously locked by `LockFileEx`.
    unsafe {
        let _ = UnlockFileEx(handle, 0, u32::MAX, u32::MAX, &raw mut overlapped);
    }
}

//! Streaming anti-Zip-bomb and path-traversal guard built over `zip = "2.2"`.
//!
//! Enforces strict ceilings strictly on the **actual decompressed byte stream** (never trusting
//! forged `uncompressed_size` headers in ZIP local/central directory records):
//! - Unpacked byte ceiling: `128 MiB` (`134_217_728` bytes) by default.
//! - Compression ratio ceiling: `<= 100:1` by default (`<= 50:1` for `.afmig` / `.xlsx`).
//! - Archive entry ceiling: `<= 4096` entries.
//! - Immediate rejection of `..`, leading `/` or `\`, drive letters, NUL bytes, symlinks,
//!   and optional macro payloads (`vbaProject.bin`).

use std::io::{self, Cursor, Read, Seek};
use std::path::{Component, Path};

use zip::ZipArchive;

use crate::XmlXsdError;

/// Hard default ceiling on total decompressed bytes (`128 MiB`).
pub const DEFAULT_MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
/// Default maximum compression ratio (`100:1`).
pub const DEFAULT_MAX_COMPRESSION_RATIO: u64 = 100;
/// Stricter compression ratio ceiling (`50:1`) for `.afmig` and `calamine` workbooks (`ADR-055`).
pub const AFMIG_MAX_COMPRESSION_RATIO: u64 = 50;
/// Default maximum entry count per archive.
pub const DEFAULT_MAX_ENTRIES: usize = 4096;

/// POSIX `S_IFMT` mask for file type bits in external attributes.
const POSIX_FILE_TYPE_MASK: u32 = 0o170_000;
/// POSIX `S_IFLNK` value indicating a symbolic link.
const POSIX_SYMLINK_BITS: u32 = 0o120_000;

/// Policy governing streaming ZIP decompression limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipGuardPolicy {
    /// Maximum cumulative decompressed bytes across all entries.
    pub max_unpacked_bytes: u64,
    /// Maximum decompressed bytes for any single entry.
    pub max_single_entry_bytes: u64,
    /// Maximum allowed ratio `actual_unpacked / max(compressed, 1)`.
    pub max_compression_ratio: u64,
    /// Maximum number of entries allowed in the archive.
    pub max_entries: usize,
    /// Reject VBA macro binaries (`vbaProject.bin`, `.xlsm` macros) when enabled.
    pub forbid_macros: bool,
}

impl Default for ZipGuardPolicy {
    fn default() -> Self {
        Self {
            max_unpacked_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_single_entry_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_compression_ratio: DEFAULT_MAX_COMPRESSION_RATIO,
            max_entries: DEFAULT_MAX_ENTRIES,
            forbid_macros: false,
        }
    }
}

impl ZipGuardPolicy {
    /// Stricter policy for `.afmig` containers (`50:1` ratio, `128 MiB` unpacked, `4096` entries).
    #[must_use]
    pub const fn afmig_strict() -> Self {
        Self {
            max_unpacked_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_single_entry_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_compression_ratio: AFMIG_MAX_COMPRESSION_RATIO,
            max_entries: DEFAULT_MAX_ENTRIES,
            forbid_macros: true,
        }
    }

    /// Stricter policy for untrusted `.xlsx`/`.ods` workbooks (`50:1` ratio, `0` macros).
    #[must_use]
    pub const fn spreadsheet_strict() -> Self {
        Self {
            max_unpacked_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_single_entry_bytes: DEFAULT_MAX_UNPACKED_BYTES,
            max_compression_ratio: AFMIG_MAX_COMPRESSION_RATIO,
            max_entries: DEFAULT_MAX_ENTRIES,
            forbid_macros: true,
        }
    }

    /// Clamps every limit in `self` so it can never exceed the hard ceilings in `hard`.
    #[must_use]
    pub fn clamped_to(self, hard: Self) -> Self {
        Self {
            max_unpacked_bytes: self.max_unpacked_bytes.min(hard.max_unpacked_bytes),
            max_single_entry_bytes: self.max_single_entry_bytes.min(hard.max_single_entry_bytes),
            max_compression_ratio: self.max_compression_ratio.min(hard.max_compression_ratio),
            max_entries: self.max_entries.min(hard.max_entries),
            forbid_macros: self.forbid_macros || hard.forbid_macros,
        }
    }
}

/// Verified metadata for a single ZIP entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryMeta {
    /// Normalized entry path inside the archive.
    pub name: String,
    /// Whether this entry is a directory.
    pub is_dir: bool,
    /// Compressed byte length recorded in the archive.
    pub compressed_size: u64,
    /// Actual decompressed byte count observed while streaming.
    pub actual_unpacked_bytes: u64,
}

/// Summary produced after streaming-verifying an entire ZIP archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipArchiveSummary {
    /// Total number of entries inspected.
    pub entry_count: usize,
    /// Cumulative actual decompressed bytes read from the stream.
    pub total_unpacked_bytes: u64,
    /// Verified metadata for each archive entry.
    pub entries: Vec<ZipEntryMeta>,
}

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
fn is_macro_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("vbaproject.bin")
        || lower.ends_with(".bin") && lower.contains("vba")
        || lower.contains("/macros/")
        || lower.starts_with("macros/")
}

/// Counting `Read` wrapper that enforces actual decompressed byte and compression-ratio limits
/// while streaming an individual ZIP entry.
pub struct BoundedZipEntryReader<'a, R: Read> {
    inner: R,
    entry_name: String,
    compressed_denominator: u64,
    archive_len_denominator: u64,
    policy: ZipGuardPolicy,
    entry_bytes_read: u64,
    total_bytes_read: &'a mut u64,
    violation: Option<XmlXsdError>,
}

impl<'a, R: Read> BoundedZipEntryReader<'a, R> {
    /// Creates a new bounded counting reader for a single ZIP entry.
    pub fn new(
        inner: R,
        entry_name: String,
        compressed_size: u64,
        archive_len: u64,
        policy: ZipGuardPolicy,
        total_bytes_read: &'a mut u64,
    ) -> Self {
        let compressed_denominator = compressed_size.max(1).min(archive_len.max(1));
        let archive_len_denominator = archive_len.max(1);
        Self {
            inner,
            entry_name,
            compressed_denominator,
            archive_len_denominator,
            policy,
            entry_bytes_read: 0,
            total_bytes_read,
            violation: None,
        }
    }

    /// Returns the number of actual decompressed bytes read from this entry so far.
    #[must_use]
    pub const fn entry_bytes_read(&self) -> u64 {
        self.entry_bytes_read
    }

    /// Takes the structured `XmlXsdError` if a Zip-bomb limit was tripped during `Read`.
    pub fn take_violation(&mut self) -> Option<XmlXsdError> {
        self.violation.take()
    }

    fn check_limits(&mut self) -> io::Result<()> {
        if self.entry_bytes_read > self.policy.max_single_entry_bytes {
            let err = XmlXsdError::ZipBombOrPathTraversal(format!(
                "entry '{}' exceeded single-entry limit of {} bytes (observed {} bytes)",
                self.entry_name, self.policy.max_single_entry_bytes, self.entry_bytes_read
            ));
            self.violation = Some(err);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zip-bomb single-entry byte ceiling exceeded",
            ));
        }

        if *self.total_bytes_read > self.policy.max_unpacked_bytes {
            let err = XmlXsdError::ZipBombOrPathTraversal(format!(
                "archive exceeded total unpacked limit of {} bytes at entry '{}' (observed {} bytes)",
                self.policy.max_unpacked_bytes, self.entry_name, *self.total_bytes_read
            ));
            self.violation = Some(err);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zip-bomb total unpacked byte ceiling exceeded",
            ));
        }

        if self.entry_bytes_read > 0 {
            let max_allowed_by_entry_ratio = self
                .compressed_denominator
                .saturating_mul(self.policy.max_compression_ratio);
            if self.entry_bytes_read > max_allowed_by_entry_ratio {
                let err = XmlXsdError::ZipBombOrPathTraversal(format!(
                    "entry '{}' exceeded compression ratio {}:1 (unpacked {} bytes from {} compressed bytes)",
                    self.entry_name,
                    self.policy.max_compression_ratio,
                    self.entry_bytes_read,
                    self.compressed_denominator
                ));
                self.violation = Some(err);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zip-bomb compression ratio exceeded",
                ));
            }
        }

        if *self.total_bytes_read > 0 {
            let max_allowed_by_archive_ratio = self
                .archive_len_denominator
                .saturating_mul(self.policy.max_compression_ratio);
            if *self.total_bytes_read > max_allowed_by_archive_ratio {
                let err = XmlXsdError::ZipBombOrPathTraversal(format!(
                    "archive exceeded aggregate compression ratio {}:1 (unpacked {} bytes from {} archive bytes)",
                    self.policy.max_compression_ratio,
                    *self.total_bytes_read,
                    self.archive_len_denominator
                ));
                self.violation = Some(err);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zip-bomb aggregate compression ratio exceeded",
                ));
            }
        }

        Ok(())
    }
}

impl<R: Read> Read for BoundedZipEntryReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.violation.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zip-bomb guard already tripped",
            ));
        }
        let n = match self.inner.read(buf) {
            Ok(n) => n,
            Err(io_err) => {
                let err = XmlXsdError::ZipBombOrPathTraversal(format!(
                    "entry '{}' exceeded decompression stream or declared size limit: {io_err}",
                    self.entry_name
                ));
                self.violation = Some(err);
                return Err(io_err);
            }
        };
        if n == 0 {
            return Ok(0);
        }
        let delta = u64::try_from(n).unwrap_or(u64::MAX);
        self.entry_bytes_read = self.entry_bytes_read.saturating_add(delta);
        *self.total_bytes_read = self.total_bytes_read.saturating_add(delta);
        self.check_limits()?;
        Ok(n)
    }
}

/// Streams every entry of a seekable ZIP reader (`File`, `Cursor`, etc.) through a counting
/// anti-Zip-bomb reader in O(1) memory, invoking `on_entry` for each validated non-directory entry.
pub fn stream_zip_reader<R, F>(
    reader: R,
    archive_len: u64,
    policy: &ZipGuardPolicy,
    mut on_entry: F,
) -> Result<ZipArchiveSummary, XmlXsdError>
where
    R: Read + Seek,
    F: FnMut(&ZipEntryMeta, &mut dyn Read) -> Result<(), XmlXsdError>,
{
    let mut archive = ZipArchive::new(reader).map_err(|err| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid ZIP container: {err}"))
    })?;

    if archive.has_duplicate_names() {
        return Err(XmlXsdError::ZipBombOrPathTraversal(
            "duplicate archive entry name".into(),
        ));
    }
    let entry_count = archive.len();
    if entry_count > policy.max_entries {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "archive contains {entry_count} entries, exceeding ceiling {}",
            policy.max_entries
        )));
    }

    let mut total_unpacked_bytes: u64 = 0;
    let mut entries = Vec::with_capacity(entry_count);

    for idx in 0..entry_count {
        let entry = archive.by_index(idx).map_err(|err| {
            XmlXsdError::ZipBombOrPathTraversal(format!("failed to open ZIP entry #{idx}: {err}"))
        })?;

        let raw_name = entry
            .name()
            .map_err(|err| {
                XmlXsdError::ZipBombOrPathTraversal(format!("invalid ZIP entry name: {err}"))
            })?
            .into_owned();
        validate_archive_entry_path(&raw_name)?;

        if entry.is_symlink() || is_symlink_mode(entry.unix_mode()) {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "symbolic link forbidden in archive entry '{raw_name}'"
            )));
        }

        if policy.forbid_macros && is_macro_entry(&raw_name) {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "macro binary forbidden in archive entry '{raw_name}'"
            )));
        }

        let is_dir = entry.is_dir();
        let compressed_size = entry.compressed_size();

        if is_dir {
            entries.push(ZipEntryMeta {
                name: raw_name,
                is_dir: true,
                compressed_size,
                actual_unpacked_bytes: 0,
            });
            continue;
        }

        let mut meta = ZipEntryMeta {
            name: raw_name.clone(),
            is_dir: false,
            compressed_size,
            actual_unpacked_bytes: 0,
        };

        let mut bounded = BoundedZipEntryReader::new(
            entry,
            raw_name,
            compressed_size,
            archive_len,
            *policy,
            &mut total_unpacked_bytes,
        );

        let cb_res = on_entry(&meta, &mut bounded);
        if let Some(guard_err) = bounded.take_violation() {
            return Err(guard_err);
        }
        cb_res?;

        // Drain any remaining unread bytes of the entry so forged headers cannot hide a bomb
        // behind a callback that only reads a prefix.
        let mut drain_buf = [0u8; 16 * 1024];
        loop {
            match bounded.read(&mut drain_buf) {
                Ok(0) => break,
                Ok(_) => {}
                Err(io_err) => {
                    if let Some(guard_err) = bounded.take_violation() {
                        return Err(guard_err);
                    }
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "ZIP decompression stream error in '{}': {io_err}",
                        meta.name
                    )));
                }
            }
        }

        meta.actual_unpacked_bytes = bounded.entry_bytes_read();
        entries.push(meta);
    }

    Ok(ZipArchiveSummary {
        entry_count,
        total_unpacked_bytes,
        entries,
    })
}

/// Streams every entry of an in-memory ZIP byte slice through a counting anti-Zip-bomb reader in
/// O(1) memory, invoking `on_entry` for each validated non-directory entry.
pub fn stream_zip_entries<F>(
    archive_bytes: &[u8],
    policy: &ZipGuardPolicy,
    on_entry: F,
) -> Result<ZipArchiveSummary, XmlXsdError>
where
    F: FnMut(&ZipEntryMeta, &mut dyn Read) -> Result<(), XmlXsdError>,
{
    let archive_len = u64::try_from(archive_bytes.len()).unwrap_or(u64::MAX);
    stream_zip_reader(Cursor::new(archive_bytes), archive_len, policy, on_entry)
}

/// Inspects an entire ZIP archive by streaming all entries through `BoundedZipEntryReader` in
/// O(1) memory, verifying byte limits, compression ratio, paths, symlinks, and macro policy.
pub fn inspect_zip_archive(
    archive_bytes: &[u8],
    policy: &ZipGuardPolicy,
) -> Result<ZipArchiveSummary, XmlXsdError> {
    stream_zip_entries(archive_bytes, policy, |_meta, _reader| Ok(()))
}

//! O(1)-memory (`<= 1.58 MiB`) session-based streaming ZIP64 OOXML `.xlsx` writer (`ADR-007`).
//!
//! Guarantees:
//! - Session lifecycle: `begin(workbook_spec_jcs, output_path) -> push_batch(ndjson) -> finish() / abort()`.
//! - Bounded per-batch limits: `<= 256 KiB` (`262_144` bytes) and `<= 1_000` rows per `push_batch`.
//! - Bounded internal writer buffers: `<= 1.58 MiB` (`1_656_750` bytes) even on `200_000+` rows.
//! - Zero `f32`/`f64`, zero `div_euclid(100)`/`rem_euclid(100)`: signed `i64` minor kopecks are
//!   formatted strictly via sign + `unsigned_abs()`.
//! - IEEE-754 15-digit mantissa barrier at `10^15 - 1` (`999_999_999_999_999` kopecks): fails closed
//!   with `RenderError::XlsxLimitExceeded` (`status 23`) unless `overflow_policy == "inline_str_exact"`.
//! - CSV/Formula injection defense: string cells starting with `=`, `+`, `-`, `@`, `\t`, `\r`
//!   are written strictly as `t="inlineStr"` with a leading apostrophe `'`, never as `<f>`.
//! - ZIP64 Local File Header (`Version Needed = 45`, `GPBF = 0x0008`) + 24-byte ZIP64 Data Descriptor
//!   (`0x08074b50`, `crc32`, `u64 compressed_size`, `u64 uncompressed_size`).
//! - Hierarchical OSV `<outlinePr summaryBelow="0" summaryRight="0"/>` and `<f>SUBTOTAL(9,...)</f>`.

use std::fs::{File, remove_file};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crc32fast::Hasher as Crc32Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Serialize};

use crate::RenderError;
use crate::signature_guard::escape_xml_text;

/// Maximum NDJSON payload per `push_batch` call (`256 KiB`).
pub const MAX_BATCH_BYTES: usize = 256 * 1024;
/// Maximum rows per `push_batch` call (`1 000` rows).
pub const MAX_BATCH_ROWS: usize = 1_000;
/// IEEE-754 53-bit exact decimal mantissa barrier for Excel `<v>` (`10^15 - 1` kopecks).
pub const MAX_SAFE_EXCEL_MINOR: u64 = 999_999_999_999_999;
/// Strict `O(1)` internal RAM budget for the streaming writer (`1.58 MiB`).
pub const MAX_WRITER_BUFFER_BYTES: usize = 1_656_750;

const ZIP_LFH_SIG: u32 = 0x0403_4b50;
const ZIP_DATA_DESC_SIG: u32 = 0x0807_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_EXTRA_TAG: u16 = 0x0001;

const ZIP_VERSION_45: u16 = 45;
const ZIP_METHOD_DEFLATE: u16 = 8;
const ZIP_FLAG_DATA_DESCRIPTOR: u16 = 0x0008;

const FILE_BUF_CAP: usize = 64 * 1024;
const ROW_SCRATCH_CAP: usize = 16 * 1024;
const CHUNK_SCRATCH_CAP: usize = 128 * 1024;
const DEFLATE_STATE_ESTIMATE_BYTES: usize = 64 * 1024;

/// Policy when an `i64` minor amount exceeds Excel's 15-digit `<v>` limit (`10^15 - 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    /// Fail closed with `RenderError::XlsxLimitExceeded` (`AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED = 23`).
    #[default]
    FailClosed,
    /// Emit exact decimal string inside `<c t="inlineStr"><is><t>...</t></is></c>`.
    InlineStrExact,
}

/// Column semantic kind declared in `WorkbookSpec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    /// Text string column (`inlineStr` with formula-injection protection).
    #[default]
    Text,
    /// Monetary column (`i64` minor units / kopecks formatted via `unsigned_abs()`).
    MoneyMinor,
    /// Exact integer quantity or count.
    Integer,
}

/// Worksheet specification parsed from `workbook_spec_jcs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbookSpec {
    /// Worksheet title (`1..=31` chars, no `\ / ? * [ ] :`).
    pub sheet_name: String,
    /// Ordered column headers.
    pub headers: Vec<String>,
    /// Optional column kinds (defaults to `Text` if shorter than `headers`).
    #[serde(default)]
    pub column_kinds: Vec<ColumnKind>,
    /// Emit a top/summary row or allow subtotal rows (`outlinePr summaryBelow="0"`).
    #[serde(default = "default_true")]
    pub with_subtotal_row: bool,
    /// IEEE-754 mantissa overflow handling (`fail_closed` or `inline_str_exact`).
    #[serde(default)]
    pub overflow_policy: OverflowPolicy,
}

const fn default_true() -> bool {
    true
}

/// Single cell value in an NDJSON input row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum XlsxCell {
    /// Empty cell.
    Empty,
    /// Text cell (`inlineStr`, formula-injection sanitized).
    Text {
        /// Raw UTF-8 string value.
        value: String,
    },
    /// Signed `i64` minor units (kopecks).
    MoneyMinor {
        /// Signed integer minor units (`-1 -> "-0.01"`).
        minor: i64,
    },
    /// Exact integer value (`<= 10^15 - 1` or subject to `overflow_policy`).
    Integer {
        /// Signed integer value.
        value: i64,
    },
    /// Explicit `SUBTOTAL(9, ...)` summary formula cell (`col_start_row`..=`col_end_row`) with exact cached `<v>`.
    Subtotal9 {
        /// Start 1-based Excel row index (inclusive).
        start_row: u32,
        /// End 1-based Excel row index (inclusive).
        end_row: u32,
        /// Pre-computed exact integer minor sum for cached `<v>` (zero accounting logic in Rust).
        cached_minor: i64,
    },
}

/// Single NDJSON row submitted to `push_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XlsxRow {
    /// Cells ordered by column index (`0..headers.len()`).
    pub cells: Vec<XlsxCell>,
    /// Optional Excel grouping outline level (`0..=7`).
    #[serde(default)]
    pub outline_level: Option<u8>,
    /// Whether this row is rendered as a bold summary row.
    #[serde(default)]
    pub is_summary: bool,
}

/// Completion statistics returned by `finish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XlsxFinishStats {
    /// Total data/summary rows written (excluding header).
    pub rows_written: u64,
    /// Uncompressed `xl/worksheets/sheet1.xml` byte count.
    pub uncompressed_sheet_bytes: u64,
    /// Compressed `xl/worksheets/sheet1.xml` byte count.
    pub compressed_sheet_bytes: u64,
    /// Peak internal writer buffer allocation observed (`<= 1_656_750` bytes).
    pub peak_buffer_bytes: usize,
    /// Total bytes written in the resulting `.xlsx` ZIP64 archive.
    pub total_archive_bytes: u64,
}

/// Formats signed `i64` kopecks into a decimal string using `unsigned_abs()` (`0` floats,
/// `0` `div_euclid`/`rem_euclid`).
///
/// Examples:
/// - `-1` -> `"-0.01"`
/// - `-99` -> `"-0.99"`
/// - `-101` -> `"-1.01"`
/// - `i64::MIN` -> `"-92233720368547758.08"`
#[must_use]
pub fn format_minor_kopecks(amount_minor: i64) -> String {
    let is_neg = amount_minor < 0;
    let abs_minor: u64 = amount_minor.unsigned_abs();
    let rub = abs_minor / 100;
    let kop = abs_minor % 100;
    if is_neg {
        format!("-{rub}.{kop:02}")
    } else {
        format!("{rub}.{kop:02}")
    }
}

/// Checks whether a string requires CSV/Formula Injection neutralization when written to Excel.
#[must_use]
fn sanitize_formula_injection(raw: &str) -> String {
    let needs_prefix = raw
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r'));
    if needs_prefix {
        let mut out = String::with_capacity(raw.len() + 1);
        out.push('\'');
        out.push_str(raw);
        out
    } else {
        raw.to_owned()
    }
}

/// Converts a 0-based column index into an Excel column reference (`0 -> A`, `26 -> AA`).
fn push_excel_col_ref(col_idx: usize, out: &mut String) {
    let mut n = col_idx;
    let mut buf = [0u8; 8];
    let mut pos = 0usize;
    loop {
        let rem = (n % 26) as u8;
        buf[pos] = b'A' + rem;
        pos += 1;
        if n < 26 {
            break;
        }
        n = (n / 26) - 1;
    }
    for i in (0..pos).rev() {
        out.push(char::from(buf[i]));
    }
}

/// Strips XML 1.0 invalid control characters (`< 0x20` except `\t`, `\n`, `\r`).
fn sanitize_xml_chars(input: &str) -> String {
    if input
        .chars()
        .all(|c| c >= ' ' || matches!(c, '\t' | '\n' | '\r'))
    {
        return input.to_owned();
    }
    input
        .chars()
        .filter(|&c| c >= ' ' || matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

#[derive(Debug, Clone)]
struct ZipEntryRecord {
    name: String,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    used_data_descriptor: bool,
}

enum OutputTarget {
    File { writer: BufWriter<File> },
    InMemory { chunk: Vec<u8> },
}

struct CountingSink {
    target: OutputTarget,
    bytes_written: u64,
}

impl CountingSink {
    fn new_file(path: &Path) -> Result<Self, RenderError> {
        let file = File::create(path).map_err(|err| {
            RenderError::XlsxStreamIoFailed(format!(
                "failed to create output file '{}': {err}",
                path.display()
            ))
        })?;
        Ok(Self {
            target: OutputTarget::File {
                writer: BufWriter::with_capacity(FILE_BUF_CAP, file),
            },
            bytes_written: 0,
        })
    }

    fn new_in_memory() -> Self {
        Self {
            target: OutputTarget::InMemory {
                chunk: Vec::with_capacity(CHUNK_SCRATCH_CAP),
            },
            bytes_written: 0,
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> Result<(), RenderError> {
        match &mut self.target {
            OutputTarget::File { writer, .. } => {
                writer.write_all(buf).map_err(|err| {
                    RenderError::XlsxStreamIoFailed(format!("file write error: {err}"))
                })?;
            }
            OutputTarget::InMemory { chunk } => {
                chunk.extend_from_slice(buf);
            }
        }
        self.bytes_written = self
            .bytes_written
            .checked_add(u64::try_from(buf.len()).unwrap_or(u64::MAX))
            .ok_or_else(|| RenderError::XlsxLimitExceeded("archive size overflow".to_owned()))?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), RenderError> {
        if let OutputTarget::File { writer, .. } = &mut self.target {
            writer.flush().map_err(|err| {
                RenderError::XlsxStreamIoFailed(format!("file flush error: {err}"))
            })?;
        }
        Ok(())
    }

    fn take_chunk(&mut self) -> Vec<u8> {
        match &mut self.target {
            OutputTarget::File { .. } => Vec::new(),
            OutputTarget::InMemory { chunk } => {
                std::mem::replace(chunk, Vec::with_capacity(CHUNK_SCRATCH_CAP))
            }
        }
    }

    fn buffer_bytes(&self) -> usize {
        match &self.target {
            OutputTarget::File { writer, .. } => writer.capacity(),
            OutputTarget::InMemory { chunk } => chunk.capacity(),
        }
    }
}

struct HashedDeflateStream {
    encoder: DeflateEncoder<SinkAdapter>,
    uncompressed_bytes: u64,
    crc: Crc32Hasher,
}

struct SinkAdapter {
    sink: CountingSink,
    compressed_bytes: u64,
}

impl Write for SinkAdapter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.sink
            .write_all(buf)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        self.compressed_bytes = self
            .compressed_bytes
            .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.sink
            .flush()
            .map_err(|err| std::io::Error::other(err.to_string()))
    }
}

impl HashedDeflateStream {
    fn start(sink: CountingSink) -> Self {
        let adapter = SinkAdapter {
            sink,
            compressed_bytes: 0,
        };
        Self {
            encoder: DeflateEncoder::new(adapter, Compression::fast()),
            uncompressed_bytes: 0,
            crc: Crc32Hasher::new(),
        }
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), RenderError> {
        self.crc.update(data);
        self.uncompressed_bytes = self
            .uncompressed_bytes
            .checked_add(u64::try_from(data.len()).unwrap_or(u64::MAX))
            .ok_or_else(|| RenderError::XlsxLimitExceeded("sheet size overflow".to_owned()))?;
        self.encoder
            .write_all(data)
            .map_err(|err| RenderError::XlsxStreamIoFailed(format!("deflate write error: {err}")))
    }

    fn finish(self) -> Result<(CountingSink, u32, u64, u64), RenderError> {
        let crc32 = self.crc.finalize();
        let uncompressed = self.uncompressed_bytes;
        let adapter = self.encoder.finish().map_err(|err| {
            RenderError::XlsxStreamIoFailed(format!("deflate finish error: {err}"))
        })?;
        Ok((adapter.sink, crc32, adapter.compressed_bytes, uncompressed))
    }
}

/// Session-based `O(1)`-memory streaming ZIP64 OOXML `.xlsx` writer.
pub struct AifinaRsXlsxWriter {
    spec: WorkbookSpec,
    entries: Vec<ZipEntryRecord>,
    sheet_local_header_offset: u64,
    sheet_stream: Option<HashedDeflateStream>,
    abort_unlink_path: Option<PathBuf>,
    current_excel_row: u32,
    rows_written: u64,
    row_scratch: String,
    styles_bytes_len: usize,
    peak_buffer_bytes: usize,
}

/// Type alias matching the architectural specification (`ADR-007`).
pub type StreamingOoxmlWriter = AifinaRsXlsxWriter;

impl AifinaRsXlsxWriter {
    /// Starts a new streaming `.xlsx` export session from canonical `workbook_spec_jcs`.
    /// Returns `(writer, initial_zip_chunk)` (empty chunk in file-backed mode).
    pub fn begin(
        workbook_spec_jcs: &[u8],
        nullable_output_path: Option<&Path>,
    ) -> Result<(Self, Vec<u8>), RenderError> {
        let spec: WorkbookSpec = serde_json::from_slice(workbook_spec_jcs)
            .map_err(|err| RenderError::InvalidJcsInput(format!("invalid workbook spec: {err}")))?;
        validate_workbook_spec(&spec)?;

        let (sink, abort_unlink_path) = match nullable_output_path {
            Some(path) => {
                let sink = CountingSink::new_file(path)?;
                (sink, Some(path.to_path_buf()))
            }
            None => (CountingSink::new_in_memory(), None),
        };

        match Self::begin_with_sink(spec, sink, abort_unlink_path.clone()) {
            Ok(result) => Ok(result),
            Err(err) => {
                if let Some(path) = abort_unlink_path {
                    let _ = remove_file(path);
                }
                Err(err)
            }
        }
    }

    fn begin_with_sink(
        spec: WorkbookSpec,
        mut sink: CountingSink,
        abort_unlink_path: Option<PathBuf>,
    ) -> Result<(Self, Vec<u8>), RenderError> {
        let mut entries = Vec::with_capacity(6);
        let styles_xml = build_styles_xml();
        let styles_bytes_len = styles_xml.len();
        if styles_bytes_len > 256 * 1024 {
            return Err(RenderError::XlsxLimitExceeded(
                "xl/styles.xml exceeded 256 KiB budget".to_owned(),
            ));
        }

        write_static_deflate_entry(
            &mut sink,
            &mut entries,
            "[Content_Types].xml",
            build_content_types_xml().as_bytes(),
        )?;
        write_static_deflate_entry(
            &mut sink,
            &mut entries,
            "_rels/.rels",
            build_root_rels_xml().as_bytes(),
        )?;
        write_static_deflate_entry(
            &mut sink,
            &mut entries,
            "xl/workbook.xml",
            build_workbook_xml(&spec.sheet_name).as_bytes(),
        )?;
        write_static_deflate_entry(
            &mut sink,
            &mut entries,
            "xl/_rels/workbook.xml.rels",
            build_workbook_rels_xml().as_bytes(),
        )?;
        write_static_deflate_entry(
            &mut sink,
            &mut entries,
            "xl/styles.xml",
            styles_xml.as_bytes(),
        )?;

        // Open streaming `xl/worksheets/sheet1.xml` with ZIP64 Local File Header
        // (`Version Needed = 45`, `GPBF = 0x0008`, `0xFFFF_FFFF` sizes + `0x0001` extra field).
        let sheet_local_header_offset = sink.bytes_written;
        write_local_file_header(
            &mut sink,
            "xl/worksheets/sheet1.xml",
            ZIP_FLAG_DATA_DESCRIPTOR,
            0,
            u32::MAX,
            u32::MAX,
            true,
        )?;

        let mut stream = HashedDeflateStream::start(sink);
        let mut row_scratch = String::with_capacity(ROW_SCRATCH_CAP);

        // Worksheet XML prologue + `<outlinePr summaryBelow="0" summaryRight="0"/>`.
        row_scratch.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
        row_scratch.push_str(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        );
        row_scratch
            .push_str(r#"<sheetPr><outlinePr summaryBelow="0" summaryRight="0"/></sheetPr>"#);
        row_scratch.push_str("<sheetData>");

        // Emit header row (row 1).
        format_header_row(&spec.headers, &mut row_scratch);
        stream.write_bytes(row_scratch.as_bytes())?;
        row_scratch.clear();

        let mut writer = Self {
            spec,
            entries,
            sheet_local_header_offset,
            sheet_stream: Some(stream),
            abort_unlink_path,
            current_excel_row: 2,
            rows_written: 0,
            row_scratch,
            styles_bytes_len,
            peak_buffer_bytes: 0,
        };
        writer.record_buffer_footprint()?;

        let chunk = writer.take_in_memory_chunk()?;
        Ok((writer, chunk))
    }

    /// Appends a bounded batch of NDJSON rows (`<= 256 KiB`, `<= 1 000` rows).
    pub fn push_batch(&mut self, rows_ndjson_batch: &[u8]) -> Result<Vec<u8>, RenderError> {
        if rows_ndjson_batch.len() > MAX_BATCH_BYTES {
            return Err(RenderError::XlsxLimitExceeded(format!(
                "push_batch payload {} bytes exceeds MAX_BATCH_BYTES ({MAX_BATCH_BYTES})",
                rows_ndjson_batch.len()
            )));
        }

        let text = std::str::from_utf8(rows_ndjson_batch)
            .map_err(|err| RenderError::InvalidUtf8(format!("NDJSON batch UTF-8 error: {err}")))?;

        let mut batch_rows = 0usize;
        for line in text.split('\n') {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            batch_rows += 1;
            if batch_rows > MAX_BATCH_ROWS {
                return Err(RenderError::XlsxLimitExceeded(format!(
                    "push_batch rows exceed MAX_BATCH_ROWS ({MAX_BATCH_ROWS})"
                )));
            }

            let row: XlsxRow = serde_json::from_str(trimmed).map_err(|err| {
                RenderError::InvalidJcsInput(format!(
                    "invalid NDJSON row at line {batch_rows}: {err}"
                ))
            })?;

            self.write_single_row(&row)?;
        }

        self.record_buffer_footprint()?;
        self.take_in_memory_chunk()
    }

    fn write_single_row(&mut self, row: &XlsxRow) -> Result<(), RenderError> {
        let excel_row = self.current_excel_row;
        self.current_excel_row = self
            .current_excel_row
            .checked_add(1)
            .ok_or_else(|| RenderError::XlsxLimitExceeded("Excel row index overflow".to_owned()))?;
        self.rows_written += 1;

        self.row_scratch.clear();
        self.row_scratch.push_str("<row r=\"");
        push_u32(&mut self.row_scratch, excel_row);
        self.row_scratch.push('"');
        if let Some(level) = row.outline_level
            && level > 0
        {
            let clamped = level.min(7);
            self.row_scratch.push_str(" outlineLevel=\"");
            push_u32(&mut self.row_scratch, u32::from(clamped));
            self.row_scratch.push('"');
        }
        self.row_scratch.push('>');

        for (col_idx, cell) in row.cells.iter().enumerate() {
            format_cell(
                excel_row,
                col_idx,
                cell,
                row.is_summary,
                self.spec.overflow_policy,
                &mut self.row_scratch,
            )?;
        }
        self.row_scratch.push_str("</row>");

        let stream = self.sheet_stream.as_mut().ok_or_else(|| {
            RenderError::XlsxStreamIoFailed("XLSX writer already finished".to_owned())
        })?;
        stream.write_bytes(self.row_scratch.as_bytes())?;
        self.row_scratch.clear();
        if self.row_scratch.capacity() > ROW_SCRATCH_CAP * 2 {
            self.row_scratch.shrink_to(ROW_SCRATCH_CAP);
        }
        Ok(())
    }

    /// Flushes `xl/worksheets/sheet1.xml`, writes the 24-byte ZIP64 Data Descriptor (`0x08074b50`),
    /// writes the Central Directory + ZIP64 EOCD/Locator/EOCD, and returns `(final_chunk, stats)`.
    pub fn finish(mut self) -> Result<(Vec<u8>, XlsxFinishStats), RenderError> {
        let mut stream = self.sheet_stream.take().ok_or_else(|| {
            RenderError::XlsxStreamIoFailed("XLSX writer already finished".to_owned())
        })?;

        stream.write_bytes(b"</sheetData></worksheet>")?;
        let (mut sink, crc32, compressed_size, uncompressed_size) = stream.finish()?;

        // Mandatory 24-byte ZIP64 Data Descriptor immediately after compressed sheet1.xml stream.
        write_zip64_data_descriptor(&mut sink, crc32, compressed_size, uncompressed_size)?;

        self.entries.push(ZipEntryRecord {
            name: "xl/worksheets/sheet1.xml".to_owned(),
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset: self.sheet_local_header_offset,
            used_data_descriptor: true,
        });

        // Write Central Directory + ZIP64 EOCD + ZIP64 EOCD Locator + EOCD.
        let cd_offset = sink.bytes_written;
        for entry in &self.entries {
            write_central_directory_header(&mut sink, entry)?;
        }
        let cd_size = sink.bytes_written.saturating_sub(cd_offset);
        let entry_count = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);

        let zip64_eocd_offset = sink.bytes_written;
        write_zip64_eocd(&mut sink, entry_count, cd_size, cd_offset)?;
        write_zip64_eocd_locator(&mut sink, zip64_eocd_offset)?;
        write_eocd(&mut sink, entry_count, cd_size, cd_offset)?;

        sink.flush()?;
        self.abort_unlink_path = None;
        let buf_now = self.compute_buffer_footprint(sink.buffer_bytes());
        if buf_now > self.peak_buffer_bytes {
            self.peak_buffer_bytes = buf_now;
        }
        let total_archive_bytes = sink.bytes_written;
        let final_chunk = sink.take_chunk();

        Ok((
            final_chunk,
            XlsxFinishStats {
                rows_written: self.rows_written,
                uncompressed_sheet_bytes: uncompressed_size,
                compressed_sheet_bytes: compressed_size,
                peak_buffer_bytes: self.peak_buffer_bytes,
                total_archive_bytes,
            },
        ))
    }

    /// Aborts an in-progress XLSX export, closes buffers, and unconditionally unlinks any partial file on disk.
    pub fn abort(mut self) {
        self.cleanup_partial_file();
    }

    fn cleanup_partial_file(&mut self) {
        drop(self.sheet_stream.take());
        if let Some(path) = self.abort_unlink_path.take() {
            let _ = remove_file(path);
        }
    }

    /// Returns the peak internal buffer footprint in bytes observed so far (`<= 1.58 MiB`).
    #[must_use]
    pub const fn peak_buffer_bytes(&self) -> usize {
        self.peak_buffer_bytes
    }

    fn compute_buffer_footprint(&self, sink_buf_bytes: usize) -> usize {
        DEFLATE_STATE_ESTIMATE_BYTES
            + sink_buf_bytes
            + self.row_scratch.capacity()
            + self.styles_bytes_len
    }

    fn record_buffer_footprint(&mut self) -> Result<(), RenderError> {
        let sink_buf = self
            .sheet_stream
            .as_ref()
            .map_or(0, |s| s.encoder.get_ref().sink.buffer_bytes());
        let current = self.compute_buffer_footprint(sink_buf);
        if current > self.peak_buffer_bytes {
            self.peak_buffer_bytes = current;
        }
        if current > MAX_WRITER_BUFFER_BYTES {
            return Err(RenderError::XlsxLimitExceeded(format!(
                "writer buffer {current} bytes exceeded O(1) limit {MAX_WRITER_BUFFER_BYTES}"
            )));
        }
        Ok(())
    }

    fn take_in_memory_chunk(&mut self) -> Result<Vec<u8>, RenderError> {
        let stream = self.sheet_stream.as_mut().ok_or_else(|| {
            RenderError::XlsxStreamIoFailed("XLSX writer already closed".to_owned())
        })?;
        Ok(stream.encoder.get_mut().sink.take_chunk())
    }
}

impl Drop for AifinaRsXlsxWriter {
    fn drop(&mut self) {
        self.cleanup_partial_file();
    }
}

fn validate_workbook_spec(spec: &WorkbookSpec) -> Result<(), RenderError> {
    let trimmed = spec.sheet_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 31 {
        return Err(RenderError::InvalidJcsInput(
            "sheet_name must be 1..=31 characters".to_owned(),
        ));
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
    {
        return Err(RenderError::InvalidJcsInput(
            "sheet_name contains forbidden Excel characters".to_owned(),
        ));
    }
    if spec.headers.is_empty() {
        return Err(RenderError::InvalidJcsInput(
            "headers must be non-empty".to_owned(),
        ));
    }
    Ok(())
}

fn format_header_row(headers: &[String], out: &mut String) {
    out.push_str("<row r=\"1\">");
    for (col_idx, header) in headers.iter().enumerate() {
        let safe = escape_xml_text(&sanitize_xml_chars(&sanitize_formula_injection(header)));
        out.push_str("<c r=\"");
        push_excel_col_ref(col_idx, out);
        out.push_str("1\" t=\"inlineStr\" s=\"1\"><is><t>");
        out.push_str(&safe);
        out.push_str("</t></is></c>");
    }
    out.push_str("</row>");
}

fn write_inline_str_cell(
    out: &mut String,
    col_idx: usize,
    excel_row: u32,
    style: Option<&str>,
    escaped_text: &str,
) {
    out.push_str("<c r=\"");
    push_excel_col_ref(col_idx, out);
    push_u32(out, excel_row);
    out.push_str("\" t=\"inlineStr\"");
    if let Some(s) = style {
        out.push_str(" s=\"");
        out.push_str(s);
        out.push('"');
    }
    out.push_str("><is><t>");
    out.push_str(escaped_text);
    out.push_str("</t></is></c>");
}

fn format_cell(
    excel_row: u32,
    col_idx: usize,
    cell: &XlsxCell,
    is_summary: bool,
    overflow_policy: OverflowPolicy,
    out: &mut String,
) -> Result<(), RenderError> {
    match cell {
        XlsxCell::Empty => Ok(()),
        XlsxCell::Text { value } => {
            let safe = escape_xml_text(&sanitize_xml_chars(&sanitize_formula_injection(value)));
            let style = if is_summary { "3" } else { "0" };
            write_inline_str_cell(out, col_idx, excel_row, Some(style), &safe);
            Ok(())
        }
        XlsxCell::MoneyMinor { minor } => {
            let formatted = format_minor_kopecks(*minor);
            let style = if is_summary { "3" } else { "2" };
            if minor.unsigned_abs() > MAX_SAFE_EXCEL_MINOR {
                match overflow_policy {
                    OverflowPolicy::FailClosed => {
                        return Err(RenderError::XlsxLimitExceeded(format!(
                            "money value {minor} exceeds 10^15 - 1 IEEE-754 safe mantissa"
                        )));
                    }
                    OverflowPolicy::InlineStrExact => {
                        write_inline_str_cell(out, col_idx, excel_row, Some(style), &formatted);
                        return Ok(());
                    }
                }
            }
            out.push_str("<c r=\"");
            push_excel_col_ref(col_idx, out);
            push_u32(out, excel_row);
            out.push_str("\" s=\"");
            out.push_str(style);
            out.push_str("\"><v>");
            out.push_str(&formatted);
            out.push_str("</v></c>");
            Ok(())
        }
        XlsxCell::Integer { value } => {
            if value.unsigned_abs() > MAX_SAFE_EXCEL_MINOR {
                match overflow_policy {
                    OverflowPolicy::FailClosed => {
                        return Err(RenderError::XlsxLimitExceeded(format!(
                            "integer value {value} exceeds 10^15 - 1 IEEE-754 safe mantissa"
                        )));
                    }
                    OverflowPolicy::InlineStrExact => {
                        write_inline_str_cell(out, col_idx, excel_row, None, &value.to_string());
                        return Ok(());
                    }
                }
            }
            out.push_str("<c r=\"");
            push_excel_col_ref(col_idx, out);
            push_u32(out, excel_row);
            out.push_str("\"><v>");
            push_i64(out, *value);
            out.push_str("</v></c>");
            Ok(())
        }
        XlsxCell::Subtotal9 {
            start_row,
            end_row,
            cached_minor,
        } => {
            if *start_row == 0 || *end_row < *start_row {
                return Err(RenderError::InvalidJcsInput(format!(
                    "invalid SUBTOTAL(9, ...) range {start_row}:{end_row}"
                )));
            }
            let cached_str = format_minor_kopecks(*cached_minor);
            if cached_minor.unsigned_abs() > MAX_SAFE_EXCEL_MINOR {
                match overflow_policy {
                    OverflowPolicy::FailClosed => {
                        return Err(RenderError::XlsxLimitExceeded(format!(
                            "subtotal cached value {cached_minor} exceeds 10^15 - 1 IEEE-754 limit"
                        )));
                    }
                    OverflowPolicy::InlineStrExact => {
                        write_inline_str_cell(out, col_idx, excel_row, Some("3"), &cached_str);
                        return Ok(());
                    }
                }
            }
            let mut col_ref = String::with_capacity(4);
            push_excel_col_ref(col_idx, &mut col_ref);
            out.push_str("<c r=\"");
            out.push_str(&col_ref);
            push_u32(out, excel_row);
            out.push_str("\" s=\"3\"><f>SUBTOTAL(9,");
            out.push_str(&col_ref);
            push_u32(out, *start_row);
            out.push(':');
            out.push_str(&col_ref);
            push_u32(out, *end_row);
            out.push_str(")</f><v>");
            out.push_str(&cached_str);
            out.push_str("</v></c>");
            Ok(())
        }
    }
}

fn push_u32(out: &mut String, val: u32) {
    use std::fmt::Write as _;
    let _ = write!(out, "{val}");
}

fn push_i64(out: &mut String, val: i64) {
    use std::fmt::Write as _;
    let _ = write!(out, "{val}");
}

fn write_static_deflate_entry(
    sink: &mut CountingSink,
    entries: &mut Vec<ZipEntryRecord>,
    name: &str,
    plain: &[u8],
) -> Result<(), RenderError> {
    let mut crc = Crc32Hasher::new();
    crc.update(plain);
    let crc32 = crc.finalize();

    let mut enc = DeflateEncoder::new(Vec::with_capacity(plain.len()), Compression::fast());
    enc.write_all(plain)
        .map_err(|err| RenderError::XlsxStreamIoFailed(format!("static deflate error: {err}")))?;
    let compressed = enc
        .finish()
        .map_err(|err| RenderError::XlsxStreamIoFailed(format!("static finish error: {err}")))?;

    let compressed_size = u64::try_from(compressed.len()).unwrap_or(u64::MAX);
    let uncompressed_size = u64::try_from(plain.len()).unwrap_or(u64::MAX);
    let offset = sink.bytes_written;

    write_local_file_header(
        sink,
        name,
        0,
        crc32,
        u32::try_from(compressed_size).unwrap_or(u32::MAX),
        u32::try_from(uncompressed_size).unwrap_or(u32::MAX),
        false,
    )?;
    sink.write_all(&compressed)?;

    entries.push(ZipEntryRecord {
        name: name.to_owned(),
        crc32,
        compressed_size,
        uncompressed_size,
        local_header_offset: offset,
        used_data_descriptor: false,
    });
    Ok(())
}

fn write_local_file_header(
    sink: &mut CountingSink,
    name: &str,
    flags: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    include_zip64_extra: bool,
) -> Result<(), RenderError> {
    let name_bytes = name.as_bytes();
    let name_len = u16::try_from(name_bytes.len())
        .map_err(|_| RenderError::XlsxLimitExceeded("ZIP entry name too long".to_owned()))?;
    let extra_len: u16 = if include_zip64_extra { 20 } else { 0 };

    let mut hdr = [0u8; 30];
    hdr[0..4].copy_from_slice(&ZIP_LFH_SIG.to_le_bytes());
    hdr[4..6].copy_from_slice(&ZIP_VERSION_45.to_le_bytes());
    hdr[6..8].copy_from_slice(&flags.to_le_bytes());
    hdr[8..10].copy_from_slice(&ZIP_METHOD_DEFLATE.to_le_bytes());
    // Deterministic DOS time/date (00:00:00, 2026-01-01 -> (46 << 9) | (1 << 5) | 1 = 0x5C21)
    hdr[10..12].copy_from_slice(&0u16.to_le_bytes());
    hdr[12..14].copy_from_slice(&0x5C21u16.to_le_bytes());
    hdr[14..18].copy_from_slice(&crc32.to_le_bytes());
    hdr[18..22].copy_from_slice(&compressed_size.to_le_bytes());
    hdr[22..26].copy_from_slice(&uncompressed_size.to_le_bytes());
    hdr[26..28].copy_from_slice(&name_len.to_le_bytes());
    hdr[28..30].copy_from_slice(&extra_len.to_le_bytes());

    sink.write_all(&hdr)?;
    sink.write_all(name_bytes)?;
    if include_zip64_extra {
        // PKWARE APPNOTE.TXT §4.5.3: LFH Zip64 Extended Information Extra Field (0x0001)
        // must accompany 24-byte ZIP64 Data Descriptor (uncompressed_size=0, compressed_size=0).
        let mut extra = [0u8; 20];
        extra[0..2].copy_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        extra[2..4].copy_from_slice(&16u16.to_le_bytes());
        extra[4..12].copy_from_slice(&0u64.to_le_bytes());
        extra[12..20].copy_from_slice(&0u64.to_le_bytes());
        sink.write_all(&extra)?;
    }
    Ok(())
}

fn write_zip64_data_descriptor(
    sink: &mut CountingSink,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
) -> Result<(), RenderError> {
    let mut dd = [0u8; 24];
    dd[0..4].copy_from_slice(&ZIP_DATA_DESC_SIG.to_le_bytes());
    dd[4..8].copy_from_slice(&crc32.to_le_bytes());
    dd[8..16].copy_from_slice(&compressed_size.to_le_bytes());
    dd[16..24].copy_from_slice(&uncompressed_size.to_le_bytes());
    sink.write_all(&dd)
}

fn write_central_directory_header(
    sink: &mut CountingSink,
    entry: &ZipEntryRecord,
) -> Result<(), RenderError> {
    let name_bytes = entry.name.as_bytes();
    let name_len = u16::try_from(name_bytes.len())
        .map_err(|_| RenderError::XlsxLimitExceeded("ZIP entry name too long".to_owned()))?;
    let flags = if entry.used_data_descriptor {
        ZIP_FLAG_DATA_DESCRIPTOR
    } else {
        0
    };

    let needs_zip64 = entry.used_data_descriptor
        || entry.uncompressed_size >= u64::from(u32::MAX)
        || entry.compressed_size >= u64::from(u32::MAX)
        || entry.local_header_offset >= u64::from(u32::MAX);

    let extra_len: u16 = if needs_zip64 { 28 } else { 0 };
    let uncomp_32 = if needs_zip64 {
        u32::MAX
    } else {
        u32::try_from(entry.uncompressed_size).unwrap_or(u32::MAX)
    };
    let comp_32 = if needs_zip64 {
        u32::MAX
    } else {
        u32::try_from(entry.compressed_size).unwrap_or(u32::MAX)
    };
    let offset_32 = if needs_zip64 {
        u32::MAX
    } else {
        u32::try_from(entry.local_header_offset).unwrap_or(u32::MAX)
    };

    let version_made_by: u16 = (3u16 << 8) | ZIP_VERSION_45;

    let mut cd = [0u8; 46];
    cd[0..4].copy_from_slice(&ZIP_CD_SIG.to_le_bytes());
    cd[4..6].copy_from_slice(&version_made_by.to_le_bytes());
    cd[6..8].copy_from_slice(&ZIP_VERSION_45.to_le_bytes());
    cd[8..10].copy_from_slice(&flags.to_le_bytes());
    cd[10..12].copy_from_slice(&ZIP_METHOD_DEFLATE.to_le_bytes());
    cd[12..14].copy_from_slice(&0u16.to_le_bytes());
    cd[14..16].copy_from_slice(&0x5C21u16.to_le_bytes());
    cd[16..20].copy_from_slice(&entry.crc32.to_le_bytes());
    cd[20..24].copy_from_slice(&comp_32.to_le_bytes());
    cd[24..28].copy_from_slice(&uncomp_32.to_le_bytes());
    cd[28..30].copy_from_slice(&name_len.to_le_bytes());
    cd[30..32].copy_from_slice(&extra_len.to_le_bytes());
    cd[32..34].copy_from_slice(&0u16.to_le_bytes());
    cd[34..36].copy_from_slice(&0u16.to_le_bytes());
    cd[36..38].copy_from_slice(&0u16.to_le_bytes());
    cd[38..42].copy_from_slice(&0u32.to_le_bytes());
    cd[42..46].copy_from_slice(&offset_32.to_le_bytes());

    sink.write_all(&cd)?;
    sink.write_all(name_bytes)?;

    if needs_zip64 {
        let mut extra = [0u8; 28];
        extra[0..2].copy_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        extra[2..4].copy_from_slice(&24u16.to_le_bytes());
        extra[4..12].copy_from_slice(&entry.uncompressed_size.to_le_bytes());
        extra[12..20].copy_from_slice(&entry.compressed_size.to_le_bytes());
        extra[20..28].copy_from_slice(&entry.local_header_offset.to_le_bytes());
        sink.write_all(&extra)?;
    }

    Ok(())
}

fn write_zip64_eocd(
    sink: &mut CountingSink,
    entry_count: u64,
    cd_size: u64,
    cd_offset: u64,
) -> Result<(), RenderError> {
    let version_made_by: u16 = (3u16 << 8) | ZIP_VERSION_45;
    let mut rec = [0u8; 56];
    rec[0..4].copy_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
    rec[4..12].copy_from_slice(&44u64.to_le_bytes());
    rec[12..14].copy_from_slice(&version_made_by.to_le_bytes());
    rec[14..16].copy_from_slice(&ZIP_VERSION_45.to_le_bytes());
    rec[16..20].copy_from_slice(&0u32.to_le_bytes());
    rec[20..24].copy_from_slice(&0u32.to_le_bytes());
    rec[24..32].copy_from_slice(&entry_count.to_le_bytes());
    rec[32..40].copy_from_slice(&entry_count.to_le_bytes());
    rec[40..48].copy_from_slice(&cd_size.to_le_bytes());
    rec[48..56].copy_from_slice(&cd_offset.to_le_bytes());
    sink.write_all(&rec)
}

fn write_zip64_eocd_locator(
    sink: &mut CountingSink,
    zip64_eocd_offset: u64,
) -> Result<(), RenderError> {
    let mut loc = [0u8; 20];
    loc[0..4].copy_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
    loc[4..8].copy_from_slice(&0u32.to_le_bytes());
    loc[8..16].copy_from_slice(&zip64_eocd_offset.to_le_bytes());
    loc[16..20].copy_from_slice(&1u32.to_le_bytes());
    sink.write_all(&loc)
}

fn write_eocd(
    sink: &mut CountingSink,
    entry_count: u64,
    cd_size: u64,
    cd_offset: u64,
) -> Result<(), RenderError> {
    let count_16 = u16::try_from(entry_count).unwrap_or(u16::MAX);
    let size_32 = u32::try_from(cd_size).unwrap_or(u32::MAX);
    let offset_32 = u32::try_from(cd_offset).unwrap_or(u32::MAX);

    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    eocd[4..6].copy_from_slice(&0u16.to_le_bytes());
    eocd[6..8].copy_from_slice(&0u16.to_le_bytes());
    eocd[8..10].copy_from_slice(&count_16.to_le_bytes());
    eocd[10..12].copy_from_slice(&count_16.to_le_bytes());
    eocd[12..16].copy_from_slice(&size_32.to_le_bytes());
    eocd[16..20].copy_from_slice(&offset_32.to_le_bytes());
    eocd[20..22].copy_from_slice(&0u16.to_le_bytes());
    sink.write_all(&eocd)
}

fn build_content_types_xml() -> &'static str {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
        r#"<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
        r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
        r#"</Types>"#
    )
}

fn build_root_rels_xml() -> &'static str {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>"#,
        r#"</Relationships>"#
    )
}

fn build_workbook_xml(sheet_name: &str) -> String {
    let escaped = escape_xml_text(&sanitize_xml_chars(sheet_name));
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
            r#"<sheets><sheet name="{escaped}" sheetId="1" r:id="rId1"/></sheets>"#,
            r#"</workbook>"#
        ),
        escaped = escaped
    )
}

fn build_workbook_rels_xml() -> &'static str {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>"#,
        r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        r#"</Relationships>"#
    )
}

fn build_styles_xml() -> &'static str {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r###"<numFmts count="1"><numFmt numFmtId="164" formatCode="#,##0.00"/></numFmts>"###,
        r#"<fonts count="2">"#,
        r#"<font><sz val="10"/><name val="Liberation Sans"/></font>"#,
        r#"<font><b/><sz val="10"/><name val="Liberation Sans"/></font>"#,
        r#"</fonts>"#,
        r#"<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>"#,
        r#"<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"#,
        r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
        r#"<cellXfs count="4">"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#,
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
        r#"<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
        r#"<xf numFmtId="164" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>"#,
        r#"</cellXfs>"#,
        r#"</styleSheet>"#
    )
}

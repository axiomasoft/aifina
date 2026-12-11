//! `AFSB` v1 length-prefixed binary IPC framing over `stdin`/`stdout` (zero base64 bloat,
//! hard bounds verified strictly BEFORE allocation).

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// 4-byte ASCII frame magic `"AFSB"`.
pub const IPC_MAGIC: [u8; 4] = *b"AFSB";
/// Wire protocol version (`1`).
pub const IPC_VERSION: u16 = 1;
/// Hard ceiling for JSON header bytes (`64 KiB`).
pub const MAX_IPC_HEADER_BYTES: usize = 64 * 1024;
/// Hard ceiling for raw document body bytes (`64 MiB`, fits `50 MiB` XML without base64).
pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Header operation dispatched to an isolated `aifina-parser-worker` process.
/// Raw document payload rides in the binary `body` segment of the same `AFSB` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerRequest {
    /// Decode a quota-bounded raster and look for a QR symbol.
    DecodeRaster,
    /// Validate raw XML body against a schema (either named in `/schemas` or inline UTF-8 `xsd_xml`).
    ValidateXsd {
        /// Logical schema identifier.
        schema_id: String,
        /// Optional inline XSD schema bytes (UTF-8) when no `/schemas` bind directory is supplied.
        #[serde(default)]
        xsd_xml: Option<String>,
    },
    /// Parse a spreadsheet (`xlsx`, `xls`, `xlsb`, `ods`) via `calamine >= 0.39`.
    ParseSpreadsheet {
        /// Format label (`xlsx`, `xls`, `xlsb`, `ods`).
        format: String,
        /// Maximum uncompressed bytes allowed.
        max_uncompressed_bytes: u64,
        /// Maximum cell count allowed.
        max_cells: u64,
        /// Maximum ZIP compression ratio allowed.
        max_zip_ratio: u32,
    },
    /// Unpack and inspect a 1C `.afmig` container frame.
    ParseAfmigFrame {
        /// Maximum uncompressed bytes allowed.
        max_uncompressed_bytes: u64,
        /// Maximum ZIP compression ratio allowed.
        max_zip_ratio: u32,
    },
    /// Decode one bounded workbook into position-preserving rows.
    ParseTabularBatch {
        /// Expected uploaded container.
        format: crate::tabular_batch::WorkbookFormat,
        /// Caller ceilings, clamped to the worker hard limits.
        quota: aifina_ports::SandboxQuota,
    },
    /// Normalize acquiring evidence inside the isolated parser.
    ParseAcquiring {
        /// CSV or workbook grammar.
        format: aifina_ports::tabular::AcquiringFormat,
        /// Resource ceilings applied before normalization.
        quota: aifina_ports::SandboxQuota,
    },
    /// Parse a bank statement against the authenticated account catalog.
    ParseBankStatement {
        /// Trusted account currencies and requested booking interval.
        catalog: aifina_ports::tabular::BankFileCatalog,
    },
    /// Run a parser that a higher-level crate registered with the worker binary
    /// (`worker::WorkerExtension`). The sandbox crate stays free of domain types.
    Extension {
        /// Extension-owned operation name, for example `normalize_migration`.
        kind: String,
        /// Extension-defined JSON parameters.
        params: serde_json::Value,
    },
    /// Lightweight liveness & `/run`-empty preflight check inside sandbox.
    PreflightProbe,
    /// Security self-test probe executed inside sandbox to verify OS enforcement.
    SandboxSelfTest {
        /// Action: `"socket"`, `"fork"`, `"oom_600mib"`, `"cpu_loop"`.
        action: String,
    },
}

/// Structured response header emitted on `stdout` by `aifina-parser-worker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResponse {
    /// Whether the parser operation succeeded without sandbox/fatal error.
    pub ok: bool,
    /// Optional RFC 9457 machine error code (`aifina.parser.*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem_code: Option<String>,
    /// Optional diagnostic message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Structured JSON result payload (report, parsed sheets, preflight verdict).
    pub payload: serde_json::Value,
}

/// Writes an `AFSB` v1 frame:
/// `[4B magic "AFSB"][2B version][2B reserved=0][4B header_len][4B body_len][header JSON][raw body]`.
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T, body: &[u8]) -> io::Result<()> {
    let header_json =
        serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if header_json.is_empty() || header_json.len() > MAX_IPC_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ipc header out of bounds",
        ));
    }
    if body.len() > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ipc frame exceeds 64 MiB",
        ));
    }
    let hlen = u32::try_from(header_json.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ipc header length overflow"))?;
    let blen = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ipc body length overflow"))?;

    let mut prefix = [0u8; 16];
    prefix[0..4].copy_from_slice(&IPC_MAGIC);
    prefix[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
    prefix[8..12].copy_from_slice(&hlen.to_le_bytes());
    prefix[12..16].copy_from_slice(&blen.to_le_bytes());
    w.write_all(&prefix)?;
    w.write_all(&header_json)?;
    w.write_all(body)?;
    w.flush()
}

/// Reads and validates an `AFSB` v1 frame, rejecting invalid magic/version/reserved/lengths
/// strictly BEFORE allocating any buffer for header or body.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> io::Result<(T, Vec<u8>)> {
    let bad = |m: &'static str| io::Error::new(io::ErrorKind::InvalidData, m);
    let mut prefix = [0u8; 16];
    r.read_exact(&mut prefix)?;
    if prefix[0..4] != IPC_MAGIC {
        return Err(bad("invalid ipc magic"));
    }
    if u16::from_le_bytes([prefix[4], prefix[5]]) != IPC_VERSION {
        return Err(bad("unsupported ipc version"));
    }
    if prefix[6..8] != [0, 0] {
        return Err(bad("reserved ipc bytes must be zero"));
    }
    let hlen = u32::from_le_bytes([prefix[8], prefix[9], prefix[10], prefix[11]]) as usize;
    let blen = u32::from_le_bytes([prefix[12], prefix[13], prefix[14], prefix[15]]) as usize;
    if hlen == 0 || hlen > MAX_IPC_HEADER_BYTES || blen > MAX_IPC_FRAME_BYTES {
        return Err(bad("invalid ipc length"));
    }
    let mut header_json = vec![0u8; hlen];
    r.read_exact(&mut header_json)?;
    let msg = serde_json::from_slice(&header_json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut body = vec![0u8; blen];
    r.read_exact(&mut body)?;
    Ok((msg, body))
}

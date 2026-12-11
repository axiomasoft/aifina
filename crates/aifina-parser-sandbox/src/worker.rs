//! Single-threaded isolated parser worker executed inside `bwrap`/Seatbelt/AppContainer.
//!
//! Startup sequence (zero race, 100% safe Rust):
//! 1. Apply `nix::sys::resource::setrlimit` (`RLIMIT_AS`, `RLIMIT_CPU`, `RLIMIT_FSIZE=0`,
//!    `RLIMIT_NOFILE`, `RLIMIT_CORE=0`).
//! 2. Install Stage-2 `seccomp-bpf` allowlist (`seccompiler::apply_filter`).
//! 3. Read exactly ONE `AFSB` v1 frame from `stdin`.
//! 4. Execute requested parser (`libxml2 2.15.4`, `calamine >= 0.39`, `.afmig`, or self-test probe).
//! 5. Write exactly ONE `AFSB` v1 response frame to `stdout` and exit.

use std::io;
use std::path::{Path, PathBuf};

use aifina_core::ProblemDetails;
use aifina_ports::ParsedTabularSheet;
use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, CellValue, Libxml2XsdValidator, unpack_afmig_bytes,
};

use crate::ipc::{MAX_IPC_FRAME_BYTES, WorkerRequest, WorkerResponse, read_frame, write_frame};
use crate::seccomp::apply_stage2_seccomp;

/// Default XSD schema mount path inside Linux `bwrap` (overridable via `--schema-dir`).
pub const DEFAULT_SCHEMA_DIR: &str = "/schemas";

/// Resource limits applied by the worker itself BEFORE Stage-2 seccomp and BEFORE reading `stdin`.
#[derive(Debug, Clone, Copy)]
pub struct WorkerRlimits {
    /// Virtual address space limit (`RLIMIT_AS`, default 512 MiB).
    pub rlimit_as_bytes: u64,
    /// CPU time limit in seconds (`RLIMIT_CPU`, default 5 s).
    pub rlimit_cpu_secs: u64,
    /// Max open file descriptors (`RLIMIT_NOFILE`, default 16).
    pub rlimit_nofile: u64,
}

impl Default for WorkerRlimits {
    fn default() -> Self {
        Self {
            rlimit_as_bytes: 512 * 1024 * 1024,
            rlimit_cpu_secs: 5,
            rlimit_nofile: 16,
        }
    }
}

/// Applies strict POSIX `setrlimit` caps inside the worker process (100% safe via `nix`).
#[cfg(unix)]
pub fn apply_worker_rlimits(limits: WorkerRlimits) -> Result<(), String> {
    use nix::sys::resource::{Resource, setrlimit};

    setrlimit(
        Resource::RLIMIT_AS,
        limits.rlimit_as_bytes,
        limits.rlimit_as_bytes,
    )
    .map_err(|e| format!("setrlimit(RLIMIT_AS) failed: {e}"))?;
    setrlimit(
        Resource::RLIMIT_CPU,
        limits.rlimit_cpu_secs,
        limits.rlimit_cpu_secs,
    )
    .map_err(|e| format!("setrlimit(RLIMIT_CPU) failed: {e}"))?;
    setrlimit(Resource::RLIMIT_FSIZE, 0, 0)
        .map_err(|e| format!("setrlimit(RLIMIT_FSIZE=0) failed: {e}"))?;
    setrlimit(
        Resource::RLIMIT_NOFILE,
        limits.rlimit_nofile,
        limits.rlimit_nofile,
    )
    .map_err(|e| format!("setrlimit(RLIMIT_NOFILE) failed: {e}"))?;
    setrlimit(Resource::RLIMIT_CORE, 0, 0)
        .map_err(|e| format!("setrlimit(RLIMIT_CORE=0) failed: {e}"))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn apply_worker_rlimits(_limits: WorkerRlimits) -> Result<(), String> {
    Ok(())
}

/// Parses CLI arguments (`--rlimit-as-bytes`, `--rlimit-cpu-secs`, `--rlimit-nofile`, `--schema-dir`)
/// for `aifina-parser-worker`.
#[must_use]
pub fn parse_worker_cli_args(args: &[String]) -> (WorkerRlimits, PathBuf) {
    let mut limits = WorkerRlimits::default();
    let mut schema_dir = PathBuf::from(DEFAULT_SCHEMA_DIR);
    let mut i = 1usize;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--rlimit-as-bytes" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_as_bytes = v;
                }
                i += 2;
            }
            "--rlimit-cpu-secs" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_cpu_secs = v;
                }
                i += 2;
            }
            "--rlimit-nofile" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_nofile = v;
                }
                i += 2;
            }
            "--schema-dir" => {
                if !args[i + 1].is_empty() {
                    schema_dir = PathBuf::from(&args[i + 1]);
                }
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    (limits, schema_dir)
}

/// Resolves `<schema_dir>/<schema_id>.xsd` while rejecting path traversal segments.
pub fn resolve_schema_file(schema_dir: &Path, schema_id: &str) -> Result<PathBuf, String> {
    if schema_id.is_empty()
        || schema_id.contains('/')
        || schema_id.contains('\\')
        || schema_id.contains("..")
    {
        return Err(format!("invalid schema_id `{schema_id}`"));
    }
    Ok(schema_dir.join(format!("{schema_id}.xsd")))
}

/// Main worker entrypoint using the default `/schemas` schema directory.
pub fn run_worker_main(limits: WorkerRlimits) -> Result<(), String> {
    run_worker_main_with_schema_dir(limits, Path::new(DEFAULT_SCHEMA_DIR))
}

/// Main worker entrypoint: applies `setrlimit` -> Stage-2 `seccomp-bpf` -> processes 1 `AFSB` frame
/// with named XSD lookup resolved against `schema_dir`.
pub fn run_worker_main_with_schema_dir(
    limits: WorkerRlimits,
    schema_dir: &Path,
) -> Result<(), String> {
    run_worker_main_with_extensions(limits, schema_dir, &[])
}

/// Parser linked into a worker binary by a crate above the sandbox (for example the migration
/// normalizer). It runs inside the same rlimits and seccomp filter as the built-in parsers.
pub trait WorkerExtension: Sync {
    /// Handle `WorkerRequest::Extension`. Returns `None` when `kind` belongs to another extension.
    fn handle(
        &self,
        kind: &str,
        params: &serde_json::Value,
        body: &[u8],
    ) -> Option<Result<serde_json::Value, ProblemDetails>>;
}

/// Same as [`run_worker_main_with_schema_dir`], with extension parsers the binary links in.
pub fn run_worker_main_with_extensions(
    limits: WorkerRlimits,
    schema_dir: &Path,
    extensions: &[&dyn WorkerExtension],
) -> Result<(), String> {
    apply_worker_rlimits(limits)?;
    apply_stage2_seccomp()?;

    let mut stdin = io::stdin().lock();
    let (req, body): (WorkerRequest, Vec<u8>) =
        read_frame(&mut stdin).map_err(|e| format!("worker failed to read AFSB frame: {e}"))?;

    let (resp, resp_body) = dispatch_worker_request(req, &body, schema_dir, extensions);
    let mut stdout = io::stdout().lock();
    write_frame(&mut stdout, &resp, &resp_body)
        .map_err(|e| format!("worker failed to write AFSB response: {e}"))
}

fn ok_body_response<T: serde::Serialize>(value: &T) -> (WorkerResponse, Vec<u8>) {
    match serde_json::to_vec(value) {
        Ok(bytes) if bytes.len() <= MAX_IPC_FRAME_BYTES => (
            WorkerResponse {
                ok: true,
                problem_code: None,
                detail: None,
                payload: serde_json::Value::Null,
            },
            bytes,
        ),
        Ok(bytes) => err_response(
            "aifina.parser.payload_too_large",
            format!(
                "serialized parser output {} bytes exceeds 64 MiB AFSB body limit",
                bytes.len()
            ),
        ),
        Err(e) => err_response(
            "aifina.parser.sandbox_timeout_or_killed",
            format!("failed to serialize parser worker result: {e}"),
        ),
    }
}

fn err_response(code: &str, mut detail: String) -> (WorkerResponse, Vec<u8>) {
    if detail.len() > 4096 {
        let mut end = 4096;
        while !detail.is_char_boundary(end) {
            end -= 1;
        }
        detail.truncate(end);
    }
    (
        WorkerResponse {
            ok: false,
            problem_code: Some(code.to_owned()),
            detail: Some(detail),
            payload: serde_json::Value::Null,
        },
        Vec::new(),
    )
}

pub(crate) fn dispatch_worker_request(
    req: WorkerRequest,
    body: &[u8],
    schema_dir: &Path,
    extensions: &[&dyn WorkerExtension],
) -> (WorkerResponse, Vec<u8>) {
    match req {
        WorkerRequest::ParseTabularBatch { format, quota } => {
            crate::tabular_batch::response(format, &quota, body).unwrap_or_else(|e| {
                err_response("aifina.parser.tabular_bomb_rejected", e.to_string())
            })
        }
        WorkerRequest::DecodeRaster => crate::ocr_raster::decode(body)
            .unwrap_or_else(|e| err_response("aifina.validation.invalid_payload", e)),
        WorkerRequest::ParseAcquiring { format, quota } => {
            match aifina_xml_xsd::acquiring_registry_parser::parse(format, body, &quota) {
                Ok(registry) => ok_body_response(&registry),
                Err(error) => err_response(&error.code, error.detail),
            }
        }
        WorkerRequest::ParseBankStatement { catalog } => {
            match crate::compat::dispatch_legacy_bank_statement(&catalog, body) {
                Ok(data) => ok_body_response(&data),
                Err(problem) => err_response(&problem.code, problem.detail),
            }
        }
        WorkerRequest::Extension { kind, params } => match extensions
            .iter()
            .find_map(|extension| extension.handle(&kind, &params, body))
        {
            Some(Ok(data)) => ok_body_response(&data),
            Some(Err(problem)) => err_response(&problem.code, problem.detail),
            None => err_response(
                "aifina.validation.invalid_payload",
                format!("worker has no parser for `{kind}`"),
            ),
        },
        WorkerRequest::PreflightProbe => ok_body_response(&serde_json::json!({
            "ok": true,
            "sandbox": "aifina-parser-worker",
        })),
        WorkerRequest::ValidateXsd { schema_id, xsd_xml } => {
            let xsd_bytes = if let Some(inline) = xsd_xml {
                inline.into_bytes()
            } else {
                let schema_path = match resolve_schema_file(schema_dir, &schema_id) {
                    Ok(p) => p,
                    Err(e) => return err_response("aifina.validation.invalid_payload", e),
                };
                match std::fs::read(&schema_path) {
                    Ok(b) => b,
                    Err(e) => {
                        return err_response(
                            "aifina.resource.not_found",
                            format!(
                                "schema `{schema_id}` unreadable at `{}`: {e}",
                                schema_path.display()
                            ),
                        );
                    }
                }
            };
            match Libxml2XsdValidator::validate_with_xsd_bytes(body, &xsd_bytes, &schema_id) {
                Ok(report) => ok_body_response(&report),
                Err(prob) => err_response(&prob.code, prob.detail),
            }
        }
        WorkerRequest::ParseSpreadsheet {
            format: _,
            max_uncompressed_bytes,
            max_cells,
            max_zip_ratio,
        } => {
            let hard = aifina_ports::SandboxQuota::default_spreadsheet();
            let policy = aifina_xml_xsd::zip_bomb_guard::ZipGuardPolicy {
                max_unpacked_bytes: max_uncompressed_bytes.min(hard.max_uncompressed_bytes),
                max_compression_ratio: u64::from(max_zip_ratio.min(hard.max_zip_ratio)),
                ..aifina_xml_xsd::zip_bomb_guard::ZipGuardPolicy::spreadsheet_strict()
            };
            let opts = CalamineParseOptions {
                max_cells: usize::try_from(max_cells.min(hard.max_cells)).unwrap_or(500_000),
                ..CalamineParseOptions::default()
            };
            match aifina_xml_xsd::spreadsheet_calamine::parse_calamine_bounded(body, &opts, policy)
            {
                Ok(parsed) => {
                    let sheets: Vec<ParsedTabularSheet> = parsed
                        .sheets
                        .into_iter()
                        .map(|s| {
                            let mut cell_count = 0u64;
                            let rows: Vec<Vec<String>> = s
                                .rows
                                .into_iter()
                                .map(|r| {
                                    r.cells
                                        .into_iter()
                                        .map(|c| {
                                            cell_count = cell_count.saturating_add(1);
                                            match c.value {
                                                CellValue::Empty => String::new(),
                                                CellValue::Text { value } => value,
                                                CellValue::Int { value } => value.to_string(),
                                                CellValue::Decimal { decimal_str, .. } => {
                                                    decimal_str
                                                }
                                                CellValue::Bool { value } => value.to_string(),
                                            }
                                        })
                                        .collect()
                                })
                                .collect();
                            ParsedTabularSheet {
                                name: s.name,
                                rows,
                                cell_count,
                            }
                        })
                        .collect();
                    ok_body_response(&sheets)
                }
                Err(err) => err_response("aifina.parser.tabular_bomb_rejected", err.to_string()),
            }
        }
        WorkerRequest::ParseAfmigFrame {
            max_uncompressed_bytes,
            max_zip_ratio,
        } => {
            let policy = AfmigUnpackPolicy {
                max_unpacked_bytes: max_uncompressed_bytes,
                max_compression_ratio: u64::from(max_zip_ratio),
                ..AfmigUnpackPolicy::default()
            };
            match unpack_afmig_bytes(body, &policy) {
                Ok(report) => ok_body_response(&report),
                Err(err) => err_response("aifina.parser.tabular_bomb_rejected", err.to_string()),
            }
        }
        WorkerRequest::SandboxSelfTest { action } => (run_sandbox_self_test(&action), Vec::new()),
    }
}

fn run_sandbox_self_test(action: &str) -> WorkerResponse {
    match action {
        "socket" => {
            // Attempting TCP connect invokes `socket(AF_INET, ...)` -> killed by SECCOMP_RET_KILL_PROCESS (SIGSYS).
            let res = std::net::TcpStream::connect("127.0.0.1:80");
            WorkerResponse {
                ok: false,
                problem_code: Some("aifina.parser.sandbox_timeout_or_killed".to_owned()),
                detail: Some(format!("socket attempt returned: {res:?}")),
                payload: serde_json::json!({}),
            }
        }
        "fork" => {
            // Attempting subprocess spawn invokes `clone`/`fork` -> killed by SECCOMP_RET_KILL_PROCESS (SIGSYS).
            let res = std::process::Command::new("/bin/true").status();
            WorkerResponse {
                ok: false,
                problem_code: Some("aifina.parser.sandbox_timeout_or_killed".to_owned()),
                detail: Some(format!("fork attempt returned: {res:?}")),
                payload: serde_json::json!({}),
            }
        }
        "oom_600mib" => {
            // Attempts to allocate 600 MiB under RLIMIT_AS=512 MiB -> fails deterministically.
            let mut chunks: Vec<Vec<u8>> = Vec::new();
            for _ in 0..600 {
                let mut v = Vec::new();
                if v.try_reserve_exact(1024 * 1024).is_err() {
                    std::process::exit(137);
                }
                v.resize(1024 * 1024, 0xAA);
                chunks.push(v);
            }
            WorkerResponse {
                ok: false,
                problem_code: Some("aifina.parser.sandbox_timeout_or_killed".to_owned()),
                detail: Some(format!("allocated {} MiB unexpectedly", chunks.len())),
                payload: serde_json::json!({}),
            }
        }
        "cpu_loop" => {
            let mut acc: u64 = 1;
            loop {
                acc = acc.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                std::hint::black_box(acc);
            }
        }
        other => WorkerResponse {
            ok: false,
            problem_code: Some("aifina.validation.invalid_payload".to_owned()),
            detail: Some(format!("unknown self-test action `{other}`")),
            payload: serde_json::json!({}),
        },
    }
}

#[cfg(test)]
mod ocr_tests {
    use super::*;
    use std::io::{Cursor, Write};
    #[test]
    fn ocr_worker_enforces_stream_and_cell_ceiling() -> Result<(), Box<dyn std::error::Error>> {
        let limits = aifina_ports::SandboxQuota::default_spreadsheet();
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, xml) in [
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Items" r:id="r1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet.xml",
                r#"<worksheet><dimension ref="A1:B250001"/><sheetData/></worksheet>"#,
            ),
        ] {
            archive.start_file(path, zip::write::SimpleFileOptions::default())?;
            archive.write_all(xml.as_bytes())?;
        }
        let bytes = archive.finish()?.into_inner();
        for (ceiling, detail) in [(5, "byte"), (limits.max_uncompressed_bytes, "500000")] {
            let request = WorkerRequest::ParseSpreadsheet {
                format: "xlsx".into(),
                max_cells: u64::MAX,
                max_uncompressed_bytes: ceiling,
                max_zip_ratio: limits.max_zip_ratio,
            };
            let (reply, _) = dispatch_worker_request(request, &bytes, Path::new("/schemas"), &[]);
            assert_eq!(
                reply.problem_code.as_deref(),
                Some("aifina.parser.tabular_bomb_rejected")
            );
            assert!(
                reply.detail.as_deref().is_some_and(|s| s.contains(detail)),
                "{:?}",
                reply.detail
            );
        }
        Ok(())
    }
}

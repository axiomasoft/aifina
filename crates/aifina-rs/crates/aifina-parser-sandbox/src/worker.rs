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
use std::path::Path;

use aifina_ports::ParsedTabularSheet;
use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, CellValue, Libxml2XsdValidator, parse_calamine_bytes,
    unpack_afmig_bytes,
};

use crate::ipc::{WorkerRequest, WorkerResponse, read_frame, write_frame};
use crate::seccomp::apply_stage2_seccomp;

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

/// Main worker entrypoint: applies `setrlimit` -> Stage-2 `seccomp-bpf` -> processes 1 `AFSB` frame.
pub fn run_worker_main(limits: WorkerRlimits) -> Result<(), String> {
    apply_worker_rlimits(limits)?;
    apply_stage2_seccomp()?;

    let mut stdin = io::stdin().lock();
    let (req, body): (WorkerRequest, Vec<u8>) =
        read_frame(&mut stdin).map_err(|e| format!("worker failed to read AFSB frame: {e}"))?;

    let resp = dispatch_worker_request(req, &body);
    let mut stdout = io::stdout().lock();
    write_frame(&mut stdout, &resp, &[])
        .map_err(|e| format!("worker failed to write AFSB response: {e}"))
}

fn dispatch_worker_request(req: WorkerRequest, body: &[u8]) -> WorkerResponse {
    match req {
        WorkerRequest::PreflightProbe => WorkerResponse {
            ok: true,
            problem_code: None,
            detail: None,
            payload: serde_json::json!({
                "ok": true,
                "sandbox": "aifina-parser-worker",
            }),
        },
        WorkerRequest::ValidateXsd { schema_id, xsd_xml } => {
            let xsd_bytes = if let Some(inline) = xsd_xml {
                inline.into_bytes()
            } else {
                let schema_path = Path::new("/schemas").join(format!("{schema_id}.xsd"));
                match std::fs::read(&schema_path) {
                    Ok(b) => b,
                    Err(e) => {
                        return WorkerResponse {
                            ok: false,
                            problem_code: Some("aifina.resource.not_found".to_owned()),
                            detail: Some(format!("schema `{schema_id}` unreadable: {e}")),
                            payload: serde_json::json!({}),
                        };
                    }
                }
            };
            match Libxml2XsdValidator::validate_with_xsd_bytes(body, &xsd_bytes, &schema_id) {
                Ok(report) => WorkerResponse {
                    ok: true,
                    problem_code: None,
                    detail: None,
                    payload: serde_json::to_value(&report)
                        .unwrap_or_else(|_| serde_json::json!({})),
                },
                Err(prob) => WorkerResponse {
                    ok: false,
                    problem_code: Some(prob.code),
                    detail: Some(prob.detail),
                    payload: serde_json::json!({}),
                },
            }
        }
        WorkerRequest::ParseSpreadsheet {
            format: _,
            max_uncompressed_bytes: _,
            max_cells,
            max_zip_ratio: _,
        } => {
            let opts = CalamineParseOptions {
                max_cells: usize::try_from(max_cells).unwrap_or(500_000),
                ..CalamineParseOptions::default()
            };
            match parse_calamine_bytes(body, &opts) {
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
                    WorkerResponse {
                        ok: true,
                        problem_code: None,
                        detail: None,
                        payload: serde_json::to_value(&sheets)
                            .unwrap_or_else(|_| serde_json::json!([])),
                    }
                }
                Err(err) => WorkerResponse {
                    ok: false,
                    problem_code: Some("aifina.parser.tabular_bomb_rejected".to_owned()),
                    detail: Some(err.to_string()),
                    payload: serde_json::json!({}),
                },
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
                Ok(report) => WorkerResponse {
                    ok: true,
                    problem_code: None,
                    detail: None,
                    payload: serde_json::to_value(&report)
                        .unwrap_or_else(|_| serde_json::json!({})),
                },
                Err(err) => WorkerResponse {
                    ok: false,
                    problem_code: Some("aifina.parser.tabular_bomb_rejected".to_owned()),
                    detail: Some(err.to_string()),
                    payload: serde_json::json!({}),
                },
            }
        }
        WorkerRequest::SandboxSelfTest { action } => run_sandbox_self_test(&action),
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

//! OS-isolated single-document parser sandbox (`1 doc = 1 fresh worker`, Material #25).
//!
//! - Linux: `bwrap` (`--as-pid-1`, `--info-fd`, `--block-fd`, `--seccomp`, `--unshare-all`,
//!   `--disable-userns`, `--unshare-net`, `--tmpfs /run`, `--cap-drop ALL`) + Stage-2 `seccompiler`
//!   + `setrlimit` (`512 MiB`, `5 s`, `RLIMIT_FSIZE=0`). 100% safe Rust!
//! - macOS: Seatbelt `(deny default)` profile (`profiles/macos_parser.sb`).
//! - Windows: `AppContainer (0 Capabilities) + STARTUPINFOEXW (4 attrs) + JobObject`
//!   (sole `#[allow(unsafe_code)]` FFI boundary in `win_appcontainer_runner.rs`).
//! - IPC: `AFSB` v1 length-prefixed binary `stdin`/`stdout` framing (zero base64).

pub mod bwrap_runner;
pub mod compat;
#[cfg(target_os = "linux")]
mod container;
pub mod ingest_guard;
pub mod ipc;
pub mod os_sandbox_runner;
pub mod plugin_proc;
pub mod registry;
pub mod seatbelt_runner;
pub mod seccomp;
pub mod tabular_batch;
pub mod win_appcontainer_runner;
pub mod worker;

use std::path::{Path, PathBuf};

use aifina_core::ProblemDetails;
use aifina_ports::{
    ParsedTabularSheet, SandboxQuota, TabularInputFormat, TabularParserPort, XsdValidationReport,
    XsdValidator,
};

pub use bwrap_runner::{
    BWRAP_MANDATORY_ARGS, MAX_STDERR_DRAIN_BYTES, SandboxRunOutcome, assert_bwrap_argv_hardened,
    resolve_parser_worker_binary,
};
pub use ipc::{
    IPC_MAGIC, IPC_VERSION, MAX_IPC_FRAME_BYTES, MAX_IPC_HEADER_BYTES, WorkerRequest,
    WorkerResponse, read_frame, write_frame,
};
pub use os_sandbox_runner::{
    OsSandboxBackend, OsSandboxPolicy, OsSandboxRunner, verify_os_sandbox_policy,
};
pub use plugin_proc::{
    ERR_SANDBOX_OS_UNSUPPORTED, IsolatedProcError, IsolatedProcSpec, PluginProcessKillAction,
    TargetOs, build_isolated_proc_bwrap_argv, kill_isolated_proc_group, plan_kill_action,
};
pub use registry::{FnWorkerHandler, WorkerDispatchRegistry, WorkerHandler};
pub use seatbelt_runner::{
    MACOS_SEATBELT_PROFILE, assert_seatbelt_profile_hardened, build_seatbelt_argv,
    filter_seatbelt_stderr,
};
pub use win_appcontainer_runner::{
    PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON,
    PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON,
    WindowsSandboxContract, build_windows_worker_cmdline,
    build_windows_worker_cmdline_with_schema_dir, windows_contract_for_quota,
};

/// High-level sandboxed parser host implementing [`XsdValidator`] and [`TabularParserPort`].
#[derive(Debug, Clone)]
pub struct SandboxedParserHost {
    #[cfg(target_os = "linux")]
    image: Option<String>,
    worker_bin: PathBuf,
    schema_dir: Option<PathBuf>,
    cgroup_leaf_base: Option<PathBuf>,
}

impl SandboxedParserHost {
    /// Creates a sandboxed parser host targeting `worker_bin` and optional read-only `schema_dir`.
    #[must_use]
    pub fn new(worker_bin: PathBuf, schema_dir: Option<PathBuf>) -> Self {
        Self {
            #[cfg(target_os = "linux")]
            image: None,
            worker_bin,
            schema_dir,
            cgroup_leaf_base: None,
        }
    }

    /// Configures an explicit Linux cgroup v2 leaf base directory (overrides `AIFINA_CGROUP_LEAF_BASE`
    /// and `/proc/self/cgroup` auto-discovery).
    #[must_use]
    pub fn with_cgroup_leaf_base(mut self, base: PathBuf) -> Self {
        self.cgroup_leaf_base = Some(base);
        self
    }

    /// Executes an arbitrary [`WorkerRequest`] + raw body in a fresh isolated OS worker.
    pub fn execute_raw(
        &self,
        quota: &SandboxQuota,
        request: &WorkerRequest,
        body: &[u8],
    ) -> Result<SandboxRunOutcome, ProblemDetails> {
        if body.len() > MAX_IPC_FRAME_BYTES {
            return Err(ProblemDetails::from_code(
                "aifina.parser.payload_too_large",
                format!(
                    "payload {} bytes exceeds 64 MiB IPC frame limit",
                    body.len()
                ),
            ));
        }

        #[cfg(target_os = "linux")]
        {
            if let Some(image) = &self.image {
                return container::run(image, self.schema_dir.as_deref(), quota, request, body)
                    .map_err(|detail| {
                        ProblemDetails::from_code("aifina.parser.sandbox_timeout_or_killed", detail)
                    });
            }
            bwrap_runner::run_linux_bwrap_worker_with_cgroup(
                &self.worker_bin,
                self.schema_dir.as_deref(),
                self.cgroup_leaf_base.as_deref(),
                quota,
                request,
                body,
            )
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.parser.sandbox_timeout_or_killed",
                    format!("Linux bwrap sandbox execution failed: {e}"),
                )
            })
        }

        #[cfg(target_os = "macos")]
        {
            let _ = &self.cgroup_leaf_base;
            seatbelt_runner::run_macos_seatbelt_worker(
                &self.worker_bin,
                self.schema_dir.as_deref(),
                quota,
                request,
                body,
            )
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.parser.sandbox_timeout_or_killed",
                    format!("macOS Seatbelt sandbox execution failed: {e}"),
                )
            })
        }

        #[cfg(windows)]
        {
            let _ = &self.cgroup_leaf_base;
            win_appcontainer_runner::run_windows_appcontainer_worker(
                &self.worker_bin,
                self.schema_dir.as_deref(),
                quota,
                request,
                body,
            )
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.parser.sandbox_timeout_or_killed",
                    format!("Windows AppContainer sandbox execution failed: {e}"),
                )
            })
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (
                quota,
                request,
                body,
                &self.worker_bin,
                &self.schema_dir,
                &self.cgroup_leaf_base,
            );
            Err(ProblemDetails::from_code(
                "aifina.parser.sandbox_timeout_or_killed",
                "unsupported OS target for isolated parser sandbox",
            ))
        }
    }

    /// Validates `xml_bytes` against inline `xsd_xml` inside a fresh isolated OS worker.
    pub fn validate_xml_inline_xsd(
        &self,
        xml_bytes: &[u8],
        schema_id: &str,
        xsd_xml: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        let quota = SandboxQuota {
            max_memory_bytes: 512 * 1024 * 1024,
            max_cpu_seconds: 5,
            max_uncompressed_bytes: 50 * 1024 * 1024,
            max_zip_ratio: 50,
            max_cells: 0,
        };
        let req = WorkerRequest::ValidateXsd {
            schema_id: schema_id.to_owned(),
            xsd_xml: Some(xsd_xml.to_owned()),
        };
        let outcome = self.execute_raw(&quota, &req, xml_bytes)?;
        let payload = extract_worker_payload(outcome)?;
        serde_json::from_value(payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.parser.sandbox_timeout_or_killed",
                format!("invalid XsdValidationReport from worker: {e}"),
            )
        })
    }

    /// Returns the configured worker binary path.
    #[must_use]
    pub fn worker_bin(&self) -> &Path {
        &self.worker_bin
    }
}

/// Turns a finished worker run into its JSON result, or the worker's problem details.
pub fn extract_worker_payload(
    outcome: SandboxRunOutcome,
) -> Result<serde_json::Value, ProblemDetails> {
    if outcome.watchdog_killed || outcome.terminating_signal.is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.parser.sandbox_timeout_or_killed",
            format!(
                "worker terminated by sandbox (signal={:?}, watchdog={})",
                outcome.terminating_signal, outcome.watchdog_killed
            ),
        ));
    }
    let Some(resp) = outcome.response else {
        return Err(ProblemDetails::from_code(
            "aifina.parser.sandbox_timeout_or_killed",
            format!(
                "worker exited ({:?}) without AFSB response: {}",
                outcome.exit_code, outcome.stderr_capped
            ),
        ));
    };
    if !resp.ok {
        let code = resp
            .problem_code
            .as_deref()
            .unwrap_or("aifina.parser.sandbox_timeout_or_killed");
        let detail = resp
            .detail
            .unwrap_or_else(|| "parser worker returned failure".to_owned());
        return Err(ProblemDetails::from_code(code, detail));
    }
    if !outcome.response_body.is_empty() {
        serde_json::from_slice(&outcome.response_body).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.parser.sandbox_timeout_or_killed",
                format!("invalid AFSB JSON body payload from worker: {e}"),
            )
        })
    } else {
        Ok(resp.payload)
    }
}

impl XsdValidator for SandboxedParserHost {
    fn validate(
        &self,
        xml_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        let quota = SandboxQuota {
            max_memory_bytes: 512 * 1024 * 1024,
            max_cpu_seconds: 5,
            max_uncompressed_bytes: 50 * 1024 * 1024,
            max_zip_ratio: 50,
            max_cells: 0,
        };
        let req = WorkerRequest::ValidateXsd {
            schema_id: schema_id.to_owned(),
            xsd_xml: None,
        };
        let outcome = self.execute_raw(&quota, &req, xml_bytes)?;
        let payload = extract_worker_payload(outcome)?;
        serde_json::from_value(payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.parser.sandbox_timeout_or_killed",
                format!("invalid XsdValidationReport from worker: {e}"),
            )
        })
    }
}

impl TabularParserPort for SandboxedParserHost {
    fn parse_sandboxed(
        &self,
        format: TabularInputFormat,
        raw_bytes: &[u8],
        quota: &SandboxQuota,
    ) -> Result<Vec<ParsedTabularSheet>, ProblemDetails> {
        let req = match format {
            TabularInputFormat::AfmigV1 => WorkerRequest::ParseAfmigFrame {
                max_uncompressed_bytes: quota.max_uncompressed_bytes,
                max_zip_ratio: quota.max_zip_ratio,
            },
            other => WorkerRequest::ParseSpreadsheet {
                format: format!("{other:?}").to_ascii_lowercase(),
                max_uncompressed_bytes: quota.max_uncompressed_bytes,
                max_cells: quota.max_cells,
                max_zip_ratio: quota.max_zip_ratio,
            },
        };
        let outcome = self.execute_raw(quota, &req, raw_bytes)?;
        let payload = extract_worker_payload(outcome)?;
        serde_json::from_value(payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.parser.sandbox_timeout_or_killed",
                format!("invalid tabular response from worker: {e}"),
            )
        })
    }
}
/// Transitional re-export of `atcp_archive` (canonical owner is now `aifina_tax_host::atcp_archive`).
pub use compat::atcp_archive;

pub mod ocr_raster;

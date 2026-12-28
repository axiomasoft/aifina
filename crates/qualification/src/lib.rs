//! Deterministic M1 core qualification from a sealed candidate checkout.
#![forbid(unsafe_code)]

mod agent_bench;
mod evidence;
mod review;
mod review_inputs;

use aifina_ci::CiError;
use aifina_core::{canonicalize_jcs_bytes, jcs_sha256_hex, scan_json_strict};
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, io::Write, path::Path, process::Command};

const TASK_ID: &str = "P8.7";
const BENCH_PATH: &str = "build/m1-qualification/agent-bench-report.jcs.json";
type Result<T> = std::result::Result<T, Error>;

/// A failed qualification gate or tool invocation.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A native CI gate, including its original exit code.
    #[error(transparent)]
    Ci(#[from] CiError),
    /// A child tool reported failure.
    #[error("{tool} failed (exit {code}): {stderr}")]
    Child {
        /// Invoked executable.
        tool: String,
        /// Child's exit code or the gate failure code for a signal.
        code: i32,
        /// Diagnostic from the child.
        stderr: String,
    },
    /// The supervisor inputs do not establish an independent approval pair (D6-4).
    #[error("double review: {0}")]
    Review(String),
    /// A filesystem or process I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Process status for this failure.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Ci(error) => error.exit_code(),
            Self::Child { code, .. } => *code,
            Self::Io(_) => 1,
            Self::Review(_) => 64,
        }
    }
}

fn invalid(message: impl ToString) -> Error {
    CiError::Gate(message.to_string()).into()
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    scan_json_strict(bytes).map_err(invalid)?;
    serde_json::from_slice(bytes).map_err(invalid)
}

fn digest(value: &impl Serialize) -> Result<String> {
    jcs_sha256_hex(value).map_err(invalid)
}

fn execute(command: &mut Command, failure: fn(String) -> CiError) -> Result<Vec<u8>> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|e| failure(format!("{tool}: {e}")))?;
    if !output.status.success() {
        return Err(Error::Child {
            tool,
            code: output
                .status
                .code()
                .unwrap_or_else(|| failure("signal".into()).exit_code()),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(output.stdout)
}

fn publish(path: &Path, report: &impl Serialize) -> Result<()> {
    let bytes = canonicalize_jcs_bytes(report).map_err(invalid)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Execute a qualification command from the candidate repository root.
pub fn run(args: Vec<String>) -> Result<()> {
    let root = std::env::current_dir()?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["agent-bench"] => publish(&root.join(BENCH_PATH), &agent_bench::run(&root)?),
        [
            "m1-qualify",
            "--candidate-sha",
            sha,
            "--emit-evidence",
            output,
        ]
        | [
            "m1-qualify",
            "--emit-evidence",
            output,
            "--candidate-sha",
            sha,
        ] => {
            let hash = evidence::qualify(&root, sha, Path::new(output))?;
            println!("evidence_digest = {hash}");
            Ok(())
        }
        ["verify-double-review", "--candidate-sha", sha, "--evidence", file]
        | ["verify-double-review", "--evidence", file, "--candidate-sha", sha] => {
            let state = std::env::var_os("AIFINA_SUPERVISOR_STATE_DIR")
                .filter(|path| !path.is_empty())
                .ok_or_else(|| Error::Review("missing AIFINA_SUPERVISOR_STATE_DIR".into()))?;
            let result = review::verify(&root, Path::new(&state), sha, Path::new(file))?;
            println!("{}", aifina_core::canonicalize_jcs_string(&result).map_err(invalid)?);
            Ok(())
        }
        _ => Err(CiError::InvalidArgs(
            "expected agent-bench | m1-qualify --candidate-sha SHA --emit-evidence FILE | verify-double-review --candidate-sha SHA --evidence FILE".into(),
        )
        .into()),
    }
}

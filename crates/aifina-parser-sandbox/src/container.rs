//! Single-use OCI worker. The worker installs Landlock before its existing second-stage BPF.
use crate::{SandboxRunOutcome, SandboxedParserHost, WorkerRequest, bwrap_runner};
use aifina_ports::SandboxQuota;
use landlock::{
    ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

impl SandboxedParserHost {
    /// Select a trusted worker image with the parser binary as its entrypoint.
    pub fn container(image: String, schema_dir: Option<PathBuf>) -> Self {
        let mut host = Self::new(PathBuf::new(), schema_dir);
        host.image = Some(image);
        host
    }
}

pub(crate) fn confine(schemas: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut rules = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V3))?
        .create()?;
    if schemas.try_exists()? {
        rules = rules.add_rule(PathBeneath::new(
            PathFd::new(schemas)?,
            AccessFs::ReadFile | AccessFs::ReadDir,
        ))?;
    }
    if rules.restrict_self()?.ruleset != RulesetStatus::FullyEnforced {
        return Err("Landlock ABI 3 required".into());
    }
    Ok(())
}

pub(crate) fn run(
    image: &str,
    schemas: Option<&Path>,
    quota: &SandboxQuota,
    request: &WorkerRequest,
    body: &[u8],
) -> Result<SandboxRunOutcome, String> {
    if image.is_empty() || image.starts_with('-') {
        return Err("invalid worker image".into());
    }
    let id = aifina_core::PrefixedUlid::generate("wrk").map_err(|e| e.to_string())?;
    let name = format!("parser-{id}");
    let memory = quota.max_memory_bytes.to_string();
    let mut command = Command::new("docker");
    command.args([
        "run",
        "--rm",
        "-i",
        "--name",
        &name,
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--user=65532:65532",
        "--pids-limit=1",
        "--memory",
        &memory,
        "--memory-swap",
        &memory,
    ]);
    if let Some(dir) = schemas {
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        let path = dir
            .to_str()
            .filter(|s| !s.contains(','))
            .ok_or("invalid schema mount")?;
        command.args([
            "--mount",
            &format!("type=bind,src={path},dst=/schemas,readonly"),
        ]);
    }
    let child = command
        .args([
            image,
            "--container",
            "--rlimit-as-bytes",
            &memory,
            "--rlimit-cpu-secs",
            &quota.max_cpu_seconds.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let result = bwrap_runner::exchange(child, None, quota, request, body);
    if result.as_ref().map_or(true, |r| r.watchdog_killed) {
        let _ = Command::new("docker").args(["rm", "-f", &name]).output();
    }
    result
}

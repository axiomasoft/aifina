//! Real filesystem, OS process, Git CLI, read-only supervisor receipts, and atomic JCS adapters.

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use aifina_core::{canonicalize_jcs_bytes, jcs_sha256_hex, scan_json_strict};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::ReleaseGateError;
use crate::ports::{
    ArtifactHasherPort, CommandOutput, CommandRunnerPort, CommandSpec, GitLineagePort,
    SupervisorReceiptsPort,
};

fn pe(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::PortFailed(m.to_string())
}
fn to_out(o: Output) -> CommandOutput {
    CommandOutput {
        exit_code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

/// Real filesystem SHA-256 hasher implementing [`ArtifactHasherPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct FsArtifactHasher;

impl ArtifactHasherPort for FsArtifactHasher {
    fn sha256_hex(&self, path: &Path) -> Result<String, ReleaseGateError> {
        let mut r = BufReader::new(File::open(path).map_err(pe)?);
        let (mut h, mut buf) = (Sha256::new(), [0u8; 16 * 1024]);
        while let n @ 1.. = r.read(&mut buf).map_err(pe)? {
            h.update(&buf[..n]);
        }
        Ok(hex::encode(h.finalize()))
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
}

/// Real OS process runner implementing [`CommandRunnerPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct OsCommandRunner;

impl CommandRunnerPort for OsCommandRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, ReleaseGateError> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).envs(&spec.env);
        if let Some(dir) = &spec.cwd {
            cmd.current_dir(dir);
        }
        Ok(to_out(cmd.output().map_err(pe)?))
    }
}

/// Read-only Git CLI adapter implementing [`GitLineagePort`].
#[derive(Debug, Clone)]
pub struct GitCliLineageAdapter(PathBuf);

impl GitCliLineageAdapter {
    /// Creates a Git lineage adapter scoped to `repo_dir`.
    #[must_use]
    pub fn new(repo_dir: impl Into<PathBuf>) -> Self {
        Self(repo_dir.into())
    }
    fn git(&self, args: &[&str]) -> Result<CommandOutput, ReleaseGateError> {
        let o = Command::new("git")
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .output()
            .map_err(pe)?;
        Ok(to_out(o))
    }
}

impl GitLineagePort for GitCliLineageAdapter {
    fn is_ancestor(&self, anc: &str, desc: &str) -> Result<bool, ReleaseGateError> {
        match self
            .git(&["merge-base", "--is-ancestor", anc, desc])?
            .exit_code
        {
            0 => Ok(true),
            1 | 128 => Ok(false),
            code => Err(pe(format!("git merge-base exited {code}"))),
        }
    }
    fn head_sha(&self) -> Result<String, ReleaseGateError> {
        let o = self.git(&["rev-parse", "HEAD"])?;
        if o.exit_code != 0 {
            return Err(pe("git rev-parse HEAD failed"));
        }
        Ok(o.stdout.trim().to_ascii_lowercase())
    }
}

/// Strictly read-only adapter for `--supervisor-receipts-ro=<path>` (`0` writes by design).
#[derive(Debug, Clone)]
pub struct FsSupervisorReceiptsReader(PathBuf);

impl FsSupervisorReceiptsReader {
    /// Creates a strictly read-only reader over `receipts_ro_dir`.
    #[must_use]
    pub fn new(receipts_ro_dir: impl Into<PathBuf>) -> Self {
        Self(receipts_ro_dir.into())
    }
}

impl SupervisorReceiptsPort for FsSupervisorReceiptsReader {
    fn read_candidate_manifest_raw(&self) -> Result<Vec<u8>, ReleaseGateError> {
        let raw = fs::read(self.0.join("candidate-manifest.json")).map_err(pe)?;
        scan_json_strict(&raw).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
        Ok(raw)
    }
    fn read_review_attempts_jsonl(&self) -> Result<String, ReleaseGateError> {
        let p = self.0.join("reviews/review-attempts.jsonl");
        String::from_utf8(fs::read(p).map_err(pe)?).map_err(pe)
    }
    fn receipts_root_display(&self) -> String {
        self.0.display().to_string()
    }
}

/// Atomically publishes a canonical RFC 8785 JCS JSON document via `NamedTempFile` + `persist`.
pub fn publish_jcs_atomic<T: Serialize>(
    dest: &Path,
    value: &T,
) -> Result<String, ReleaseGateError> {
    let bytes =
        canonicalize_jcs_bytes(value).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let digest = jcs_sha256_hex(value).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(pe)?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(pe)?;
    tmp.write_all(&bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(pe)?;
    tmp.persist(dest).map_err(pe)?;
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EXIT_ANCESTOR_BROKEN;
    use crate::application::{
        ancestor_and_double_review_verifier as drv, oci_reproducible_builder::sha256_bytes_hex,
    };
    use crate::domain::ReleaseStage;
    use std::collections::BTreeMap;

    fn git_ok(dir: &Path, line: &str) -> Result<String, ReleaseGateError> {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(line.split_whitespace())
            .output()
            .map_err(pe)?;
        if !o.status.success() {
            return Err(pe(String::from_utf8_lossy(&o.stderr)));
        }
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
    }
    fn snap(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, ReleaseGateError> {
        let mut out = BTreeMap::new();
        for e in fs::read_dir(dir).map_err(pe)? {
            let p = e.map_err(pe)?.path();
            if p.is_dir() {
                out.extend(snap(&p)?);
            } else {
                out.insert(p.clone(), fs::read(&p).map_err(pe)?);
            }
        }
        Ok(out)
    }
    #[test]
    fn git_ancestor_ro_supervisor_state_and_atomic_jcs_publish() -> Result<(), ReleaseGateError> {
        let (repo, td) = (
            tempfile::tempdir().map_err(pe)?,
            tempfile::tempdir().map_err(pe)?,
        );
        for c in [
            "init -q",
            "config user.name GA",
            "config user.email ga@x.invalid",
        ] {
            git_ok(repo.path(), c)?;
        }
        let mut phases = Vec::with_capacity(13);
        for phase in 0..13u8 {
            fs::write(repo.path().join("p"), format!("{phase}")).map_err(pe)?;
            git_ok(repo.path(), "add p")?;
            git_ok(repo.path(), "commit -q -m c")?;
            phases.push(drv::PhaseCheckpoint {
                phase,
                commit_sha: git_ok(repo.path(), "rev-parse HEAD")?,
            });
        }
        let git = GitCliLineageAdapter::new(repo.path());
        let head = git.head_sha()?;
        let mut lin = drv::LineageManifest {
            candidate_sha: head.clone(),
            phases,
            external_repo_pins: BTreeMap::new(),
        };
        assert_eq!(
            drv::verify_linear_ancestor_lineage(&lin, ReleaseStage::Postmerge, &git)?,
            13
        );
        fs::write(repo.path().join("p"), "x").map_err(pe)?;
        git_ok(repo.path(), "commit -q -am amend --amend")?;
        lin.candidate_sha = git.head_sha()?;
        let err = drv::verify_linear_ancestor_lineage(&lin, ReleaseStage::Premerge, &git);
        assert!(matches!(err, Err(ref e) if e.exit_code() == EXIT_ANCESTOR_BROKEN));

        let out_p = td.path().join("out/m.jcs.json");
        let dig = publish_jcs_atomic(&out_p, &serde_json::json!({"b":2,"a":1}))?;
        let out_b = fs::read(&out_p).map_err(pe)?;
        assert_eq!(
            (out_b.as_slice(), sha256_bytes_hex(&out_b)),
            (&br#"{"a":1,"b":2}"#[..], dig.clone())
        );

        let st = td.path().join("ro");
        fs::create_dir_all(st.join("reviews")).map_err(pe)?;
        publish_jcs_atomic(
            &st.join("candidate-manifest.json"),
            &drv::CandidateReviewManifest::p12_6(&head, &dig, &["neon"]),
        )?;
        let mut jl = String::new();
        for m in [drv::REVIEWER_ASTRA, drv::REVIEWER_CARBON] {
            jl.push_str(
                &aifina_core::canonicalize_jcs_string(&drv::ReviewReceipt::approved_p12_6(
                    m, &head, &dig,
                ))
                .map_err(pe)?,
            );
            jl.push('\n');
        }
        fs::write(st.join("reviews/review-attempts.jsonl"), jl).map_err(pe)?;
        let before = snap(&st)?;
        let rev = drv::verify_p12_6_double_review_from_port(
            &FsSupervisorReceiptsReader::new(&st),
            &head,
            &dig,
        )?;
        assert_eq!((rev.len(), snap(&st)?), (2, before));
        Ok(())
    }
}

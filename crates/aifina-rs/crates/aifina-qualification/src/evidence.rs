//! Gather the mandatory FAST_CORE observations before publishing either report.
use super::{
    BENCH_PATH, Result, TASK_ID, agent_bench, digest, execute, invalid, parse_json, publish,
};
use aifina_ci::{
    ALL_CANONICAL_RULES, CanaryManifest, CiError, corpus_and_writeset::verify_corpus_lock,
    jcs_gate::verify_440_rfc8785_vectors,
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const LOCK: &str = "tools/statutory_harness/vectors.lock.json";
const CANARY_MANIFEST: &str = "tools/ci_canary_fixtures/expected_canary_hits.json";

#[derive(Serialize)]
struct Canary {
    verified_hits: usize,
    hits_by_rule: BTreeMap<String, usize>,
}

#[derive(Serialize)]
struct Count {
    verified: usize,
    required: usize,
}

#[derive(Serialize)]
struct Gates {
    canary: Canary,
    corpus_lock: Count,
    jcs_vectors: Count,
    agent_bench: &'static str,
}

#[derive(Serialize)]
struct Evidence<'a> {
    schema_version: u32,
    task_id: &'static str,
    candidate_sha: &'a str,
    profile: &'static str,
    qualification_scope: &'static str,
    gates: Gates,
    corpus_lock_digest: String,
    agent_bench_digest: String,
}

fn canary(root: &Path) -> Result<Canary> {
    let bad = |detail| CiError::Canary(format!("{CANARY_MANIFEST}: {detail}"));
    let bytes = fs::read(root.join(CANARY_MANIFEST)).map_err(|e| bad(e.to_string()))?;
    let manifest: CanaryManifest = parse_json(&bytes).map_err(|e| bad(e.to_string()))?;
    // Pin both inputs to the candidate even if the CI binary has a different build root.
    let output = execute(
        Command::new("aifina-ci")
            .arg("canary")
            .arg("--fixtures-dir")
            .arg(root.join("tools/ci_canary_fixtures"))
            .arg("--expect-file")
            .arg(root.join(CANARY_MANIFEST))
            .current_dir(root)
            .env("AIFINA_REPO_DIR", root),
        CiError::Canary,
    )?;
    canary_result(manifest, &output)
}

fn canary_result(manifest: CanaryManifest, output: &[u8]) -> Result<Canary> {
    let verified_hits = std::str::from_utf8(output)
        .ok()
        .and_then(|line| line.strip_prefix("aifina-ci canary-gate: PASS ("))
        .and_then(|line| line.split_once(" exact canary hits verified in "))
        .and_then(|(count, _)| count.parse::<usize>().ok())
        .ok_or_else(|| CiError::Canary("missing verified canary count".into()))?;
    if manifest.schema_version != 1 || verified_hits != manifest.hits.len() {
        return Err(CiError::Canary("canary manifest and verified count disagree".into()).into());
    }
    let mut hits_by_rule = BTreeMap::new();
    for hit in manifest.hits {
        *hits_by_rule.entry(hit.rule_code).or_default() += 1;
    }
    if !ALL_CANONICAL_RULES
        .iter()
        .all(|rule| hits_by_rule.contains_key(*rule))
    {
        return Err(CiError::Canary("missing mandatory canary rule".into()).into());
    }
    Ok(Canary {
        verified_hits,
        hits_by_rule,
    })
}

fn corpus(root: &Path) -> Result<(Count, String)> {
    verify_corpus_lock(root, Path::new(LOCK))?;
    let bytes = fs::read(root.join(LOCK)).map_err(|e| CiError::Corpus(e.to_string()))?;
    let lock: Value = parse_json(&bytes).map_err(|e| CiError::Corpus(e.to_string()))?;
    let vectors = lock["vectors"]
        .as_object()
        .ok_or_else(|| CiError::Corpus("missing locked vectors".into()))?;
    let count = Count {
        verified: vectors.len(),
        required: 324,
    };
    if count.verified != count.required {
        return Err(
            CiError::Corpus(format!("expected 324 vectors, found {}", count.verified)).into(),
        );
    }
    Ok((count, digest(&lock)?))
}

fn candidate(root: &Path, sha: &str) -> Result<()> {
    if sha.len() != 40
        || !sha
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
    {
        return Err(
            CiError::InvalidArgs("expected full lowercase candidate commit SHA".into()).into(),
        );
    }
    // A sealed source export has no .git. Its SHA is supplied by the supervisor.
    if root.join(".git").exists() {
        let head = execute(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(root),
            CiError::Gate,
        )?;
        if head.strip_suffix(b"\n") != Some(sha.as_bytes()) {
            return Err(invalid("candidate SHA differs from checkout HEAD"));
        }
    }
    Ok(())
}

pub(crate) fn qualify(root: &Path, sha: &str, output: &Path) -> Result<String> {
    candidate(root, sha)?;
    let canary = canary(root)?;
    let (corpus_lock, corpus_lock_digest) = corpus(root)?;
    let jcs_vectors = Count {
        verified: verify_440_rfc8785_vectors()?,
        required: 440,
    };
    if jcs_vectors.verified != jcs_vectors.required {
        return Err(CiError::Jcs(format!(
            "expected 440 vectors, verified {}",
            jcs_vectors.verified
        ))
        .into());
    }
    let bench = agent_bench::run(root)?;
    let report = Evidence {
        schema_version: 1,
        task_id: TASK_ID,
        candidate_sha: sha,
        profile: "m1-core",
        qualification_scope: "FAST_CORE",
        gates: Gates {
            canary,
            corpus_lock,
            jcs_vectors,
            agent_bench: "passed",
        },
        corpus_lock_digest,
        agent_bench_digest: digest(&bench)?,
    };
    let hash = digest(&report)?;
    let bench_path = root.join(BENCH_PATH);
    if output.file_name() == bench_path.file_name() {
        // Resolve directory aliases before replacing either destination.
        let parent = |p: &Path| -> std::io::Result<std::path::PathBuf> {
            let dir = p
                .parent()
                .filter(|v| !v.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(dir)?;
            dir.canonicalize()
        };
        if parent(output)? == parent(&bench_path)? {
            return Err(invalid(
                "evidence and AgentBench require distinct output paths",
            ));
        }
    }
    publish(&bench_path, &bench)?;
    publish(output, &report)?;
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;

    #[test]
    fn canary_requires_current_count_and_every_canonical_rule() -> Result<()> {
        let source =
            include_bytes!("../../../../../tools/ci_canary_fixtures/expected_canary_hits.json");
        let manifest: CanaryManifest = parse_json(source)?;
        let line = format!(
            "aifina-ci canary-gate: PASS ({} exact canary hits verified in 1 ms)",
            manifest.hits.len()
        );
        let result = canary_result(manifest.clone(), line.as_bytes())?;
        assert_eq!(result.hits_by_rule["L17"], 1);
        for stdout in [
            b"".as_slice(),
            b"aifina-ci canary-gate: PASS (0 exact canary hits verified in 1 ms)",
        ] {
            assert!(
                matches!(canary_result(manifest.clone(), stdout), Err(e) if e.exit_code() == 11)
            );
        }
        let mut missing = manifest;
        missing.hits.retain(|hit| hit.rule_code != "L17");
        let line = format!(
            "aifina-ci canary-gate: PASS ({} exact canary hits verified in 1 ms)",
            missing.hits.len()
        );
        assert!(matches!(canary_result(missing, line.as_bytes()), Err(e) if e.exit_code() == 11));
        Ok(())
    }

    #[test]
    fn missing_lock_and_invalid_candidate_fail_closed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(matches!(corpus(dir.path()), Err(e) if e.exit_code() == 42));
        for sha in ["", "HEAD", "123", &"G".repeat(40)] {
            assert!(matches!(candidate(dir.path(), sha), Err(e) if e.exit_code() == 2));
        }
        Ok(())
    }

    #[test]
    fn publication_is_canonical_and_binds_the_candidate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("evidence.json");
        let mut report = Evidence {
            schema_version: 1,
            task_id: TASK_ID,
            candidate_sha: &"a".repeat(40),
            profile: "m1-core",
            qualification_scope: "FAST_CORE",
            gates: Gates {
                canary: Canary {
                    verified_hits: 17,
                    hits_by_rule: ALL_CANONICAL_RULES.map(|r| (r.into(), 1)).into(),
                },
                corpus_lock: Count {
                    verified: 324,
                    required: 324,
                },
                jcs_vectors: Count {
                    verified: 440,
                    required: 440,
                },
                agent_bench: "passed",
            },
            corpus_lock_digest: "0".repeat(64),
            agent_bench_digest: "1".repeat(64),
        };
        publish(&path, &report)?;
        let first = fs::read(&path)?;
        let read: Value = parse_json(&first)?;
        assert_eq!(first, canonicalize_jcs_bytes(&read).map_err(invalid)?);
        publish(&path, &report)?;
        assert_eq!(first, fs::read(&path)?);
        assert_eq!(digest(&read)?, digest(&report)?);
        let other = "b".repeat(40);
        report.candidate_sha = &other;
        assert_ne!(digest(&read)?, digest(&report)?);
        Ok(())
    }
}

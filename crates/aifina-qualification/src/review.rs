//! Validate the emitted v1 evidence before applying the independent signer policy.
use super::{BENCH_PATH, Error, Result, TASK_ID, digest, invalid, parse_json, review_inputs};
use aifina_ci::{ALL_CANONICAL_RULES, CanaryManifest};
use aifina_core::canonicalize_jcs_bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

const CANARY_MANIFEST: &str = "tools/ci_canary_fixtures/expected_canary_hits.json";
const CORPUS_LOCK: &str = "tools/statutory_harness/vectors.lock.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema_version: u32,
    task_id: String,
    candidate_sha: String,
    profile: String,
    qualification_scope: String,
    gates: Gates,
    corpus_lock_digest: String,
    agent_bench_digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Gates {
    canary: Canary,
    corpus_lock: Count,
    jcs_vectors: Count,
    agent_bench: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Canary {
    verified_hits: usize,
    hits_by_rule: BTreeMap<String, usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Count {
    verified: usize,
    required: usize,
}

impl Count {
    fn complete(&self, expected: usize) -> bool {
        self.verified == expected && self.required == expected
    }
}

#[derive(Serialize)]
pub(super) struct Verified {
    candidate_sha: String,
    evidence_digest: String,
    qualification_scope: String,
}

fn validate_evidence(root: &Path, sha: &str, bytes: &[u8]) -> Result<Verified> {
    let report: Evidence = parse_json(bytes)?;
    if canonicalize_jcs_bytes(&report).map_err(invalid)? != bytes {
        return Err(invalid("expected canonical JCS evidence"));
    }
    if report.schema_version != 1
        || report.task_id != TASK_ID
        || report.profile != "m1-core"
        || report.qualification_scope != "FAST_CORE"
        || report.candidate_sha != sha
        || !review_inputs::lower_hex(sha, 40)
    {
        return Err(invalid(
            "invalid v1 FAST_CORE evidence header or candidate SHA",
        ));
    }

    let gates = &report.gates;
    let manifest: CanaryManifest = parse_json(&fs::read(root.join(CANARY_MANIFEST))?)?;
    let expected_hits = manifest.hits.len();
    let mut by_rule = BTreeMap::new();
    for hit in manifest.hits {
        *by_rule.entry(hit.rule_code).or_default() += 1;
    }
    if manifest.schema_version != 1
        || gates.canary.verified_hits != expected_hits
        || gates.canary.hits_by_rule != by_rule
        || !ALL_CANONICAL_RULES
            .iter()
            .all(|rule| by_rule.contains_key(*rule))
    {
        return Err(invalid(
            "canary results differ from the mandatory rule coverage or manifest counts",
        ));
    }
    if !gates.corpus_lock.complete(324)
        || !gates.jcs_vectors.complete(440)
        || gates.agent_bench != "passed"
    {
        return Err(invalid("incomplete corpus, JCS or AgentBench result"));
    }
    for (path, expected) in [
        (CORPUS_LOCK, &report.corpus_lock_digest),
        (BENCH_PATH, &report.agent_bench_digest),
    ] {
        let source: Value = parse_json(&fs::read(root.join(path))?)?;
        if &digest(&source)? != expected {
            return Err(invalid(format!("evidence digest differs from {path}")));
        }
    }
    Ok(Verified {
        evidence_digest: digest(&report)?,
        candidate_sha: report.candidate_sha,
        qualification_scope: report.qualification_scope,
    })
}

fn approve(attempt: &review_inputs::Attempt, hash: &str) -> Result<()> {
    if attempt.author_history.is_empty() {
        return Err(Error::Review("empty author history".into()));
    }
    for family in &attempt.author_history {
        if family.is_empty() || !family.bytes().all(|c| c.is_ascii_alphabetic()) {
            return Err(Error::Review(
                "expected family names in author history".into(),
            ));
        }
        if family.eq_ignore_ascii_case("astra") || family.eq_ignore_ascii_case("carbon") {
            return Err(Error::Review(format!(
                "reviewer family {family} in author history"
            )));
        }
    }

    let [first, second] = attempt.receipts.as_slice() else {
        return Err(Error::Review(
            "expected exactly two current receipts".into(),
        ));
    };
    let signer = |r: &review_inputs::Receipt| {
        if r.evidence_digest != hash
            || !r.authenticated
            || !r.read_only
            || r.status != "APPROVED"
            || r.blocker_count != 0
            || r.major_count != 0
        {
            return Err(Error::Review(
                "current receipt fails the approval policy".into(),
            ));
        }
        // The authenticated selector binds provider, family and effort together.
        let provider = match r.reviewer_model.as_str() {
            "codex/gpt-6.2-astra (xhigh)" => "codex",
            "agy/gemini-4-carbon-medium" | "agy/gemini-4-carbon-medium (:ro)" => "agy",
            _ => return Err(Error::Review("unexpected reviewer selector".into())),
        };
        if r.provider.as_deref().is_some_and(|p| p != provider) {
            return Err(Error::Review(
                "reviewer provider and selector disagree".into(),
            ));
        }
        Ok(provider)
    };
    if signer(first)? == signer(second)? {
        return Err(Error::Review("duplicate reviewer provider".into()));
    }
    Ok(())
}

pub(super) fn verify(root: &Path, state: &Path, sha: &str, file: &Path) -> Result<Verified> {
    let verified = validate_evidence(root, sha, &fs::read(file)?)?;
    let current = review_inputs::load(state, sha, &verified.evidence_digest)?;
    approve(&current, &verified.evidence_digest)?;
    Ok(verified)
}

//! Read-only adapter for supervisor-authenticated state. The sealed manifest
//! identifies an attempt by (task_id, candidate_sha, round_no). Author history
//! contains family names, across all authors and fixes for the task.

use super::{Error, Result, TASK_ID, parse_json};
use serde::Deserialize;
use std::{
    fs,
    io::{BufRead, BufReader},
    num::NonZeroU32,
    path::Path,
};

#[derive(Deserialize)]
struct Manifest {
    task_id: String,
    candidate_sha: String,
    round_no: NonZeroU32,
    author_history: Vec<String>,
    evidence_digest: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Receipt {
    task_id: String,
    candidate_sha: String,
    round_no: NonZeroU32,
    pub(super) evidence_digest: String,
    /// Provider-qualified selector including the reviewer's effort.
    pub(super) reviewer_model: String,
    #[serde(alias = "reviewer_provider")]
    pub(super) provider: Option<String>,
    pub(super) status: String,
    pub(super) authenticated: bool,
    pub(super) read_only: bool,
    pub(super) blocker_count: u32,
    pub(super) major_count: u32,
}

pub(super) struct Attempt {
    pub(super) author_history: Vec<String>,
    pub(super) receipts: Vec<Receipt>,
}

pub(super) fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) fn load(state: &Path, sha: &str, hash: &str) -> Result<Attempt> {
    let bad_manifest = |e: String| Error::Review(format!("candidate-manifest.json: {e}"));
    let bytes =
        fs::read(state.join("candidate-manifest.json")).map_err(|e| bad_manifest(e.to_string()))?;
    let manifest: Manifest = parse_json(&bytes).map_err(|e| bad_manifest(e.to_string()))?;
    if manifest.task_id != TASK_ID
        || manifest.candidate_sha != sha
        || manifest
            .evidence_digest
            .as_deref()
            .is_some_and(|sealed| sealed != hash)
    {
        return Err(bad_manifest("candidate or evidence binding differs".into()));
    }
    let file = fs::File::open(state.join("reviews/review-attempts.jsonl"))
        .map_err(|e| Error::Review(format!("review-attempts.jsonl: {e}")))?;
    let mut receipts = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let bad_row =
            |e: String| Error::Review(format!("review-attempts.jsonl line {}: {e}", index + 1));
        let line = line.map_err(|e| bad_row(e.to_string()))?;
        let receipt: Receipt = parse_json(line.as_bytes()).map_err(|e| bad_row(e.to_string()))?;
        if receipt.task_id.is_empty()
            || !lower_hex(&receipt.candidate_sha, 40)
            || !lower_hex(&receipt.evidence_digest, 64)
        {
            return Err(bad_row(
                "invalid task, candidate SHA or evidence digest".into(),
            ));
        }
        if receipt.task_id != TASK_ID
            || receipt.candidate_sha != sha
            || receipt.round_no < manifest.round_no
        {
            continue;
        }
        if receipt.round_no > manifest.round_no {
            return Err(bad_row("round is newer than sealed manifest".into()));
        }
        receipts.push(receipt);
    }
    Ok(Attempt {
        author_history: manifest.author_history,
        receipts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BENCH_PATH, digest, publish, review::verify};
    use aifina_core::canonicalize_jcs_bytes;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, path::PathBuf};
    use tempfile::TempDir;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const MANIFEST: &str = "candidate-manifest.json";
    const JOURNAL: &str = "reviews/review-attempts.jsonl";
    const FILE: &str = "build/m1-qualification/evidence-report.jcs.json";

    struct Fixture {
        root: TempDir,
        state: TempDir,
        report: Value,
        manifest: Value,
        receipts: [Value; 2],
    }

    fn snapshot(dir: &Path) -> Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                files.insert(path.clone(), None);
                files.extend(snapshot(&path)?);
            } else {
                files.insert(path.clone(), Some(fs::read(path)?));
            }
        }
        Ok(files)
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let root = tempfile::tempdir()?;
            let state = tempfile::tempdir()?;
            fs::create_dir(state.path().join("reviews"))?;
            let lock = json!({"vectors":{}});
            let bench = json!({"attempt_count":1});
            publish(
                &root
                    .path()
                    .join("tools/statutory_harness/vectors.lock.json"),
                &lock,
            )?;
            publish(&root.path().join(BENCH_PATH), &bench)?;
            let mut rules = BTreeMap::new();
            let hits: Vec<_> = aifina_ci::ALL_CANONICAL_RULES
                .into_iter()
                .chain(["T13"])
                .map(|rule| {
                    rules.insert(rule, 1);
                    json!({"relative_file":"fixture.rs","line":2,"rule_code":rule})
                })
                .collect();
            publish(
                &root
                    .path()
                    .join("tools/ci_canary_fixtures/expected_canary_hits.json"),
                &json!({"schema_version":1,"hits":hits}),
            )?;
            let report = json!({
                "schema_version":1, "task_id":TASK_ID, "candidate_sha":SHA,
                "profile":"m1-core","qualification_scope":"FAST_CORE",
                "corpus_lock_digest":digest(&lock)?, "agent_bench_digest":digest(&bench)?,
                "gates":{"corpus_lock":{"required":324,"verified":324},"agent_bench":"passed",
                    "jcs_vectors":{"required":440,"verified":440},"canary":{"verified_hits":18,"hits_by_rule":rules}}
            });
            publish(&root.path().join(FILE), &report)?;
            let manifest = json!({"task_id":TASK_ID,"candidate_sha":SHA,"round_no":2,"author_history":["neon","hydrogen"]});
            let hash = digest(&report)?;
            let receipts = ["codex/gpt-6.2-astra (xhigh)", "agy/gemini-4-carbon-medium (:ro)"].map(|model| json!({
                "task_id":TASK_ID, "candidate_sha":SHA, "round_no":2, "evidence_digest":hash, "status":"APPROVED",
                "reviewer_model":model, "authenticated":true, "read_only":true, "blocker_count":0, "major_count":0
            }));
            let fixture = Self {
                root,
                state,
                report,
                manifest,
                receipts,
            };
            publish(&fixture.state.path().join(MANIFEST), &fixture.manifest)?;
            fixture.journal(&fixture.receipts)?;
            Ok(fixture)
        }

        fn journal(&self, receipts: &[Value]) -> Result<()> {
            let mut bytes = Vec::new();
            for receipt in receipts {
                bytes.extend(canonicalize_jcs_bytes(receipt).map_err(crate::invalid)?);
                bytes.push(b'\n');
            }
            fs::write(self.state.path().join(JOURNAL), bytes)?;
            Ok(())
        }

        fn check(&self) -> Result<crate::review::Verified> {
            let before = snapshot(self.state.path())?;
            let result = verify(
                self.root.path(),
                self.state.path(),
                SHA,
                &self.root.path().join(FILE),
            );
            assert_eq!(snapshot(self.state.path())?, before);
            result
        }

        fn denied(&self) {
            assert!(matches!(self.check(), Err(e) if e.exit_code() == 64));
        }
    }

    #[test]
    fn current_approvals_bind_sha_digest_scope_and_round() -> Result<()> {
        let f = Fixture::new()?;
        let [astra, carbon] = f.receipts.clone();
        let mut older = carbon.clone();
        older["candidate_sha"] = json!("a".repeat(40));
        older["status"] = json!("CHANGES_REQUESTED");
        let mut prior = astra.clone();
        prior["round_no"] = json!(1);
        f.journal(&[older.clone(), carbon.clone(), prior.clone(), astra.clone()])?;
        assert_eq!(
            serde_json::to_value(f.check()?).map_err(crate::invalid)?,
            json!({
                "candidate_sha": SHA, "evidence_digest":digest(&f.report)?, "qualification_scope":"FAST_CORE"
            })
        );
        for rows in [
            vec![],
            vec![astra.clone()],
            vec![carbon.clone(), carbon.clone()],
            vec![astra.clone(), older],
            vec![prior, carbon.clone()],
            vec![astra.clone(), carbon.clone(), astra.clone()],
        ] {
            f.journal(&rows)?;
            f.denied();
        }
        let mut contrary = astra.clone();
        contrary["status"] = json!("CHANGES_REQUESTED");
        f.journal(&[astra, carbon, contrary])?;
        f.denied();
        Ok(())
    }

    #[test]
    fn each_signer_must_satisfy_every_approval_condition() -> Result<()> {
        let f = Fixture::new()?;
        for (field, value) in [
            ("task_id", json!("P8.6")),
            ("candidate_sha", json!("b".repeat(40))),
            ("evidence_digest", json!("0".repeat(64))),
            ("status", json!("CONDITIONAL_PASS_MECHANICAL")),
            ("blocker_count", json!(1)),
            ("major_count", json!(1)),
            ("authenticated", json!(false)),
            ("read_only", json!(false)),
            ("reviewer_model", json!("codex/gpt-6.2-astra (medium)")),
            ("reviewer_model", json!("codex/gemini-4-carbon-medium")),
            ("provider", json!("codex")),
            ("round_no", json!(3)),
        ] {
            let mut rows = f.receipts.clone();
            rows[1][field] = value;
            f.journal(&rows)?;
            f.denied();
        }
        Ok(())
    }

    #[test]
    fn sealed_manifest_and_entire_author_history_are_required() -> Result<()> {
        let f = Fixture::new()?;
        let path = f.state.path().join(MANIFEST);
        for (field, value) in [
            ("author_history", json!([])),
            ("author_history", json!(["astra", "neon"])),
            ("author_history", json!(["hydrogen", "Carbon", "neon"])),
            ("author_history", json!([""])),
            ("task_id", json!("P8.6")),
            ("candidate_sha", json!("a".repeat(40))),
            ("round_no", json!(0)),
            ("evidence_digest", json!("f".repeat(64))),
        ] {
            let mut manifest = f.manifest.clone();
            manifest[field] = value;
            publish(&path, &manifest)?;
            f.denied();
        }
        let mut manifest = f.manifest.clone();
        manifest
            .as_object_mut()
            .ok_or_else(|| crate::invalid("expected manifest object"))?
            .remove("author_history");
        publish(&path, &manifest)?;
        f.denied();
        fs::remove_file(path)?;
        f.denied();
        Ok(())
    }

    #[test]
    fn malformed_supervisor_records_fail_closed() -> Result<()> {
        let f = Fixture::new()?;
        let journal = f.state.path().join(JOURNAL);
        for suffix in [
            b"\n".as_slice(),
            br#"{"task_id":"P8.7","task_id":"P8.6"}"#,
            b"{",
            b"\xff",
        ] {
            f.journal(&f.receipts)?;
            let mut bytes = fs::read(&journal)?;
            bytes.extend(suffix);
            fs::write(&journal, bytes)?;
            f.denied();
        }
        fs::remove_file(journal)?;
        f.denied();
        Ok(())
    }

    #[test]
    fn canonical_evidence_requires_the_complete_v1_results_and_source_digests() -> Result<()> {
        let f = Fixture::new()?;
        let path = f.root.path().join(FILE);
        let canonical = fs::read(&path)?;
        for invalid in [
            [canonical.as_slice(), b"\n"].concat(),
            br#"{"a":1,"a":2}"#.to_vec(),
        ] {
            fs::write(&path, invalid)?;
            assert!(f.check().is_err());
        }
        for (pointer, value) in [
            ("/profile", json!("full")),
            ("/schema_version", json!(2)),
            ("/task_id", json!("P8.6")),
            ("/candidate_sha", json!("a".repeat(40))),
            ("/qualification_scope", json!("M1")),
            ("/gates/canary/verified_hits", json!(17)),
            ("/gates/canary/hits_by_rule/L17", json!(0)),
            ("/gates/corpus_lock/verified", json!(323)),
            ("/gates/corpus_lock/required", json!(323)),
            ("/gates/jcs_vectors/verified", json!(439)),
            ("/gates/jcs_vectors/required", json!(439)),
            ("/gates/agent_bench", json!("failed")),
            ("/corpus_lock_digest", json!("b".repeat(64))),
            ("/agent_bench_digest", json!("c".repeat(64))),
        ] {
            let mut report = f.report.clone();
            *report
                .pointer_mut(pointer)
                .ok_or_else(|| crate::invalid(pointer))? = value;
            publish(&path, &report)?;
            // Even two approvals over the altered bytes cannot qualify invalid evidence.
            let mut rows = f.receipts.clone();
            for row in &mut rows {
                row["evidence_digest"] = json!(digest(&report)?);
            }
            f.journal(&rows)?;
            assert!(f.check().is_err(), "{pointer}");
        }
        Ok(())
    }
}

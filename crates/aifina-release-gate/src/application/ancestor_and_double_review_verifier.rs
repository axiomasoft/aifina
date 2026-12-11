//! 13-phase linear Git ancestor lineage verifier (`EXIT 62`) and strict `P12.6`
//! `Mandatory Double Review` verifier (`EXIT 64`, `HARD STOP D6-4`).

use std::collections::BTreeMap;

use aifina_core::scan_json_strict;
use serde::{Deserialize, Serialize};

use crate::ReleaseGateError;
use crate::application::slsa_provenance_attester::is_lower_hex;
use crate::domain::{ReleaseStage, is_valid_git_sha40};
use crate::ports::{GitLineagePort, SupervisorReceiptsPort};

/// Canonical task identifier enforced by the GA double-review gate.
pub const P12_6_TASK_ID: &str = "P12.6";
/// Exact count of sequential program phases (`Phase 00..=Phase 12`).
pub const REQUIRED_PHASE_COUNT: usize = 13;
/// Required primary independent reviewer selector.
pub const REVIEWER_ASTRA: &str = "codex/gpt-6.2-astra (xhigh)";
/// Required secondary independent read-only reviewer selector.
pub const REVIEWER_CARBON: &str = "agy/gemini-4-carbon-medium (:ro)";

/// Closing Git commit checkpoint for one program phase (`0..=12`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseCheckpoint {
    /// Phase index (`0..=12`).
    pub phase: u8,
    /// Lowercase 40-hex Git commit SHA closing this phase.
    pub commit_sha: String,
}

/// Complete 13-phase Git lineage manifest verified against `candidate_sha`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineageManifest {
    /// Lowercase 40-hex candidate commit SHA being qualified.
    pub candidate_sha: String,
    /// Closing commits for all 13 phases (`0..=12`).
    pub phases: Vec<PhaseCheckpoint>,
    /// Optional product-agnostic external repository pins (`repo_alias -> commit_sha`).
    #[serde(default)]
    pub external_repo_pins: BTreeMap<String, String>,
}

/// Sealed read-only `candidate-manifest.json` snapshot emitted by the supervisor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateReviewManifest {
    /// Task identifier (`"P12.6"`).
    pub task_id: String,
    /// Lowercase 40-hex candidate commit SHA.
    pub candidate_sha: String,
    /// Active review round (`1` or `2`; `>= 3` forbidden).
    pub round_no: u8,
    /// All model families/identities that authored or edited the task branch.
    pub author_history: Vec<String>,
    /// Optional sealed SHA-256 hex digest of `ga-evidence-manifest.jcs.json`.
    pub evidence_digest: Option<String>,
}

impl CandidateReviewManifest {
    /// Constructs a round-1 `P12.6` candidate manifest with sealed `evidence_digest`.
    #[must_use]
    pub fn p12_6(sha: &str, digest: &str, authors: &[&str]) -> Self {
        Self {
            task_id: P12_6_TASK_ID.into(),
            candidate_sha: sha.into(),
            round_no: 1,
            author_history: authors.iter().map(|s| (*s).to_owned()).collect(),
            evidence_digest: Some(digest.into()),
        }
    }
}

/// Single review attempt receipt read from `reviews/review-attempts.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewReceipt {
    /// Task identifier (`"P12.6"`).
    pub task_id: String,
    /// Provider-qualified reviewer selector.
    pub reviewer_model: String,
    /// Optional explicit provider (`"codex"` | `"agy"`).
    #[serde(default, alias = "reviewer_provider")]
    pub provider: Option<String>,
    /// Review verdict (`"APPROVED"`, `"CHANGES_REQUESTED"`, `"CONDITIONAL_PASS_MECHANICAL"`).
    pub status: String,
    /// Review round (`1` or `2`).
    pub round_no: u8,
    /// Whether the supervisor authenticated this reviewer session.
    pub authenticated: bool,
    /// Whether the reviewer ran strictly read-only (`:ro`).
    pub read_only: bool,
    /// Count of unresolved blocker findings (`0` required).
    pub blocker_count: u32,
    /// Count of unresolved major findings (`0` required).
    pub major_count: u32,
    /// Lowercase 40-hex candidate SHA reviewed.
    pub candidate_sha: String,
    /// Lowercase 64-hex `evidence_digest` reviewed.
    pub evidence_digest: String,
}

impl ReviewReceipt {
    /// Constructs a valid authenticated read-only `APPROVED` receipt for `P12.6` round 1.
    #[must_use]
    pub fn approved_p12_6(model: &str, sha: &str, digest: &str) -> Self {
        Self {
            task_id: P12_6_TASK_ID.into(),
            reviewer_model: model.into(),
            provider: None,
            status: "APPROVED".into(),
            round_no: 1,
            authenticated: true,
            read_only: true,
            blocker_count: 0,
            major_count: 0,
            candidate_sha: sha.into(),
            evidence_digest: digest.into(),
        }
    }
}

fn anc(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::AncestorBroken(m.to_string())
}
fn ev(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::EvidenceInvalid(m.to_string())
}

/// Verifies linear 13-phase Git ancestry (`Phase 00..12`) and `postmerge` `ff-only` integration.
/// Returns the verified phase count (`13`).
pub fn verify_linear_ancestor_lineage(
    m: &LineageManifest,
    stage: ReleaseStage,
    git: &dyn GitLineagePort,
) -> Result<usize, ReleaseGateError> {
    if !is_valid_git_sha40(&m.candidate_sha) || m.phases.len() != REQUIRED_PHASE_COUNT {
        return Err(anc("invalid candidate_sha or phase count"));
    }
    if stage == ReleaseStage::Postmerge {
        let head = git.head_sha()?;
        if !is_valid_git_sha40(&head) || !git.is_ancestor(&m.candidate_sha, &head)? {
            return Err(anc("postmerge candidate not ancestor of HEAD"));
        }
    }
    let mut ordered = BTreeMap::new();
    for cp in &m.phases {
        if usize::from(cp.phase) >= REQUIRED_PHASE_COUNT
            || !is_valid_git_sha40(&cp.commit_sha)
            || ordered.insert(cp.phase, cp.commit_sha.as_str()).is_some()
        {
            return Err(anc("invalid or duplicate phase"));
        }
    }
    let mut prev: Option<&str> = None;
    for phase in 0..13u8 {
        let sha = *ordered.get(&phase).ok_or_else(|| anc("missing phase"))?;
        if !git.is_ancestor(sha, &m.candidate_sha)?
            || prev.is_some_and(|p| !git.is_ancestor(p, sha).unwrap_or(false))
        {
            return Err(anc(format!("broken lineage at phase {phase:02}")));
        }
        prev = Some(sha);
    }
    if m.external_repo_pins
        .iter()
        .any(|(k, v)| k.trim().is_empty() || !is_valid_git_sha40(v))
    {
        return Err(anc("invalid external repo pin"));
    }
    Ok(REQUIRED_PHASE_COUNT)
}

fn collides(author: &str, reviewer: &str) -> bool {
    let (a, r) = (
        author.trim().to_ascii_lowercase(),
        reviewer.trim().to_ascii_lowercase(),
    );
    !a.is_empty()
        && (a == r
            || (a == "astra" && r.contains("astra"))
            || (a == "carbon" && r.contains("carbon")))
}

fn provider(r: &ReviewReceipt) -> Result<&'static str, ReleaseGateError> {
    let p = match r.reviewer_model.as_str() {
        REVIEWER_ASTRA => "codex",
        REVIEWER_CARBON | "agy/gemini-4-carbon-medium" => "agy",
        _ => return Err(ev("unexpected reviewer selector")),
    };
    if r.provider.as_deref().is_some_and(|x| x != p) {
        return Err(ev("provider mismatch"));
    }
    Ok(p)
}

/// Enforces `P12.6` `Mandatory Double Review` and `HARD STOP D6-4` (`EXIT 64`).
/// Returns the verified pair of independent reviewer selectors.
pub fn verify_p12_6_double_review(
    m: &CandidateReviewManifest,
    receipts: &[ReviewReceipt],
    expected_sha: &str,
    expected_digest: &str,
) -> Result<[String; 2], ReleaseGateError> {
    if m.task_id != P12_6_TASK_ID
        || !is_valid_git_sha40(expected_sha)
        || !is_lower_hex(expected_digest, 64)
        || m.candidate_sha != expected_sha
        || m.evidence_digest
            .as_deref()
            .is_some_and(|d| d != expected_digest)
        || !(1..=2).contains(&m.round_no)
        || m.author_history.is_empty()
        || m.author_history.iter().any(|a| a.trim().is_empty())
    {
        return Err(ev("invalid candidate-manifest"));
    }
    for a in &m.author_history {
        if collides(a, REVIEWER_ASTRA) || collides(a, REVIEWER_CARBON) {
            return Err(ReleaseGateError::AuthorHistoryCollision(a.clone()));
        }
    }
    let mut cur = Vec::new();
    for r in receipts {
        if !is_valid_git_sha40(&r.candidate_sha) || !is_lower_hex(&r.evidence_digest, 64) {
            return Err(ev("invalid receipt sha or digest"));
        }
        if r.task_id != P12_6_TASK_ID {
            continue;
        }
        if m.author_history
            .iter()
            .any(|a| collides(a, &r.reviewer_model))
        {
            return Err(ReleaseGateError::AuthorHistoryCollision(
                r.reviewer_model.clone(),
            ));
        }
        if r.status == "CONDITIONAL_PASS_MECHANICAL"
            || !(1..=2).contains(&r.round_no)
            || r.round_no > m.round_no
        {
            return Err(ev("forbidden status or round_no"));
        }
        if r.round_no == m.round_no {
            cur.push(r);
        }
    }
    let [r1, r2] = cur.as_slice() else {
        return Err(ev("expected 2 current-round receipts"));
    };
    let ok = |r: &ReviewReceipt| -> Result<&'static str, ReleaseGateError> {
        if r.candidate_sha != expected_sha
            || r.evidence_digest != expected_digest
            || !r.authenticated
            || !r.read_only
            || r.status != "APPROVED"
            || r.blocker_count != 0
            || r.major_count != 0
        {
            return Err(ev("receipt failed policy"));
        }
        provider(r)
    };
    if ok(r1)? == ok(r2)? {
        return Err(ev("duplicate reviewer provider"));
    }
    Ok([r1.reviewer_model.clone(), r2.reviewer_model.clone()])
}

/// Loads supervisor state strictly read-only via [`SupervisorReceiptsPort`] and verifies `P12.6`.
pub fn verify_p12_6_double_review_from_port(
    port: &dyn SupervisorReceiptsPort,
    expected_sha: &str,
    expected_digest: &str,
) -> Result<[String; 2], ReleaseGateError> {
    let raw = port.read_candidate_manifest_raw()?;
    scan_json_strict(&raw).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let m: CandidateReviewManifest = serde_json::from_slice(&raw).map_err(ev)?;
    let mut receipts = Vec::new();
    for line in port.read_review_attempts_jsonl()?.lines() {
        if line.trim().is_empty() {
            return Err(ev("blank line in review-attempts.jsonl"));
        }
        scan_json_strict(line.as_bytes())
            .map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
        receipts.push(serde_json::from_str(line).map_err(ev)?);
    }
    verify_p12_6_double_review(&m, &receipts, expected_sha, expected_digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EXIT_ANCESTOR_BROKEN, EXIT_AUTHOR_HISTORY_COLLISION};

    struct LinearGit(Vec<String>, String);
    impl GitLineagePort for LinearGit {
        fn is_ancestor(&self, a: &str, d: &str) -> Result<bool, ReleaseGateError> {
            let p = |x: &str| self.0.iter().position(|s| s == x);
            Ok(matches!((p(a), p(d)), (Some(i), Some(j)) if i <= j))
        }
        fn head_sha(&self) -> Result<String, ReleaseGateError> {
            Ok(self.1.clone())
        }
    }
    fn sha(n: u8) -> String {
        format!("{n:02x}{}", "a".repeat(38))
    }

    #[test]
    fn ancestor_exit62_and_p12_6_double_review_d64_policy() -> Result<(), ReleaseGateError> {
        let (mut chain, cand) = ((0..13u8).map(sha).collect::<Vec<_>>(), sha(99));
        chain.push(cand.clone());
        let git = LinearGit(chain, cand.clone());
        let phases = (0..13u8)
            .map(|p| PhaseCheckpoint {
                phase: p,
                commit_sha: sha(p),
            })
            .collect();
        let pins = BTreeMap::from([("partner-sdk".into(), sha(50))]);
        let mut lin = LineageManifest {
            candidate_sha: cand.clone(),
            phases,
            external_repo_pins: pins,
        };
        assert_eq!(
            verify_linear_ancestor_lineage(&lin, ReleaseStage::Postmerge, &git)?,
            13
        );
        lin.phases[7].commit_sha = sha(200);
        let e62 = verify_linear_ancestor_lineage(&lin, ReleaseStage::Premerge, &git);
        assert!(matches!(e62, Err(ref e) if e.exit_code() == EXIT_ANCESTOR_BROKEN));

        let dig = "b".repeat(64);
        let mut m = CandidateReviewManifest::p12_6(&cand, &dig, &["neon", "hydrogen"]);
        let (r1, r2) = (
            ReviewReceipt::approved_p12_6(REVIEWER_ASTRA, &cand, &dig),
            ReviewReceipt::approved_p12_6(REVIEWER_CARBON, &cand, &dig),
        );
        let vr = |mm: &CandidateReviewManifest, rs: &[ReviewReceipt]| {
            verify_p12_6_double_review(mm, rs, &cand, &dig)
        };
        assert_eq!(vr(&m, &[r1.clone(), r2.clone()])?.len(), 2);
        assert!(vr(&m, std::slice::from_ref(&r1)).is_err());
        assert!(vr(&m, &[r1.clone(), r1.clone()]).is_err());
        m.round_no = 3;
        assert!(vr(&m, &[r1.clone(), r2.clone()]).is_err());
        m.round_no = 1;
        let (mut bc, mut bs, mut bd) = (r2.clone(), r2.clone(), r2.clone());
        bc.status = "CONDITIONAL_PASS_MECHANICAL".into();
        (bs.candidate_sha, bd.evidence_digest) = (sha(88), "c".repeat(64));
        for bad in [bc, bs, bd] {
            assert!(vr(&m, &[r1.clone(), bad]).is_err());
        }
        m.author_history.push("Carbon".into());
        assert!(
            matches!(vr(&m, &[r1, r2]), Err(ref e) if e.exit_code() == EXIT_AUTHOR_HISTORY_COLLISION)
        );
        Ok(())
    }
}

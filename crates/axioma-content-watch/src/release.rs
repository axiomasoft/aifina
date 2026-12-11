//! Polygon, human review and TUF targets-role release policy.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use aifina_core::ActorId;

use super::{Candidate, Hold};

pub(super) const PROFILES: u16 = 500;

/// One result from replay of a fixed polygon profile under the same candidate.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ProfileResult<'a> {
    /// Stable index in the reference population, 0 through 499.
    pub profile: u16,
    /// Region in the reference profile.
    pub region: &'a str,
    /// Candidate evaluated.
    pub candidate_digest: [u8; 32],
    /// Did the altered rule apply to this profile?
    pub applied: bool,
    /// SHA-256 of the baseline observable output.
    pub baseline: [u8; 32],
    /// SHA-256 of the recomputed observable output.
    pub revised: [u8; 32],
}

/// Candidate that passed the entire reference population.
#[derive(Debug)]
pub struct ShadowRun {
    digest: [u8; 32],
    changed_profiles: usize,
    worsens_position: bool,
}

impl Candidate<'_> {
    /// Require every fixed profile exactly once and inspect each foreign-region result.
    pub fn shadow_run(&self, results: &[ProfileResult<'_>]) -> Result<ShadowRun, Hold> {
        if results.len() != usize::from(PROFILES) {
            return Err(Hold::Polygon);
        }
        let mut seen = [false; PROFILES as usize];
        let mut foreign_count = 0;
        let mut changed_profiles = 0;
        for result in results {
            let Some(seen) = seen.get_mut(usize::from(result.profile)) else {
                return Err(Hold::Polygon);
            };
            if *seen || result.candidate_digest != self.digest || result.region.trim().is_empty() {
                return Err(Hold::Polygon);
            }
            *seen = true;
            changed_profiles += usize::from(result.baseline != result.revised);
            if self.region.is_some_and(|region| region != result.region) {
                foreign_count += 1;
                if result.applied || result.baseline != result.revised {
                    return Err(Hold::Polygon);
                }
            }
            if let Some(pair) = &self.exclusion
                && ((result.profile == pair.included_profile && !result.applied)
                    || (result.profile == pair.excluded_profile
                        && (result.applied
                            || result.baseline != result.revised
                            || self.region.is_some_and(|region| region != result.region))))
            {
                return Err(Hold::ExclusionPair);
            }
        }
        if self.region.is_some() && (foreign_count == 0 || foreign_count == results.len()) {
            return Err(Hold::Polygon);
        }
        Ok(ShadowRun {
            digest: self.digest,
            changed_profiles,
            worsens_position: self.worsens_position,
        })
    }
}

/// HITL review lane identified by the trusted triage policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ReviewQueue {
    /// QUEUE_A.
    A,
    /// QUEUE_B.
    B,
    /// QUEUE_C.
    C,
}

/// Release circuit breaker driven by consecutive final review rejections.
#[derive(Clone, Copy)]
pub struct ReleaseBreaker {
    trip_after: NonZeroUsize,
    consecutive_rejections: usize,
}

impl ReleaseBreaker {
    /// Start a review window with an explicit operator-configured trip threshold.
    #[must_use]
    pub fn new(trip_after: NonZeroUsize) -> Self {
        Self {
            trip_after,
            consecutive_rejections: 0,
        }
    }

    /// Apply one finalized human decision. An open circuit stays latched until operator rearm.
    pub fn record_decision(&mut self, approved: bool) {
        if self.consecutive_rejections < self.trip_after.get() {
            self.consecutive_rejections = if approved {
                0
            } else {
                self.consecutive_rejections + 1
            };
        }
    }

    fn require_closed(self) -> Result<(), Hold> {
        if self.consecutive_rejections >= self.trip_after.get() {
            Err(Hold::Breaker)
        } else {
            Ok(())
        }
    }
}

/// Review requirement configured for a lane.
pub enum ReviewRule {
    /// Require distinct authorized human approvals.
    Quorum(NonZeroUsize),
    /// Reject until retriage resolves the issue.
    Reject,
}

/// Trusted operating policy for the three queues.
pub struct ReviewPolicy {
    /// Maximum number of changed outputs eligible for ordinary material-change review.
    pub material_change_limit: u16,
    /// QUEUE_A rule.
    pub queue_a: ReviewRule,
    /// QUEUE_B rule.
    pub queue_b: ReviewRule,
    /// QUEUE_C rule.
    pub queue_c: ReviewRule,
    /// Reviewers authorized by the operator.
    pub reviewers: BTreeSet<ActorId>,
}

/// Authenticated human vote on one candidate and queue.
pub struct ReviewVote {
    /// Identity established by the human review adapter.
    pub actor: ActorId,
    /// Reviewed candidate.
    pub candidate_digest: [u8; 32],
    /// Lane in which the vote was made.
    pub queue: ReviewQueue,
    /// False is an explicit veto.
    pub approve: bool,
}

/// Release candidate approved by the required human quorum.
#[derive(Debug)]
pub struct ApprovedCandidate([u8; 32]);

impl ShadowRun {
    /// Route unchanged outputs to A, material changes to B and broad impact to C.
    pub fn queue(&self, policy: &ReviewPolicy) -> ReviewQueue {
        if self.changed_profiles > usize::from(policy.material_change_limit) {
            ReviewQueue::C
        } else if self.changed_profiles > 0 || self.worsens_position {
            ReviewQueue::B
        } else {
            ReviewQueue::A
        }
    }

    /// Release only when the breaker is closed and the lane's authorized quorum concurs.
    pub fn review(
        &self,
        policy: &ReviewPolicy,
        votes: &[ReviewVote],
        breaker: ReleaseBreaker,
    ) -> Result<ApprovedCandidate, Hold> {
        breaker.require_closed()?;
        let queue = self.queue(policy);
        let ReviewRule::Quorum(threshold) = (match queue {
            ReviewQueue::A => &policy.queue_a,
            ReviewQueue::B => &policy.queue_b,
            ReviewQueue::C => &policy.queue_c,
        }) else {
            return Err(Hold::Review);
        };
        let mut voters = BTreeSet::new();
        for vote in votes {
            if vote.candidate_digest != self.digest
                || vote.queue != queue
                || !vote.approve
                || !policy.reviewers.contains(&vote.actor)
            {
                return Err(Hold::Review);
            }
            voters.insert(&vote.actor);
        }
        if voters.len() < threshold.get() {
            return Err(Hold::Review);
        }
        Ok(ApprovedCandidate(self.digest))
    }
}

/// Policy inputs from a pinned TUF targets role.
pub struct TargetsRole {
    /// Authorized key IDs for this role.
    pub key_ids: BTreeSet<[u8; 32]>,
    /// Required number of distinct valid signatures from the role.
    pub threshold: NonZeroUsize,
    /// Highest previously released targets version.
    pub previous_version: u64,
    /// Allowlisted hosts from the pack policy for provenance validation.
    pub allowlisted_hosts: BTreeSet<String>,
}

/// Evidence from verified targets metadata for this ceremony.
pub struct TargetsEvidence<'a> {
    /// Candidate digest named by the signed target metadata.
    pub candidate_digest: [u8; 32],
    /// Monotonic targets metadata version.
    pub version: u64,
    /// Signed metadata expiry on the injected UTC clock.
    pub expires_at_ms: i64,
    /// Keys whose signatures were verified over these same metadata bytes.
    pub verified_keys: &'a [[u8; 32]],
    /// Source host from which the regulatory evidence originated.
    pub source_host: &'a str,
}

impl ApprovedCandidate {
    /// Authorize publication after checking host allowlist, metadata binding,
    /// freshness, signer quorum, and the live breaker.
    pub fn authorize_release(
        &self,
        role: &TargetsRole,
        evidence: &TargetsEvidence<'_>,
        now_ms: i64,
        breaker: ReleaseBreaker,
    ) -> Result<(), Hold> {
        breaker.require_closed()?;
        if !role.allowlisted_hosts.contains(evidence.source_host) {
            return Err(Hold::Source);
        }
        let signers: BTreeSet<_> = evidence
            .verified_keys
            .iter()
            .filter(|key| role.key_ids.contains(*key))
            .collect();
        if self.0 != evidence.candidate_digest
            || evidence.version <= role.previous_version
            || evidence.expires_at_ms <= now_ms
            || signers.len() < role.threshold.get()
        {
            Err(Hold::Ceremony)
        } else {
            Ok(())
        }
    }
}

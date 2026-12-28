//! Authenticate the detached worker ceremony against the selected TUF target.
use super::trust::{VerifiedTarget, invalid};
use crate::ports::contracts::InstallRequest;
use erp_sdk_content_watch::{
    NormChange, ProfileResult, ReviewPolicy, ReviewQueue, ReviewRule, VerifierInput, verify_change,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use aifina_core::{
    ActorId, BusinessDate, OrgId, ProblemDetails, canonicalize_jcs_bytes, jcs_sha256_hex,
    scan_json_strict,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PublisherPolicy {
    channel: String,
    release_keys: BTreeSet<String>,
    threshold: NonZeroUsize,
    reviewers: BTreeMap<ActorId, String>,
    quorum_a: NonZeroUsize,
    quorum_b: NonZeroUsize,
    material_change_limit: u16,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Statement {
    org: OrgId,
    pub channel: String,
    pub source_uri: String,
    pub source_sha256: String,
    pub blob_ref: String,
    pub published_on: BusinessDate,
    pub extractor_provider: String,
    pub verifier_provider: String,
    pub verification_jcs: String,
    candidate_sha256: String,
    bundle_sha256: String,
    shadow_sha256: String,
    pub queue: ReviewQueue,
    pub targets_version: u64,
    pub expires_at_ms: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approvals {
    pub reviewers: BTreeMap<ActorId, String>,
    signatures: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SignedEvidence {
    pub statement: Statement,
    pub approvals: Approvals,
    source_base64: String,
    pub candidate_jcs: String,
    pub report_jcs: String,
}

#[derive(Deserialize)]
struct Passage {
    host: String,
    published_on: BusinessDate,
    text: String,
}

fn signature(key: &str, sig: &str, msg: &[u8]) -> Result<[u8; 32], ProblemDetails> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(key, &mut bytes).map_err(invalid)?;
    let signature = Signature::from_slice(&hex::decode(sig).map_err(invalid)?).map_err(invalid)?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(invalid)?
        .verify_strict(msg, &signature)
        .map_err(invalid)?;
    Ok(bytes)
}

pub(crate) struct Publication<'a> {
    pub evidence: &'a SignedEvidence,
    pub digest: [u8; 32],
    pub quote: String,
    pub effective_on: BusinessDate,
    pub exclusion: bool,
}

impl VerifiedTarget {
    pub(crate) fn authenticate<'a>(
        &self,
        org: &OrgId,
        evidence: Option<(&InstallRequest, &'a SignedEvidence)>,
    ) -> Result<Option<Publication<'a>>, ProblemDetails> {
        let (policy, (bundle, e)) = match (&self.policy, evidence) {
            (None, None) => return Ok(None),
            (Some(p), Some(e)) => (p, e),
            _ => return Err(invalid("publisher policy and evidence must be paired")),
        };
        let s = &e.statement;
        if s.org != *org
            || s.channel != policy.channel
            || s.channel.trim().is_empty()
            || s.targets_version != self.version
            || s.expires_at_ms != self.expires
            || s.bundle_sha256 != jcs_sha256_hex(bundle).map_err(invalid)?
            || s.blob_ref != format!("vault://sha256/{}", s.source_sha256)
        {
            return Err(invalid("publication scope or bundle mismatch"));
        }
        let mut keys = BTreeSet::new();
        let msg = canonicalize_jcs_bytes(&("release", s)).map_err(invalid)?;
        for (key, sig) in &e.approvals.signatures {
            if !policy.release_keys.contains(key) || !keys.insert(signature(key, sig, &msg)?) {
                return Err(invalid("release key"));
            }
        }
        if keys.len() < policy.threshold.get() {
            return Err(invalid("release quorum"));
        }
        keys.clear();
        for (actor, sig) in &e.approvals.reviewers {
            let key = policy
                .reviewers
                .get(actor)
                .ok_or_else(|| invalid("reviewer"))?;
            let msg = canonicalize_jcs_bytes(&("approve", actor, s)).map_err(invalid)?;
            if !keys.insert(signature(key, sig, &msg)?) {
                return Err(invalid("duplicate reviewer key"));
            }
        }
        let quorum = match s.queue {
            ReviewQueue::A => policy.quorum_a,
            ReviewQueue::B => policy.quorum_b,
            ReviewQueue::C => return Err(invalid("review held")),
        };
        if keys.len() < quorum.get() {
            return Err(invalid("review quorum"));
        }
        let raw = STANDARD.decode(&e.source_base64).map_err(invalid)?;
        if raw.is_empty() || hex::encode(Sha256::digest(raw)) != s.source_sha256 {
            return Err(invalid("source digest"));
        }
        scan_json_strict(e.candidate_jcs.as_bytes()).map_err(invalid)?;
        // Deserialize borrowed SDK strings from decoded values so escaped quotations survive.
        let candidate_value: serde_json::Value =
            serde_json::from_str(&e.candidate_jcs).map_err(invalid)?;
        let (passage, edit, pair): (Passage, NormChange<'_>, _) =
            Deserialize::deserialize(&candidate_value).map_err(invalid)?;
        if passage.published_on != s.published_on
            || passage.host.is_empty()
            || !s
                .source_uri
                .starts_with(&format!("https://{}/", passage.host))
        {
            return Err(invalid("source provenance"));
        }
        let verification: serde_json::Value =
            serde_json::from_str(&s.verification_jcs).map_err(invalid)?;
        let verified = NormChange::deserialize(&verification).map_err(invalid)?;
        if canonicalize_jcs_bytes(&verified).map_err(invalid)? != s.verification_jcs.as_bytes() {
            return Err(invalid("verification bytes"));
        }
        let source = VerifierInput {
            host: &passage.host,
            published_on: passage.published_on,
            text: &passage.text,
        };
        let candidate = verify_change(
            &source,
            std::slice::from_ref(&passage.host),
            &[],
            &s.extractor_provider,
            &edit,
            &s.verifier_provider,
            &verified,
            pair,
        )
        .map_err(|why| invalid(format!("{why:?}")))?;
        if candidate.payload_jcs() != e.candidate_jcs.as_bytes()
            || hex::encode(candidate.digest()) != s.candidate_sha256
        {
            return Err(invalid("candidate digest"));
        }
        scan_json_strict(e.report_jcs.as_bytes()).map_err(invalid)?;
        let profiles: Vec<ProfileResult> = serde_json::from_str(&e.report_jcs).map_err(invalid)?;
        if hex::encode(Sha256::digest(e.report_jcs.as_bytes())) != s.shadow_sha256
            || canonicalize_jcs_bytes(&profiles).map_err(invalid)? != e.report_jcs.as_bytes()
        {
            return Err(invalid("shadow digest"));
        }
        let run = candidate
            .shadow_run(&profiles)
            .map_err(|why| invalid(format!("{why:?}")))?;
        if run.queue(&ReviewPolicy {
            material_change_limit: policy.material_change_limit,
            queue_a: ReviewRule::Quorum(policy.quorum_a),
            queue_b: ReviewRule::Quorum(policy.quorum_b),
            queue_c: ReviewRule::Reject,
            reviewers: policy.reviewers.keys().cloned().collect(),
        }) != s.queue
        {
            return Err(invalid("review lane"));
        }
        Ok(Some(Publication {
            evidence: e,
            digest: candidate.digest(),
            quote: edit.verbatim_quote.to_owned(),
            effective_on: edit.effective_on,
            exclusion: edit.require_exclusion_pair_test,
        }))
    }
}

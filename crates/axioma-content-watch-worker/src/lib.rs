//! `content_watch_worker POLICY JOB [APPROVALS]`.
//! The operator owns POLICY (allowlisted feeds, pinned tools/keys, trusted root and review rules).
//! Without APPROVALS print the canonical review statement. With detached approvals publish
//! the verified installer request to encrypted custody and print its immutable receipt.
#![forbid(unsafe_code)]

mod evidence;
#[cfg(test)]
mod release_policy;
mod sandbox;
mod sources;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use aifina_core::{ActorId, BusinessDate, OrgId, canonicalize_jcs_bytes, scan_json_strict};
use aifina_parser_sandbox::atcp_archive::decode_archive;
use aifina_ports::FileCustodyPort;
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_tax::{application::trust::TrustState, ports::contracts::InstallRequest};
use axioma_content_watch::*;
use ed25519_dalek::{Signature, VerifyingKey};
use sandbox::Tool;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn hash(input: &[u8]) -> String {
    hex::encode(Sha256::digest(input))
}

fn held(e: Hold) -> String {
    format!("content watch hold: {e:?}")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    org: OrgId,
    allowlisted_hosts: Vec<String>,
    #[serde(default)]
    exclusion_markers: Vec<String>,
    sources: Vec<sources::Feed>,
    vault: PathBuf,
    key_file: PathBuf,
    trusted_root: PathBuf,
    source_parser: Tool,
    extractor: Tool,
    verifier: Tool,
    polygon: Tool,
    reference_population: PathBuf,
    reviewers: BTreeMap<ActorId, String>,
    release_keys: BTreeSet<String>,
    threshold: NonZeroUsize,
    quorum_a: NonZeroUsize,
    quorum_b: NonZeroUsize,
    material_change_limit: u16,
    trip_after: NonZeroUsize,
    recent_decisions: Vec<bool>,
    previous_version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    channel: String,
    bundle: InstallRequest,
    exclusion: Option<ExclusionPair>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Approvals {
    reviewers: BTreeMap<ActorId, String>,
    signatures: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Statement<'a> {
    org: &'a OrgId,
    channel: &'a str,
    source_uri: &'a str,
    blob_ref: String,
    published_on: BusinessDate,
    extractor_provider: &'a str,
    verifier_provider: &'a str,
    verification_jcs: String,
    source_sha256: String,
    candidate_sha256: String,
    bundle_sha256: String,
    shadow_sha256: String,
    queue: ReviewQueue,
    targets_version: u64,
    expires_at_ms: i64,
}

#[derive(Deserialize)]
struct Metadata {
    signed: Header,
}

#[derive(Deserialize)]
struct Header {
    version: u64,
    expires: String,
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("input exceeds limit".into());
    }
    Ok(bytes)
}

fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let raw = read(path)?;
    scan_json_strict(&raw)?;
    Ok(serde_json::from_slice(&raw)?)
}

fn verify(key: &str, sig: &str, msg: &[u8]) -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(key, &mut bytes)?;
    VerifyingKey::from_bytes(&bytes)?
        .verify_strict(msg, &Signature::from_slice(&hex::decode(sig)?)?)?;
    Ok(bytes)
}

/// Run the publisher with the operator policy, candidate job and optional detached approvals.
pub async fn run() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if !(2..=3).contains(&args.len()) {
        return Err("usage: content_watch_worker POLICY JOB [APPROVALS]".into());
    }
    let policy: Policy = load(&args[0])?;
    let job: Job = load(&args[1])?;
    let key = zeroize::Zeroizing::new(fs::read(&policy.key_file)?);
    let mut dmk = zeroize::Zeroizing::new([0; 32]);
    hex::decode_to_slice(std::str::from_utf8(&key)?.trim(), &mut *dmk)?;
    let cas = LocalVaultCasAdapter::new(policy.vault.clone(), dmk)?;
    let (host, uri, raw) = sources::ingest(
        &policy.org,
        &policy.sources,
        &policy.allowlisted_hosts,
        &job.channel,
        &cas,
    )
    .await?;

    #[derive(Deserialize)]
    struct Passage {
        published_on: BusinessDate,
        text: String,
    }
    let passage: Passage = serde_json::from_slice(&sandbox::run(&policy.source_parser, &raw)?)?;
    let source = VerifierInput {
        host,
        published_on: passage.published_on,
        text: &passage.text,
    };
    let request = source
        .verifier_request(&policy.allowlisted_hosts)
        .map_err(held)?;
    if policy.extractor.sha256 == policy.verifier.sha256 {
        return Err("providers require independent implementations".into());
    }
    let extraction = sandbox::run(&policy.extractor, &request)?;
    let verification = sandbox::run(&policy.verifier, &request)?;
    let extraction: serde_json::Value = serde_json::from_slice(&extraction)?;
    let verification: serde_json::Value = serde_json::from_slice(&verification)?;
    let edit = NormChange::deserialize(&extraction)?;
    let candidate = verify_change(
        &source,
        &policy.allowlisted_hosts,
        &policy.exclusion_markers,
        &policy.extractor.provider,
        &edit,
        &policy.verifier.provider,
        &NormChange::deserialize(&verification)?,
        job.exclusion,
    )
    .map_err(held)?;

    let bundle = &job.bundle;
    let archive = decode_archive(&bundle.archive, bundle.module.as_deref())?;
    let now = jiff::Timestamp::now().as_millisecond();
    TrustState::from_anchor(&fs::read_to_string(&policy.trusted_root)?)?.verify(
        &bundle.metadata,
        now,
        0,
        &bundle.target,
        &archive.bytes,
        &archive.archive.manifest,
        &archive.archive.signature,
    )?;
    let manifest: aifina_tax::domain::pack::Manifest =
        serde_json::from_slice(&archive.archive.manifest)?;
    if manifest.wasm_module_sha256 != archive.module.as_deref().map(hash) {
        return Err("component digest mismatch".into());
    }
    let refs: serde_json::Value = load(&policy.reference_population)?;
    let shadow_request = canonicalize_jcs_bytes(&serde_json::json!({
        "candidate": edit,
        "candidateSha256": hex::encode(candidate.digest()),
        "profiles": refs,
        "bundle": bundle
    }))?;
    let report = sandbox::run(&policy.polygon, &shadow_request)?;
    let profiles: Vec<ProfileResult> = serde_json::from_slice(&report)?;
    let shadow = candidate.shadow_run(&profiles).map_err(held)?;
    let review_policy = ReviewPolicy {
        material_change_limit: policy.material_change_limit,
        queue_a: ReviewRule::Quorum(policy.quorum_a),
        queue_b: ReviewRule::Quorum(policy.quorum_b),
        queue_c: ReviewRule::Reject,
        reviewers: policy.reviewers.keys().cloned().collect(),
    };
    let raw_targets = bundle
        .metadata
        .delegated
        .as_ref()
        .map_or(&bundle.metadata.targets, |(_, raw)| raw);
    let metadata: Metadata = serde_json::from_str(raw_targets)?;
    let bytes = canonicalize_jcs_bytes(bundle)?;
    let shadow_bytes = canonicalize_jcs_bytes(&profiles)?;
    for evidence in [candidate.payload_jcs(), &shadow_bytes] {
        cas.put_immutable_blob(&policy.org, evidence, "application/json", &hash(evidence))
            .await?;
    }
    let statement = Statement {
        org: &policy.org,
        channel: &job.channel,
        source_uri: uri,
        blob_ref: format!("vault://sha256/{}", hash(&raw)),
        published_on: passage.published_on,
        extractor_provider: &policy.extractor.provider,
        verifier_provider: &policy.verifier.provider,
        verification_jcs: aifina_core::canonicalize_jcs_string(&NormChange::deserialize(
            &verification,
        )?)?,
        source_sha256: hash(&raw),
        candidate_sha256: hex::encode(candidate.digest()),
        bundle_sha256: hash(&bytes),
        shadow_sha256: hash(&shadow_bytes),
        queue: shadow.queue(&review_policy),
        targets_version: metadata.signed.version,
        expires_at_ms: metadata
            .signed
            .expires
            .parse::<jiff::Timestamp>()?
            .as_millisecond(),
    };
    let mut breaker = ReleaseBreaker::new(policy.trip_after);
    for approved in &policy.recent_decisions {
        breaker.record_decision(*approved);
    }
    let Some(path) = args.get(2) else {
        std::io::stdout().write_all(&canonicalize_jcs_bytes(&statement)?)?;
        return Ok(());
    };
    let approvals: Approvals = load(path)?;
    let mut keys = BTreeSet::new();
    let mut votes = Vec::new();
    for (actor, sig) in &approvals.reviewers {
        let key = policy.reviewers.get(actor).ok_or("untrusted reviewer")?;
        let msg = canonicalize_jcs_bytes(&("approve", &actor, &statement))?;
        if !keys.insert(verify(key, sig, &msg).map_err(|_| "invalid reviewer signature")?) {
            return Err("duplicate reviewer key".into());
        }
        votes.push(ReviewVote {
            actor: actor.clone(),
            candidate_digest: candidate.digest(),
            queue: statement.queue,
            approve: true,
        });
    }
    let approved = shadow
        .review(&review_policy, &votes, breaker)
        .map_err(held)?;
    let msg = canonicalize_jcs_bytes(&("release", &statement))?;
    let mut verified = Vec::new();
    for (key, sig) in &approvals.signatures {
        if !policy.release_keys.contains(key) {
            return Err("untrusted release signer".into());
        }
        verified.push(verify(key, sig, &msg).map_err(|_| "invalid release signature")?);
    }
    let role = TargetsRole {
        key_ids: policy
            .release_keys
            .iter()
            .map(|k| {
                let mut b = [0; 32];
                hex::decode_to_slice(k, &mut b).map(|()| b)
            })
            .collect::<std::result::Result<_, _>>()?,
        threshold: policy.threshold,
        previous_version: policy.previous_version,
        allowlisted_hosts: policy.allowlisted_hosts.iter().cloned().collect(),
    };
    approved
        .authorize_release(
            &role,
            &TargetsEvidence {
                candidate_digest: candidate.digest(),
                version: statement.targets_version,
                expires_at_ms: statement.expires_at_ms,
                verified_keys: &verified,
                source_host: host,
            },
            jiff::Timestamp::now().as_millisecond(),
            breaker,
        )
        .map_err(held)?;
    let proof = canonicalize_jcs_bytes(&(&statement, &approvals))?;
    let ceremony = cas
        .put_immutable_blob(&policy.org, &proof, "application/json", &hash(&proof))
        .await?;
    let receipt = cas
        .put_immutable_blob(
            &policy.org,
            &bytes,
            "application/vnd.aifina.atcp-bundle",
            &statement.bundle_sha256,
        )
        .await?;
    let evidence = evidence::export(
        &cas,
        &statement,
        &approvals,
        &raw,
        candidate.payload_jcs(),
        &shadow_bytes,
    )
    .await?;
    std::io::stdout().write_all(&canonicalize_jcs_bytes(
        &serde_json::json!({"ceremony": ceremony, "bundle": receipt, "evidence":evidence}),
    )?)?;
    Ok(())
}

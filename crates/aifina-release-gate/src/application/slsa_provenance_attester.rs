//! `in-toto Statement v1` + `SLSA Provenance v1.0` RFC 8785 JCS attestation (`PureEdDSA Ed25519`)
//! and 4-role TUF release index validation via `aifina_launcher::tuf_aup_bundle_verifier`.

use std::collections::BTreeMap;
use std::path::Path;

use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string, scan_json_strict};
use aifina_launcher::tuf_aup_bundle_verifier::{
    MAX_ONLINE_TIMESTAMP_TTL_SECS, MIN_ROOT_SIGNATURE_THRESHOLD, audit_archive_paths_no_zip_slip,
    validate_tuf_root_policy,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tough::schema::Root;

use crate::ReleaseGateError;
use crate::domain::is_valid_git_sha40;

/// Canonical `in-toto` statement v1 type URI.
pub const SLSA_STATEMENT_TYPE: &str = "https://in-toto.io/Statement/v1";
/// Canonical SLSA Provenance v1.0 predicate type URI.
pub const SLSA_PREDICATE_TYPE: &str = "https://slsa.dev/provenance/v1";
/// Signature algorithm label for RFC 8785 JCS SLSA envelopes.
pub const PURE_EDDSA_ED25519_ALG: &str = "PureEdDSA-Ed25519";
/// Mandatory release target prefixes covered by the 4-role TUF release index.
pub const REQUIRED_TUF_TARGET_PREFIXES: [&str; 8] = [
    "client/win-x64/",
    "client/macos-universal/",
    "client/linux-x64-glibc228/",
    "client/linux-x64-glibc236/",
    "server/linux-x64/",
    "server/win-x64/",
    "web/aifina-web/",
    "packs/",
];

/// Subject entry inside an `in-toto` v1 provenance statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InTotoSubject {
    /// Logical artifact path or identifier.
    pub name: String,
    /// Map of digest algorithm (`"sha256"`) to lowercase hex digest.
    pub digest: BTreeMap<String, String>,
}

/// SLSA Provenance v1.0 predicate binding candidate SHA, evidence digest, and toolchain pins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlsaPredicateV1 {
    /// Lowercase 40-hex Git commit SHA.
    pub candidate_sha: String,
    /// Lowercase 64-hex SHA-256 of canonical evidence manifest.
    pub evidence_digest_sha256: String,
    /// Pinned Rust compiler version (`>= 1.99.1`).
    pub rustc_version: String,
    /// Pinned Flutter native SDK version.
    pub flutter_version: String,
    /// Pinned Node.js LTS version.
    pub node_version: String,
    /// Deterministic build epoch (`SOURCE_DATE_EPOCH`).
    pub source_date_epoch: i64,
    /// Confirms double reproducible build matched byte-for-byte.
    pub reproducible_double_build_matched: bool,
}

impl SlsaPredicateV1 {
    /// Constructs a GA toolchain-pinned SLSA v1.0 predicate.
    #[must_use]
    pub fn ga_pinned(candidate_sha: &str, evidence_digest: &str, epoch: i64) -> Self {
        Self {
            candidate_sha: candidate_sha.into(),
            evidence_digest_sha256: evidence_digest.into(),
            rustc_version: "1.99.1".into(),
            flutter_version: "3.47.0".into(),
            node_version: "22.14.0".into(),
            source_date_epoch: epoch,
            reproducible_double_build_matched: true,
        }
    }
}

/// Canonical `in-toto` Statement v1 wrapping a SLSA Provenance v1.0 predicate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlsaProvenanceStatementV1 {
    /// Must equal [`SLSA_STATEMENT_TYPE`].
    #[serde(rename = "_type")]
    pub statement_type: String,
    /// Sorted list of release artifact subjects.
    pub subject: Vec<InTotoSubject>,
    /// Must equal [`SLSA_PREDICATE_TYPE`].
    pub predicate_type: String,
    /// SLSA Provenance v1.0 predicate.
    pub predicate: SlsaPredicateV1,
}

/// PureEdDSA Ed25519 signature envelope over an RFC 8785 JCS payload string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedJcsEnvelope {
    /// Canonical RFC 8785 JCS JSON payload signed verbatim.
    pub payload_jcs: String,
    /// Signature algorithm (`"PureEdDSA-Ed25519"`).
    pub algorithm: String,
    /// Signer key identifier.
    pub key_id: String,
    /// Lowercase 128-char hex Ed25519 signature.
    pub signature_hex: String,
}

/// 4-role TUF release index metadata summary validated against `aifina_launcher` policies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TufReleaseIndex {
    /// TUF `root` metadata version (`>= 1`).
    pub root_version: u64,
    /// TUF `timestamp` TTL in seconds (`1..=86_400`).
    pub timestamp_ttl_secs: i64,
    /// Deterministic map of target relative path -> `(sha256, length)`.
    pub targets: BTreeMap<String, (String, u64)>,
}

/// Returns `true` when `s` is exactly `len` lowercase ASCII hex characters.
#[must_use]
pub fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn ed(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::Ed25519Invalid(m.to_string())
}
fn ev(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::EvidenceInvalid(m.to_string())
}
fn jc(m: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::JcsFailed(m.to_string())
}

/// Builds a validated [`SlsaProvenanceStatementV1`] with deterministically sorted subjects.
pub fn build_slsa_statement(
    subjects: &BTreeMap<String, String>,
    predicate: SlsaPredicateV1,
) -> Result<SlsaProvenanceStatementV1, ReleaseGateError> {
    if subjects.is_empty()
        || !is_valid_git_sha40(&predicate.candidate_sha)
        || !is_lower_hex(&predicate.evidence_digest_sha256, 64)
        || predicate.source_date_epoch <= 0
    {
        return Err(ev("invalid SLSA statement"));
    }
    let mut subject = Vec::with_capacity(subjects.len());
    for (name, sha) in subjects {
        if name.trim().is_empty() || !is_lower_hex(sha, 64) {
            return Err(ev("invalid SLSA subject"));
        }
        let digest = BTreeMap::from([("sha256".into(), sha.clone())]);
        subject.push(InTotoSubject {
            name: name.clone(),
            digest,
        });
    }
    Ok(SlsaProvenanceStatementV1 {
        statement_type: SLSA_STATEMENT_TYPE.into(),
        subject,
        predicate_type: SLSA_PREDICATE_TYPE.into(),
        predicate,
    })
}

/// Canonicalizes `stmt` via RFC 8785 JCS (`aifina_core`) and signs with PureEdDSA Ed25519.
pub fn attest_slsa_jcs(
    stmt: &SlsaProvenanceStatementV1,
    key_id: &str,
    signing_key: &SigningKey,
) -> Result<SignedJcsEnvelope, ReleaseGateError> {
    if key_id.trim().is_empty() {
        return Err(ev("empty key_id"));
    }
    let payload_jcs = canonicalize_jcs_string(stmt).map_err(jc)?;
    let sig: Signature = signing_key.sign(payload_jcs.as_bytes());
    Ok(SignedJcsEnvelope {
        payload_jcs,
        algorithm: PURE_EDDSA_ED25519_ALG.into(),
        key_id: key_id.to_owned(),
        signature_hex: hex::encode(sig.to_bytes()),
    })
}

/// Verifies a [`SignedJcsEnvelope`] via `verify_strict`, RFC 8785 JCS identity, and digests.
pub fn verify_slsa_jcs(
    env: &SignedJcsEnvelope,
    vk: &VerifyingKey,
    expected_subjects: Option<&BTreeMap<String, String>>,
    expected_evidence_digest: Option<&str>,
) -> Result<SlsaProvenanceStatementV1, ReleaseGateError> {
    if env.algorithm != PURE_EDDSA_ED25519_ALG {
        return Err(ed("bad algorithm"));
    }
    let sig_arr: [u8; 64] = hex::decode(&env.signature_hex)
        .map_err(ed)?
        .try_into()
        .map_err(|_| ed("bad sig len"))?;
    vk.verify_strict(env.payload_jcs.as_bytes(), &Signature::from_bytes(&sig_arr))
        .map_err(ed)?;
    scan_json_strict(env.payload_jcs.as_bytes()).map_err(ed)?;
    let stmt: SlsaProvenanceStatementV1 = serde_json::from_str(&env.payload_jcs).map_err(ed)?;
    if canonicalize_jcs_string(&stmt).map_err(jc)? != env.payload_jcs
        || stmt.statement_type != SLSA_STATEMENT_TYPE
        || stmt.predicate_type != SLSA_PREDICATE_TYPE
        || expected_evidence_digest.is_some_and(|e| stmt.predicate.evidence_digest_sha256 != e)
    {
        return Err(ed("SLSA JCS, type, or evidence_digest mismatch"));
    }
    if let Some(exp) = expected_subjects {
        let ok = exp.iter().all(|(n, s)| {
            stmt.subject
                .iter()
                .any(|x| x.name == *n && x.digest.get("sha256") == Some(s))
        });
        if !ok {
            return Err(ed("subject digest mismatch"));
        }
    }
    Ok(stmt)
}

/// Builds a 4-role PureEdDSA Ed25519 `tough::schema::Root` document for policy verification.
pub fn build_tuf_root_document(
    root_keys: &[String],
    threshold: u64,
    role_keys: [&str; 3],
    expires: &str,
) -> Result<Root, ReleaseGateError> {
    let mut keys = Map::new();
    let mut add = |pk: &str| -> Result<String, ReleaseGateError> {
        let obj = json!({"keytype":"ed25519","keyval":{"public":pk},"scheme":"ed25519"});
        let kid = hex::encode(Sha256::digest(canonicalize_jcs_bytes(&obj).map_err(jc)?));
        keys.insert(kid.clone(), obj);
        Ok(kid)
    };
    let rids: Vec<String> = root_keys.iter().map(|k| add(k)).collect::<Result<_, _>>()?;
    let (tk, sk, tsk) = (add(role_keys[0])?, add(role_keys[1])?, add(role_keys[2])?);
    let doc = json!({
        "_type": "root", "consistent_snapshot": false, "expires": expires,
        "keys": Value::Object(keys), "spec_version": "1.0.31", "version": 1,
        "roles": {
            "root": {"keyids": rids, "threshold": threshold}, "targets": {"keyids": [tk], "threshold": 1},
            "snapshot": {"keyids": [sk], "threshold": 1}, "timestamp": {"keyids": [tsk], "threshold": 1},
        },
    });
    serde_json::from_value(doc).map_err(ev)
}

/// Validates a 4-role TUF release index using `aifina_launcher::tuf_aup_bundle_verifier`.
pub fn validate_release_tuf_index(
    root: &Root,
    index: &TufReleaseIndex,
    sample_aup: Option<&Path>,
) -> Result<(), ReleaseGateError> {
    validate_tuf_root_policy(root).map_err(ev)?;
    if index.root_version == 0
        || !(1..=MAX_ONLINE_TIMESTAMP_TTL_SECS).contains(&index.timestamp_ttl_secs)
    {
        return Err(ev(format!(
            "TUF TTL or threshold < {MIN_ROOT_SIGNATURE_THRESHOLD}"
        )));
    }
    let bad = index.targets.iter().any(|(p, (sha, len))| {
        p.contains("..") || p.starts_with('/') || !is_lower_hex(sha, 64) || *len == 0
    });
    let miss = REQUIRED_TUF_TARGET_PREFIXES
        .iter()
        .any(|p| !index.targets.keys().any(|k| k.starts_with(p)));
    if bad || miss {
        return Err(ev("invalid or incomplete TUF targets"));
    }
    if let Some(a) = sample_aup {
        audit_archive_paths_no_zip_slip(a).map_err(ev)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn mk_zip(name: &str) -> Result<NamedTempFile, ReleaseGateError> {
        let pe = |e: &dyn std::fmt::Display| ReleaseGateError::PortFailed(e.to_string());
        let f = NamedTempFile::new().map_err(|e| pe(&e))?;
        let mut zw = zip::ZipWriter::new(f.reopen().map_err(|e| pe(&e))?);
        zw.start_file(name, zip::write::SimpleFileOptions::default())
            .map_err(|e| pe(&e))?;
        zw.write_all(b"ok").map_err(|e| pe(&e))?;
        zw.finish().map_err(|e| pe(&e))?;
        Ok(f)
    }
    fn pk(s: u8) -> String {
        hex::encode(SigningKey::from_bytes(&[s; 32]).verifying_key().to_bytes())
    }

    #[test]
    fn slsa_v1_jcs_ed25519_bitflip_and_4role_tuf_policy() -> Result<(), ReleaseGateError> {
        let sk = SigningKey::from_bytes(&[0x42; 32]);
        let vk = sk.verifying_key();
        let (sha, ev_d) = ("0123456789abcdef0123456789abcdef01234567", "a".repeat(64));
        let mut subs = BTreeMap::from([("aifina-server".into(), "1".repeat(64))]);
        let pred = SlsaPredicateV1::ga_pinned(sha, &ev_d, 1_765_000_000);
        let env = attest_slsa_jcs(&build_slsa_statement(&subs, pred)?, "release-k1", &sk)?;
        let st = verify_slsa_jcs(&env, &vk, Some(&subs), Some(&ev_d))?;
        assert_eq!(st.statement_type, SLSA_STATEMENT_TYPE);
        let is_ed = |r: Result<_, ReleaseGateError>| matches!(r, Err(ref e) if e.machine_code() == "aifina.release.ed25519_invalid");
        let mut bad = env.clone();
        bad.payload_jcs = bad.payload_jcs.replacen("1.99.1", "1.99.2", 1);
        assert!(is_ed(verify_slsa_jcs(&bad, &vk, None, None)));
        subs.insert("aifina-server".into(), format!("0{}", "1".repeat(63)));
        assert!(is_ed(verify_slsa_jcs(&env, &vk, Some(&subs), Some(&ev_d))));
        assert!(is_ed(verify_slsa_jcs(
            &env,
            &vk,
            None,
            Some(&"b".repeat(64))
        )));
        let (r3, roles) = (vec![pk(1), pk(2), pk(3)], [pk(4), pk(5), pk(6)]);
        let refs = [roles[0].as_str(), roles[1].as_str(), roles[2].as_str()];
        let ok_root = build_tuf_root_document(&r3, 2, refs, "2030-01-01T00:00:00Z")?;
        let targets = REQUIRED_TUF_TARGET_PREFIXES
            .into_iter()
            .map(|p| (format!("{p}b.aup"), ("c".repeat(64), 4096)))
            .collect();
        let mut idx = TufReleaseIndex {
            root_version: 1,
            timestamp_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
            targets,
        };
        validate_release_tuf_index(&ok_root, &idx, Some(mk_zip("bin/launcher")?.path()))?;
        let weak = build_tuf_root_document(&r3[..2], 1, refs, "2030-01-01T00:00:00Z")?;
        assert!(validate_release_tuf_index(&weak, &idx, None).is_err());
        assert!(validate_release_tuf_index(&ok_root, &idx, Some(mk_zip("../x")?.path())).is_err());
        idx.timestamp_ttl_secs += 1;
        assert!(validate_release_tuf_index(&ok_root, &idx, None).is_err());
        Ok(())
    }
}

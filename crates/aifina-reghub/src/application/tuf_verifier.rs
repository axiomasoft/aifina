//! 4-role PureEdDSA Ed25519 offline TUF verifier (`tough = "0.24.0"`, `ExpirationEnforcement::Safe`,
//! `root >= 2-of-3`, RFC 8785 JCS, `revocations.json`, and Air-Gap USB support).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use aifina_core::canonicalize_jcs_bytes;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tough::schema::key::Key;
use tough::schema::{RoleType, Root, Signed};
use tough::{ExpirationEnforcement, RepositoryLoader, TargetName};
use url::Url;

/// Minimum `root` role signature threshold (`>= 2-of-3`).
pub const MIN_ROOT_SIGNATURE_THRESHOLD: u64 = 2;
/// Minimum distinct `root` role keys (`>= 3`).
pub const MIN_ROOT_KEY_COUNT: usize = 3;

/// Single revoked release entry inside signed `revocations.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevocationEntry {
    /// Revoked module identifier.
    pub module_id: String,
    /// Lowercase hex SHA-256 of the revoked `.afpkg`.
    pub afpkg_sha256: String,
    /// Revocation reason.
    pub reason: String,
}

/// Signed payload body of `revocations.json` (RFC 8785 JCS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevocationsDocument {
    /// Monotonic revocations list version.
    pub version: u64,
    /// Revoked releases blocked fail-closed.
    pub revoked: Vec<RevocationEntry>,
}

/// PureEdDSA Ed25519 signature over RFC 8785 JCS bytes of [`RevocationsDocument`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationSignature {
    /// TUF key ID matching a trusted key in verified `root.json`.
    pub keyid: String,
    /// Hex-encoded 64-byte Ed25519 signature.
    pub sig: String,
}

/// Signed envelope stored at `metadata/revocations.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedRevocations {
    /// Canonical revocation document.
    pub signed: RevocationsDocument,
    /// Ed25519 signatures over `canonicalize_jcs_bytes(&signed)`.
    pub signatures: Vec<RevocationSignature>,
}

/// Verified `.afpkg` release output from offline TUF + `revocations.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAfpkgRelease {
    /// Target path in TUF `targets.json`.
    pub target_name: String,
    /// Verified lowercase hex SHA-256.
    pub afpkg_sha256: String,
    /// Verified payload bytes.
    pub payload_bytes: Vec<u8>,
    /// Verified TUF `root` version.
    pub verified_root_version: u64,
    /// Verified TUF `timestamp` version.
    pub verified_timestamp_version: u64,
}

/// Fail-closed errors returned by [`RegHubTufRepositoryAndVerifier`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TufVerifyError {
    /// Root policy violation (`threshold < 2`, `< 3` keys, or non-Ed25519 key).
    #[error("aifina.tuf.root_policy_rejected: {0}")]
    RootPolicyRejected(String),
    /// TUF chain, signature, expiration, or target stream failed.
    #[error("aifina.tuf.metadata_invalid: {0}")]
    MetadataInvalid(String),
    /// Monotonic timestamp rollback rejected in Air-Gap mode.
    #[error("aifina.tuf.timestamp_rollback: {actual} < {minimum}")]
    TimestampRollback {
        /// Observed version.
        actual: u64,
        /// Minimum accepted version.
        minimum: u64,
    },
    /// Target release SHA-256 is revoked in signed `revocations.json`.
    #[error("aifina.tuf.release_revoked: {module_id} ({afpkg_sha256})")]
    ReleaseRevoked {
        /// Module ID.
        module_id: String,
        /// Revoked SHA-256.
        afpkg_sha256: String,
        /// Revocation reason.
        reason: String,
    },
    /// Signed `revocations.json` failed JCS/Ed25519 verification.
    #[error("aifina.tuf.revocations_invalid: {0}")]
    RevocationsInvalid(String),
}

/// Enforces `root >= 2-of-3` PureEdDSA Ed25519 across all 4 mandatory TUF roles
/// plus strict key-uniqueness (rejects duplicate `keyid`s in a role and duplicate
/// Ed25519 public key material registered under multiple `keyid`s).
pub fn validate_root_policy(root: &Root) -> Result<(), TufVerifyError> {
    let rej = TufVerifyError::RootPolicyRejected;
    let mut seen_pubkeys = BTreeSet::new();
    for key in root.keys.values() {
        let Key::Ed25519 { keyval, .. } = key else {
            return Err(rej("non-Ed25519 key forbidden".into()));
        };
        if !seen_pubkeys.insert(keyval.public.as_ref().to_vec()) {
            return Err(rej(
                "duplicate Ed25519 public key material across keyids".into()
            ));
        }
    }
    for rt in [
        RoleType::Root,
        RoleType::Timestamp,
        RoleType::Snapshot,
        RoleType::Targets,
    ] {
        let role = root
            .roles
            .get(&rt)
            .ok_or_else(|| rej(format!("missing `{rt:?}`")))?;
        let unique_keyids = role.keyids.iter().collect::<BTreeSet<_>>();
        if unique_keyids.len() != role.keyids.len() {
            return Err(rej(format!("duplicate keyid listed in role `{rt:?}`")));
        }
        let n = unique_keyids.len();
        let thr = role.threshold.get();
        if rt == RoleType::Root && (thr < MIN_ROOT_SIGNATURE_THRESHOLD || n < MIN_ROOT_KEY_COUNT) {
            return Err(rej(format!("root requires >= 2-of-3 (got {thr}-of-{n})")));
        }
        let ok_keys = role
            .keyids
            .iter()
            .all(|id| matches!(root.keys.get(id), Some(Key::Ed25519 { .. })));
        if (n as u64) < thr || !ok_keys {
            return Err(rej(format!("role `{rt:?}` key policy violated")));
        }
    }
    Ok(())
}

/// 4-role PureEdDSA Ed25519 offline TUF verifier for `RegHub` `.afpkg` releases.
#[derive(Debug, Default, Clone, Copy)]
pub struct RegHubTufRepositoryAndVerifier;

impl RegHubTufRepositoryAndVerifier {
    /// Verifies a `.afpkg` release offline from an Air-Gap USB directory (`metadata/` + `targets/`).
    pub async fn verify_airgap_usb_dir(
        &self,
        root_json: &[u8],
        usb_dir: &Path,
        target_rel: &str,
        min_ts_ver: u64,
    ) -> Result<VerifiedAfpkgRelease, TufVerifyError> {
        let inv = |s: String| TufVerifyError::MetadataInvalid(s);
        let init: Signed<Root> =
            serde_json::from_slice(root_json).map_err(|e| inv(e.to_string()))?;
        validate_root_policy(&init.signed)?;
        let (md, td) = (usb_dir.join("metadata"), usb_dir.join("targets"));
        let mu = Url::from_directory_path(&md).map_err(|()| inv("bad metadata dir".into()))?;
        let tu = Url::from_directory_path(&td).map_err(|()| inv("bad targets dir".into()))?;
        let repo = RepositoryLoader::new(&root_json, mu, tu)
            .expiration_enforcement(ExpirationEnforcement::Safe)
            .load()
            .await
            .map_err(|e| inv(e.to_string()))?;
        let vroot = &repo.root().signed;
        validate_root_policy(vroot)?;
        let ts_ver = repo.timestamp().signed.version.get();
        if ts_ver < min_ts_ver {
            return Err(TufVerifyError::TimestampRollback {
                actual: ts_ver,
                minimum: min_ts_ver,
            });
        }
        let tn = TargetName::new(target_rel).map_err(|e| inv(e.to_string()))?;
        let st = repo
            .targets()
            .signed
            .targets
            .get(&tn)
            .ok_or_else(|| inv("target missing".into()))?;
        let stream = repo
            .read_target(&tn)
            .await
            .map_err(|e| inv(e.to_string()))?;
        let mut stream = std::pin::pin!(stream.ok_or_else(|| inv("empty target".into()))?);
        let mut payload_bytes = Vec::new();
        while let Some(c) = stream.next().await {
            payload_bytes.extend_from_slice(&c.map_err(|e| inv(e.to_string()))?);
        }
        let sha = hex::encode(Sha256::digest(&payload_bytes));
        let signed_sha = hex::encode(st.hashes.sha256.as_ref());
        if (payload_bytes.len() as u64) != st.length || !sha.eq_ignore_ascii_case(&signed_sha) {
            return Err(inv("digest/length mismatch".into()));
        }
        // Fail closed: deleting the file from the USB copy must not bypass revocation.
        let raw = fs::read(md.join("revocations.json")).map_err(|e| {
            TufVerifyError::RevocationsInvalid(format!("signed revocations.json: {e}"))
        })?;
        verify_revocations(&raw, vroot, &sha)?;
        Ok(VerifiedAfpkgRelease {
            target_name: target_rel.to_owned(),
            afpkg_sha256: sha,
            payload_bytes,
            verified_root_version: vroot.version.get(),
            verified_timestamp_version: ts_ver,
        })
    }
}

fn verify_revocations(raw: &[u8], root: &Root, sha: &str) -> Result<(), TufVerifyError> {
    let re = TufVerifyError::RevocationsInvalid;
    let env: SignedRevocations = serde_json::from_slice(raw).map_err(|e| re(e.to_string()))?;
    let canon = canonicalize_jcs_bytes(&env.signed).map_err(|e| re(e.to_string()))?;
    let mut keys = BTreeMap::new();
    for rt in [RoleType::Root, RoleType::Targets] {
        if let Some(role) = root.roles.get(&rt) {
            for kid in &role.keyids {
                if let Some(Key::Ed25519 { keyval, .. }) = root.keys.get(kid) {
                    let pk: [u8; 32] = keyval
                        .public
                        .as_ref()
                        .try_into()
                        .map_err(|_| re("bad key".into()))?;
                    keys.insert(
                        hex::encode(kid.as_ref()),
                        VerifyingKey::from_bytes(&pk).map_err(|e| re(e.to_string()))?,
                    );
                }
            }
        }
    }
    let mut seen_sig_keyids = BTreeSet::new();
    for s in &env.signatures {
        if !seen_sig_keyids.insert(s.keyid.as_str()) {
            return Err(re("duplicate keyid signature in revocations.json".into()));
        }
    }
    let ok = env.signatures.iter().any(|s| {
        let arr = hex::decode(&s.sig)
            .ok()
            .and_then(|b| <[u8; 64]>::try_from(b).ok());
        keys.get(&s.keyid)
            .zip(arr)
            .is_some_and(|(k, a)| k.verify(&canon, &Signature::from_bytes(&a)).is_ok())
    });
    if !ok {
        return Err(re("unverified revocations.json".into()));
    }
    if let Some(e) = env
        .signed
        .revoked
        .iter()
        .find(|r| r.afpkg_sha256.eq_ignore_ascii_case(sha))
    {
        return Err(TufVerifyError::ReleaseRevoked {
            module_id: e.module_id.clone(),
            afpkg_sha256: e.afpkg_sha256.clone(),
            reason: e.reason.clone(),
        });
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use jiff::Timestamp;
    use serde_json::{Value, from_str};

    fn mk_key(seed: u8) -> Result<(SigningKey, String, String), Box<dyn std::error::Error>> {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let pub_hex = hex::encode(sk.verifying_key().to_bytes());
        let kj = format!(
            r#"{{"keytype":"ed25519","keyval":{{"public":"{pub_hex}"}},"scheme":"ed25519"}}"#
        );
        let id = hex::encode(Sha256::digest(kj.as_bytes()));
        Ok((sk, id, kj))
    }

    fn sign_str(
        json_str: &str,
        ks: &[&(SigningKey, String, String)],
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let val: Value = from_str(json_str)?;
        let canon = canonicalize_jcs_bytes(&val)?;
        let sigs: Vec<_> = ks
            .iter()
            .map(|(sk, id, _)| {
                format!(
                    r#"{{"keyid":"{id}","sig":"{}"}}"#,
                    hex::encode(sk.sign(&canon).to_bytes())
                )
            })
            .collect();
        let env = format!(
            r#"{{"signatures":[{}],"signed":{}}}"#,
            sigs.join(","),
            std::str::from_utf8(&canon)?
        );
        Ok(env.into_bytes())
    }

    pub(crate) fn build_airgap_usb(
        dir: &Path,
        tgt: &str,
        body: &[u8],
        thr: u64,
        rev: &[(&str, &str)],
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let (md, td) = (dir.join("metadata"), dir.join("targets"));
        fs::create_dir_all(&md)?;
        fs::create_dir_all(&td)?;
        let (r1, r2, r3, tg, sn, ts) = (
            mk_key(1)?,
            mk_key(2)?,
            mk_key(3)?,
            mk_key(4)?,
            mk_key(5)?,
            mk_key(6)?,
        );
        let exp = Timestamp::from_second(Timestamp::now().as_second() + 86_400 * 30)?;
        let kmap: Vec<_> = [&r1, &r2, &r3, &tg, &sn, &ts]
            .into_iter()
            .map(|(_, i, j)| format!(r#""{i}":{j}"#))
            .collect();
        let root_s = format!(
            r#"{{"_type":"root","consistent_snapshot":false,"expires":"{exp}","keys":{{{}}},"roles":{{"root":{{"keyids":["{}","{}","{}"],"threshold":{thr}}},"snapshot":{{"keyids":["{}"],"threshold":1}},"targets":{{"keyids":["{}"],"threshold":1}},"timestamp":{{"keyids":["{}"],"threshold":1}}}},"spec_version":"1.0.0","version":1}}"#,
            kmap.join(","),
            r1.1,
            r2.1,
            r3.1,
            sn.1,
            tg.1,
            ts.1
        );
        let root_b = sign_str(&root_s, &[&r1, &r2])?;
        let sha = hex::encode(Sha256::digest(body));
        let tg_b = sign_str(
            &format!(
                r#"{{"_type":"targets","expires":"{exp}","spec_version":"1.0.0","targets":{{"{tgt}":{{"hashes":{{"sha256":"{sha}"}},"length":{}}}}},"version":1}}"#,
                body.len()
            ),
            &[&tg],
        )?;
        let sn_b = sign_str(
            &format!(
                r#"{{"_type":"snapshot","expires":"{exp}","meta":{{"targets.json":{{"hashes":{{"sha256":"{}"}},"length":{},"version":1}}}},"spec_version":"1.0.0","version":1}}"#,
                hex::encode(Sha256::digest(&tg_b)),
                tg_b.len()
            ),
            &[&sn],
        )?;
        let ts_b = sign_str(
            &format!(
                r#"{{"_type":"timestamp","expires":"{exp}","meta":{{"snapshot.json":{{"hashes":{{"sha256":"{}"}},"length":{},"version":1}}}},"spec_version":"1.0.0","version":1}}"#,
                hex::encode(Sha256::digest(&sn_b)),
                sn_b.len()
            ),
            &[&ts],
        )?;
        let rdoc = RevocationsDocument {
            version: 1,
            revoked: rev
                .iter()
                .map(|(m, s)| RevocationEntry {
                    module_id: (*m).into(),
                    afpkg_sha256: (*s).into(),
                    reason: "SECURITY_REVOKED".into(),
                })
                .collect(),
        };
        let rsig = hex::encode(tg.0.sign(&canonicalize_jcs_bytes(&rdoc)?).to_bytes());
        let rev_b = canonicalize_jcs_bytes(&SignedRevocations {
            signed: rdoc,
            signatures: vec![RevocationSignature {
                keyid: tg.1,
                sig: rsig,
            }],
        })?;
        fs::write(td.join(tgt), body)?;
        for (f, b) in [
            ("1.root.json", &root_b),
            ("targets.json", &tg_b),
            ("snapshot.json", &sn_b),
            ("timestamp.json", &ts_b),
            ("revocations.json", &rev_b),
        ] {
            fs::write(md.join(f), b)?;
        }
        Ok(root_b)
    }

    #[test]
    fn duplicate_keyid_and_duplicate_pubkey_in_root_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let root_b = build_airgap_usb(tmp.path(), "pkg.afpkg", b"ok", 2, &[])?;
        let mut parsed: Signed<Root> = serde_json::from_slice(&root_b)?;
        assert!(validate_root_policy(&parsed.signed).is_ok());

        // Duplicate keyid inside root role keyids list must be rejected.
        let dup_id = parsed.signed.roles[&RoleType::Root].keyids[0].clone();
        if let Some(r) = parsed.signed.roles.get_mut(&RoleType::Root) {
            r.keyids.push(dup_id);
        }
        assert!(matches!(
            validate_root_policy(&parsed.signed),
            Err(TufVerifyError::RootPolicyRejected(_))
        ));

        // Duplicate Ed25519 public key bytes registered under two different keyids must be rejected.
        let mut parsed2: Signed<Root> = serde_json::from_slice(&root_b)?;
        let mut ids = parsed2.signed.roles[&RoleType::Root].keyids.clone();
        let first_key = parsed2.signed.keys[&ids[0]].clone();
        let second_id = ids.remove(1);
        parsed2.signed.keys.insert(second_id, first_key);
        assert!(matches!(
            validate_root_policy(&parsed2.signed),
            Err(TufVerifyError::RootPolicyRejected(_))
        ));
        Ok(())
    }
}

//! Verify offline TUF metadata against an externally provisioned root and a durable watermark.
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const DAY: i64 = 86_400_000;
pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.tuf_invalid", detail.to_string()).with_status(422)
}
fn rollback() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.tax.tuf_rollback_detected",
        "metadata version or digest regressed",
    )
    .with_status(409)
}
fn timestamp(s: &str) -> Result<i64, ProblemDetails> {
    s.parse::<jiff::Timestamp>()
        .map(|t| t.as_millisecond())
        .map_err(invalid)
}
fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
fn signature(bytes: &[u8]) -> Result<Signature, ProblemDetails> {
    Signature::from_slice(bytes).or_else(|_| {
        let text = std::str::from_utf8(bytes).map_err(invalid)?;
        let decoded = hex::decode(text)
            .or_else(|_| STANDARD.decode(text))
            .or_else(|_| URL_SAFE_NO_PAD.decode(text))
            .map_err(invalid)?;
        Signature::from_slice(&decoded).map_err(invalid)
    })
}
#[derive(Clone, Deserialize, Serialize)]
struct Signed {
    signatures: Vec<Sig>,
    signed: Value,
}
#[derive(Clone, Deserialize, Serialize)]
struct Sig {
    keyid: String,
    sig: String,
}
#[derive(Deserialize)]
struct Header {
    #[serde(rename = "_type")]
    kind: String,
    version: u64,
    expires: String,
}
#[derive(Deserialize)]
struct Key {
    keytype: String,
    scheme: String,
    keyval: KeyValue,
}
#[derive(Deserialize)]
struct KeyValue {
    public: String,
}
#[derive(Deserialize)]
struct Role {
    threshold: usize,
    keyids: BTreeSet<String>,
}
#[derive(Deserialize)]
struct Root {
    roles: BTreeMap<String, Role>,
    keys: BTreeMap<String, Key>,
}
#[derive(Deserialize)]
struct Meta {
    meta: BTreeMap<String, FileMeta>,
}
#[derive(Deserialize)]
struct FileMeta {
    version: u64,
    length: u64,
    hashes: Hashes,
}
#[derive(Deserialize)]
struct Hashes {
    sha256: String,
}
#[derive(Deserialize)]
struct Target {
    #[serde(default)]
    custom: Custom,

    length: u64,
    hashes: Hashes,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Custom {
    publisher_policy: Option<super::evidence::PublisherPolicy>,
    revocation_advisory: Option<Advisory>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Advisory {
    revoked_pack_sha256: String,
}

pub(crate) struct VerifiedTarget {
    pub policy: Option<super::evidence::PublisherPolicy>,
    pub revoked: Option<[u8; 32]>,
    pub version: u64,
    pub expires: i64,
}

#[derive(Deserialize)]
struct Targets {
    targets: BTreeMap<String, Target>,
    delegations: Option<Delegations>,
}
#[derive(Deserialize)]
struct Delegations {
    keys: BTreeMap<String, Key>,
    roles: Vec<DelegatedRole>,
}
#[derive(Deserialize)]
struct DelegatedRole {
    name: String,
    paths: Vec<String>,
    #[serde(flatten)]
    role: Role,
}
#[derive(Deserialize)]
struct Export {
    #[serde(rename = "exportedAtUtc")]
    at: String,
    #[serde(rename = "targetSha256")]
    digest: String,
}

pub use crate::ports::contracts::BundleMetadata;
/// Persist in the same transaction as the successful activation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustState {
    root: String,
    versions: BTreeMap<String, (u64, String)>,
    pub(crate) max_observed_utc: i64,
    #[serde(default)]
    max_exported_utc: i64,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    revoked: BTreeSet<String>,
}

fn read(raw: &str) -> Result<Signed, ProblemDetails> {
    scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    let v: Value = serde_json::from_str(raw).map_err(invalid)?;
    if canonicalize_jcs_bytes(&v).map_err(invalid)? != raw.as_bytes() {
        return Err(invalid("noncanonical role envelope"));
    }
    serde_json::from_value(v).map_err(invalid)
}

fn decode<T: DeserializeOwned>(s: &Signed) -> Result<T, ProblemDetails> {
    serde_json::from_value(s.signed.clone()).map_err(invalid)
}
fn key(k: &Key) -> Result<VerifyingKey, ProblemDetails> {
    if k.keytype != "ed25519" || k.scheme != "ed25519" {
        return Err(invalid("unsupported key"));
    }
    let bytes = hex::decode(&k.keyval.public).map_err(invalid)?;
    VerifyingKey::from_bytes(&bytes.try_into().map_err(|_| invalid("key length"))?).map_err(invalid)
}
fn verify(s: &Signed, r: &Role, keys: &BTreeMap<String, Key>) -> Result<(), ProblemDetails> {
    if r.threshold == 0 || r.threshold > r.keyids.len() {
        return Err(invalid("invalid threshold"));
    }
    let bytes = canonicalize_jcs_bytes(&s.signed).map_err(invalid)?;
    let mut valid = BTreeSet::new();
    for sig in &s.signatures {
        if !r.keyids.contains(&sig.keyid) {
            continue;
        }
        let k = key(keys
            .get(&sig.keyid)
            .ok_or_else(|| invalid("missing role key"))?)?;
        if k.verify_strict(&bytes, &signature(sig.sig.as_bytes())?)
            .is_ok()
        {
            valid.insert(k.to_bytes());
        }
    }
    if valid.len() < r.threshold {
        return Err(invalid("role signature threshold"));
    }
    Ok(())
}
impl Root {
    fn role(&self, n: &str) -> Result<&Role, ProblemDetails> {
        self.roles.get(n).ok_or_else(|| invalid("missing role"))
    }
    fn checked(s: &Signed) -> Result<Self, ProblemDetails> {
        let r: Self = decode(s)?;
        let policy = r.role("root")?;
        if policy.threshold != 2 || policy.keyids.len() != 3 {
            return Err(invalid("root must be two of three"));
        }
        verify(s, policy, &r.keys)?;
        Ok(r)
    }
}
fn check_link(
    parent: &Signed,
    name: &str,
    raw: &str,
    child: &Signed,
) -> Result<(), ProblemDetails> {
    let p: Meta = decode(parent)?;
    let m = p
        .meta
        .get(name)
        .ok_or_else(|| invalid("missing role link"))?;
    if m.version != decode::<Header>(child)?.version
        || Some(m.length) != u64::try_from(raw.len()).ok()
        || m.hashes.sha256 != sha(raw.as_bytes())
    {
        return Err(invalid("role length, version or hash mismatch"));
    }
    Ok(())
}

impl TrustState {
    pub(crate) fn ends_at_current_root(&self, metadata: &BundleMetadata) -> bool {
        metadata.roots.last() == Some(&self.root)
    }

    /// Initialize solely from an operator-provisioned root.
    pub fn from_anchor(root: &str) -> Result<Self, ProblemDetails> {
        let s = read(root)?;
        Root::checked(&s)?;
        if decode::<Header>(&s)?.kind != "root" {
            return Err(invalid("invalid root type"));
        }
        Ok(Self {
            root: root.into(),
            versions: BTreeMap::new(),
            max_observed_utc: 0,
            max_exported_utc: 0,
            revoked: BTreeSet::new(),
        })
    }

    fn observe(
        &mut self,
        role: &str,
        kind: &str,
        s: &Signed,
        at: i64,
        days: i64,
    ) -> Result<(), ProblemDetails> {
        let h: Header = decode(s)?;
        let expiry = timestamp(&h.expires)?;
        if h.kind != kind
            || h.version == 0
            || expiry <= at
            || expiry.saturating_sub(at) > days * DAY
        {
            return Err(invalid("role type, version or lifetime"));
        }
        let digest = sha(&canonicalize_jcs_bytes(&s.signed).map_err(invalid)?);
        if self
            .versions
            .get(role)
            .is_some_and(|(v, d)| h.version < *v || h.version == *v && *d != digest)
        {
            return Err(rollback());
        }
        self.versions.insert(role.into(), (h.version, digest));
        Ok(())
    }
    /// Return the successor trust state after the entire chain, archive, manifest, and export verify.
    #[expect(
        clippy::too_many_arguments,
        reason = "Signed artifacts and the trusted local clock are distinct inputs"
    )]
    pub fn verify(
        &self,
        b: &BundleMetadata,
        at_ms: i64,
        session_elapsed_ms: u64,
        name: &str,
        archive: &[u8],
        manifest: &[u8],
        sig: &[u8],
    ) -> Result<Self, ProblemDetails> {
        self.verify_target(b, at_ms, session_elapsed_ms, name, archive, manifest, sig)
            .map(|(next, _)| next)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Same independent signed artifacts as verify"
    )]
    pub(crate) fn verify_target(
        &self,
        b: &BundleMetadata,
        at_ms: i64,
        session_elapsed_ms: u64,
        name: &str,
        archive: &[u8],
        manifest: &[u8],
        sig: &[u8],
    ) -> Result<(Self, VerifiedTarget), ProblemDetails> {
        let mut next = self.clone();
        let lower = self
            .max_observed_utc
            .checked_add(i64::try_from(session_elapsed_ms).map_err(invalid)?)
            .ok_or_else(rollback)?;
        if at_ms < lower {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                "trusted time regressed",
            )
            .with_status(403));
        }
        let mut root = read(&self.root)?;
        let mut keys = Root::checked(&root)?;
        for raw in &b.roots {
            let replacement = read(raw)?;
            if decode::<Header>(&replacement)?.version
                != decode::<Header>(&root)?
                    .version
                    .checked_add(1)
                    .ok_or_else(rollback)?
            {
                return Err(rollback());
            }
            verify(&replacement, keys.role("root")?, &keys.keys)?;
            keys = Root::checked(&replacement)?;
            root = replacement;
            next.root = raw.clone();
        }
        next.observe("root", "root", &root, at_ms, 365)?;
        let export = read(&b.export)?;
        verify(&export, keys.role("targets")?, &keys.keys)?;
        let export: Export = decode(&export)?;
        let at = timestamp(&export.at)?;
        if at < self.max_exported_utc {
            return Err(rollback());
        }
        next.max_exported_utc = at;
        let digest = sha(archive);
        if export.digest != digest || !(0..=90 * DAY).contains(&at_ms.saturating_sub(at)) {
            return Err(invalid("export age or digest"));
        }
        let ts = read(&b.timestamp)?;
        let snapshot = read(&b.snapshot)?;
        let targets = read(&b.targets)?;
        for (role, signed, clock, days) in [
            ("timestamp", &ts, at, 3),
            ("snapshot", &snapshot, at, 14),
            ("targets", &targets, at_ms, 90),
        ] {
            verify(signed, keys.role(role)?, &keys.keys)?;
            next.observe(role, role, signed, clock, days)?;
        }
        check_link(&ts, "snapshot.json", &b.snapshot, &snapshot)?;
        check_link(&snapshot, "targets.json", &b.targets, &targets)?;
        let mut header: Header = decode(&targets)?;
        let mut catalog: Targets = decode(&targets)?;
        let (role, public) = if let Some((id, raw)) = &b.delegated {
            let d = catalog
                .delegations
                .take()
                .ok_or_else(|| invalid("missing delegation"))?;
            let auth = d
                .roles
                .into_iter()
                .find(|r| {
                    r.name == *id
                        && r.paths.iter().any(|p| {
                            p == name || p.strip_suffix('*').is_some_and(|s| name.starts_with(s))
                        })
                })
                .ok_or_else(|| invalid("target outside delegation"))?;
            if keys.roles.contains_key(id) {
                return Err(invalid("reserved role name"));
            }
            let s = read(raw)?;
            check_link(&snapshot, &format!("{id}.json"), raw, &s)?;
            verify(&s, &auth.role, &d.keys)?;
            next.observe(id, "targets", &s, at_ms, 90)?;
            header = decode(&s)?;
            catalog = decode(&s)?;
            (auth.role.keyids, d.keys)
        } else {
            (keys.role("targets")?.keyids.clone(), keys.keys)
        };
        let target = catalog
            .targets
            .remove(name)
            .ok_or_else(|| invalid("target absent"))?;
        if target.hashes.sha256 != digest
            || Some(target.length) != u64::try_from(archive.len()).ok()
        {
            return Err(invalid("target length or digest mismatch"));
        }
        let sig = signature(sig)?;
        if !role
            .iter()
            .filter_map(|id| public.get(id))
            .any(|k| key(k).is_ok_and(|k| k.verify_strict(manifest, &sig).is_ok()))
        {
            return Err(invalid("manifest signature"));
        }
        next.max_observed_utc = at_ms;
        let revoked = if let Some(advisory) = target.custom.revocation_advisory {
            let hash = advisory.revoked_pack_sha256;
            let mut bytes = [0; 32];
            hex::decode_to_slice(&hash, &mut bytes).map_err(invalid)?;
            if hex::encode(bytes) != hash {
                return Err(invalid("noncanonical revoked digest"));
            }
            next.revoked.insert(hash);
            Some(bytes)
        } else {
            None
        };
        if next.revoked.contains(&digest) {
            return Err(invalid("revoked target"));
        }
        Ok((
            next,
            VerifiedTarget {
                policy: target.custom.publisher_policy,
                revoked,
                version: header.version,
                expires: timestamp(&header.expires)?,
            },
        ))
    }
}

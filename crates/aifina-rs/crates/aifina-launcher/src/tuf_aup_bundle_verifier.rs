//! 4-role PureEdDSA Ed25519 TUF `.aup` bundle verifier (`ADR-006`, `v2/07 §5`).
//!
//! Backed by `tough >= 0.24.0` with [`ExpirationEnforcement::Safe`] (closing
//! `CVE-2025-2885..2888` and `CVE-2026-6966..6968`) plus strict AiFina fail-closed policies:
//! - `root` threshold `>= 2` (2-of-3 Ed25519 minimum; supports `root` rotation `N -> N+1`).
//! - PureEdDSA Ed25519 keys only (no weak RSA/ECDSA root keys).
//! - Online `timestamp` TTL `<= 24 h` (or monotonic `timestamp.version` in Air-Gap mode).
//! - Anti-downgrade checked strictly against SIGNED `targets.custom.version`.
//! - Exact `sizeBytes` + SHA-256 verification during download into `create_new` staging file.
//! - Anti-Zip-Slip & symlink audit STRICTLY BEFORE extracting into `Slot B`.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TUF_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

use aifina_core::canonicalize_jcs_bytes;
use futures_util::StreamExt;
use jiff::Timestamp;
use sha2::{Digest, Sha256};
use tough::schema::key::Key;
use tough::schema::{RoleType, Root, Signed};
use tough::{ExpirationEnforcement, RepositoryLoader, TargetName};
use url::Url;

/// Maximum permitted online `timestamp` metadata TTL (`24 hours`, `ADR-006`).
pub const MAX_ONLINE_TIMESTAMP_TTL_SECS: i64 = 24 * 60 * 60;

/// Minimum required `root` role signature threshold (`>= 2-of-3`, `ADR-006`).
pub const MIN_ROOT_SIGNATURE_THRESHOLD: u64 = 2;

/// Minimum required distinct `root` role keys (`>= 3` for 2-of-3 minimum, rejecting 2-of-2).
pub const MIN_ROOT_KEY_COUNT: usize = 3;

/// Persistent TUF trust metadata (`tuf_state.jcs.json`) retaining accepted root & timestamp
/// versions across launcher restarts for online and air-gap rollback protection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TufTrustState {
    /// Highest verified TUF `root` metadata version pinned on disk inside `tuf_state.jcs.json`.
    pub pinned_root_version: u64,
    /// Lowercase hex SHA-256 of the atomically co-persisted pinned root JSON bytes.
    pub pinned_root_sha256_hex: String,
    /// Highest verified TUF `timestamp` metadata version accepted so far (monotonic across restarts).
    pub last_seen_timestamp_version: u64,
    /// Last verified target SemVer version (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_verified_target_version: Option<String>,
}

/// Single-file atomic on-disk envelope binding [`TufTrustState`] and its exact pinned root JSON
/// document together (`M1`: root metadata and its SHA-256 can never disagree across any crash).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTufTrustStore {
    state: TufTrustState,
    pinned_root_json: String,
}

/// Single-file persistent TUF trust store rooted at `<state_dir>/tuf_state.jcs.json`.
/// Persists both the pinned root JSON and monotonic state atomically in one file (write temp +
/// fsync + atomic rename/link) so trust rotation can never leave a mismatched root/hash pair.
pub struct TufTrustStore {
    state_dir: PathBuf,
}

impl TufTrustStore {
    /// Opens a [`TufTrustStore`] rooted at `state_dir`.
    #[must_use]
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
        }
    }

    /// Path to the single atomic trust store file `<state_dir>/tuf_state.jcs.json`.
    #[must_use]
    pub fn state_path(&self) -> PathBuf {
        self.state_dir.join("tuf_state.jcs.json")
    }

    /// Returns `true` if a trust root has already been pinned in `state_dir`.
    #[must_use]
    pub fn is_pinned(&self) -> bool {
        self.state_path().symlink_metadata().is_ok()
    }

    /// Pins an initial TUF root metadata document strictly ONCE (refuses to overwrite an existing
    /// trust root). Enforces the full 4-role PureEdDSA Ed25519 + 2-of-3 root policy and commits
    /// both the pinned root and its state atomically in one file.
    pub fn pin_initial_root(
        &self,
        initial_root_json: &[u8],
    ) -> Result<TufTrustState, TufVerifyError> {
        if self.is_pinned() {
            return Err(TufVerifyError::RootPolicyRejected(
                "trust root already pinned in state_dir; refusing trust root replacement".into(),
            ));
        }
        let root_str = std::str::from_utf8(initial_root_json).map_err(|e| {
            TufVerifyError::MetadataInvalid(format!("initial root JSON is not valid UTF-8: {e}"))
        })?;
        let parsed: Signed<Root> = serde_json::from_slice(initial_root_json).map_err(|e| {
            TufVerifyError::MetadataInvalid(format!("invalid initial root JSON: {e}"))
        })?;
        validate_tuf_root_policy(&parsed.signed)?;

        fs::create_dir_all(&self.state_dir)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

        let root_sha256 = hex::encode(Sha256::digest(initial_root_json));
        let state = TufTrustState {
            pinned_root_version: parsed.signed.version.get(),
            pinned_root_sha256_hex: root_sha256,
            last_seen_timestamp_version: 0,
            last_verified_target_version: None,
        };
        let persisted = PersistedTufTrustStore {
            state: state.clone(),
            pinned_root_json: root_str.to_owned(),
        };
        let envelope_bytes = canonicalize_jcs_bytes(&persisted)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        write_new_exclusive_atomic(&self.state_path(), &envelope_bytes)?;
        Ok(state)
    }

    /// Loads the atomically co-persisted pinned trust root bytes and [`TufTrustState`], verifying
    /// SHA-256 tamper-evidence and the full 4-role Ed25519 + 2-of-3 policy.
    pub fn load_pinned(&self) -> Result<(Vec<u8>, TufTrustState), TufVerifyError> {
        let store_bytes = fs::read(self.state_path()).map_err(|e| {
            TufVerifyError::RootPolicyRejected(format!(
                "TUF trust root not pinned (run `init-trust` first): {e}"
            ))
        })?;
        let persisted: PersistedTufTrustStore =
            serde_json::from_slice(&store_bytes).map_err(|e| {
                TufVerifyError::MetadataInvalid(format!("corrupt tuf_state.jcs.json: {e}"))
            })?;
        let root_bytes = persisted.pinned_root_json.into_bytes();
        let actual_sha = hex::encode(Sha256::digest(&root_bytes));
        if actual_sha != persisted.state.pinned_root_sha256_hex {
            return Err(TufVerifyError::RootPolicyRejected(
                "pinned root SHA-256 mismatch inside tuf_state.jcs.json".into(),
            ));
        }
        let parsed: Signed<Root> = serde_json::from_slice(&root_bytes).map_err(|e| {
            TufVerifyError::MetadataInvalid(format!("corrupt pinned root JSON: {e}"))
        })?;
        validate_tuf_root_policy(&parsed.signed)?;
        if parsed.signed.version.get() != persisted.state.pinned_root_version {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "pinned root version {} != state {}",
                parsed.signed.version.get(),
                persisted.state.pinned_root_version
            )));
        }
        Ok((root_bytes, persisted.state))
    }

    /// Atomically advances and persists the verified rotated root metadata and monotonic timestamp
    /// version in ONE single-file write (`temp + fsync + rename + dir fsync`) after a verified TUF
    /// fetch, guaranteeing root metadata and its hash can never diverge across a crash.
    pub fn record_verified_bundle(
        &self,
        bundle: &VerifiedAupBundle,
    ) -> Result<TufTrustState, TufVerifyError> {
        let (_prev_root, prev_state) = self.load_pinned()?;
        if bundle.verified_root_version < prev_state.pinned_root_version {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "root version regression: {} < {}",
                bundle.verified_root_version, prev_state.pinned_root_version
            )));
        }
        if bundle.verified_timestamp_version < prev_state.last_seen_timestamp_version {
            return Err(TufVerifyError::TimestampPolicyRejected(format!(
                "timestamp version regression: {} < {}",
                bundle.verified_timestamp_version, prev_state.last_seen_timestamp_version
            )));
        }
        let new_root_str = std::str::from_utf8(&bundle.verified_root_json).map_err(|e| {
            TufVerifyError::MetadataInvalid(format!("rotated root JSON is not valid UTF-8: {e}"))
        })?;
        let parsed_new_root: Signed<Root> = serde_json::from_slice(&bundle.verified_root_json)
            .map_err(|e| {
                TufVerifyError::MetadataInvalid(format!("invalid rotated root JSON: {e}"))
            })?;
        validate_tuf_root_policy(&parsed_new_root.signed)?;
        if parsed_new_root.signed.version.get() != bundle.verified_root_version {
            return Err(TufVerifyError::RootPolicyRejected(
                "rotated root JSON version mismatch".into(),
            ));
        }

        let new_root_sha = hex::encode(Sha256::digest(&bundle.verified_root_json));
        let new_state = TufTrustState {
            pinned_root_version: bundle.verified_root_version,
            pinned_root_sha256_hex: new_root_sha,
            last_seen_timestamp_version: bundle.verified_timestamp_version,
            last_verified_target_version: Some(bundle.target_version.clone()),
        };
        let persisted = PersistedTufTrustStore {
            state: new_state.clone(),
            pinned_root_json: new_root_str.to_owned(),
        };
        let envelope_bytes = canonicalize_jcs_bytes(&persisted)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        write_atomic_bytes(&self.state_path(), &envelope_bytes)?;
        Ok(new_state)
    }
}

fn unique_tmp_path(dest: &Path) -> PathBuf {
    let n = TUF_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("tuf_state.jcs.json");
    dest.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

fn write_new_exclusive_atomic(dest: &Path, bytes: &[u8]) -> Result<(), TufVerifyError> {
    if let Some(parent) = dest.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    }
    let tmp = unique_tmp_path(dest);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(TufVerifyError::MetadataInvalid(e.to_string()));
        }
    }
    match fs::hard_link(&tmp, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            return Err(TufVerifyError::RootPolicyRejected(
                "trust root already pinned in state_dir; refusing trust root replacement".into(),
            ));
        }
        Err(e) if e.kind() == ErrorKind::Unsupported => {
            let _ = fs::remove_file(&tmp);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)
                .map_err(|err| {
                    if err.kind() == ErrorKind::AlreadyExists {
                        TufVerifyError::RootPolicyRejected(
                            "trust root already pinned in state_dir; refusing trust root replacement"
                                .into(),
                        )
                    } else {
                        TufVerifyError::MetadataInvalid(err.to_string())
                    }
                })?;
            f.write_all(bytes)
                .and_then(|()| f.sync_all())
                .map_err(|err| TufVerifyError::MetadataInvalid(err.to_string()))?;
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(TufVerifyError::MetadataInvalid(e.to_string()));
        }
    }
    #[cfg(unix)]
    if let Some(parent) = dest.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn write_atomic_bytes(dest: &Path, bytes: &[u8]) -> Result<(), TufVerifyError> {
    if let Some(parent) = dest.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    }
    let tmp = unique_tmp_path(dest);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(TufVerifyError::MetadataInvalid(e.to_string()));
        }
    }
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        TufVerifyError::MetadataInvalid(e.to_string())
    })?;
    #[cfg(unix)]
    if let Some(parent) = dest.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Validates AiFina's strict TUF cryptographic policy across ALL 4 roles (`root`, `timestamp`,
/// `snapshot`, `targets`):
/// - `root` MUST have `threshold >= 2` AND `>= 3` distinct keyids (`2-of-3` minimum, no `2-of-2`).
/// - ALL 4 mandatory roles MUST exist with `distinct_keyids >= threshold >= 1`.
/// - EVERY key referenced by ANY of the 4 roles AND EVERY key in `root.keys` MUST be PureEdDSA
///   `Ed25519` (no RSA/ECDSA/weak algorithms in any role).
pub fn validate_tuf_root_policy(root_signed: &Root) -> Result<(), TufVerifyError> {
    for (key_id, key) in &root_signed.keys {
        if !matches!(key, Key::Ed25519 { .. }) {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "non-Ed25519 key '{key_id:?}' forbidden in TUF root keys map"
            )));
        }
    }

    for role_type in [
        RoleType::Root,
        RoleType::Timestamp,
        RoleType::Snapshot,
        RoleType::Targets,
    ] {
        let role = root_signed.roles.get(&role_type).ok_or_else(|| {
            TufVerifyError::RootPolicyRejected(format!(
                "mandatory TUF role '{role_type:?}' missing"
            ))
        })?;
        let distinct_keyids: BTreeSet<_> = role.keyids.iter().collect();
        let threshold = role.threshold.get();
        if threshold < 1 {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "role '{role_type:?}' threshold must be >= 1"
            )));
        }
        if role_type == RoleType::Root {
            if threshold < MIN_ROOT_SIGNATURE_THRESHOLD {
                return Err(TufVerifyError::RootPolicyRejected(format!(
                    "root threshold {threshold} < minimum {MIN_ROOT_SIGNATURE_THRESHOLD}"
                )));
            }
            if distinct_keyids.len() < MIN_ROOT_KEY_COUNT {
                return Err(TufVerifyError::RootPolicyRejected(format!(
                    "root distinct keyids count {} < minimum {MIN_ROOT_KEY_COUNT} (2-of-3 required)",
                    distinct_keyids.len()
                )));
            }
        }
        if (distinct_keyids.len() as u64) < threshold {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "role '{role_type:?}' distinct keyids {} < threshold {threshold}",
                distinct_keyids.len()
            )));
        }
        for key_id in &role.keyids {
            let key = root_signed.keys.get(key_id).ok_or_else(|| {
                TufVerifyError::RootPolicyRejected(format!(
                    "role '{role_type:?}' keyid '{key_id:?}' missing in keys map"
                ))
            })?;
            if !matches!(key, Key::Ed25519 { .. }) {
                return Err(TufVerifyError::RootPolicyRejected(format!(
                    "role '{role_type:?}' key '{key_id:?}' must be PureEdDSA Ed25519"
                )));
            }
        }
    }
    Ok(())
}

/// Timestamp freshness enforcement mode for TUF verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TufClockMode {
    /// Online update: `timestamp.expires` MUST be valid and `<= 24 hours` from now.
    Online {
        /// Maximum TTL in seconds (hard-capped at [`MAX_ONLINE_TIMESTAMP_TTL_SECS`]).
        max_ttl_secs: i64,
    },
    /// Air-Gap offline update: enforces monotonic `timestamp.version >= last_seen_timestamp_version`
    /// while still enforcing `ExpirationEnforcement::Safe` (never expired).
    AirGap {
        /// Highest previously accepted `timestamp.version`.
        last_seen_timestamp_version: u64,
    },
}

/// Metadata returned for a cryptographically verified `.aup` update bundle.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VerifiedAupBundle {
    /// Target relative path inside TUF `targets` metadata.
    pub target_name: String,
    /// Verified signed SemVer version from `targets.custom.version`.
    pub target_version: String,
    /// Lowercase hex SHA-256 of the downloaded `.aup` archive.
    pub sha256_hex: String,
    /// Exact byte size matching signed `targets.length`.
    pub size_bytes: u64,
    /// Verified TUF `root` metadata version (supports `N -> N+1` rotation).
    pub verified_root_version: u64,
    /// Canonical JCS bytes of the verified (potentially rotated) TUF `root` metadata for pinning.
    pub verified_root_json: Vec<u8>,
    /// Verified TUF `timestamp` metadata version.
    pub verified_timestamp_version: u64,
    /// Path to the verified staging `.aup` archive on disk.
    pub bundle_path: PathBuf,
}

/// Fail-closed errors returned during 4-role TUF verification.
#[derive(Debug, thiserror::Error)]
pub enum TufVerifyError {
    /// TUF metadata, signatures, threshold, or expiration failed verification.
    #[error("aifina.tuf.signature_invalid: {0}")]
    MetadataInvalid(String),
    /// Candidate version is `<= current_version` or does not match signed `targets.custom.version`.
    #[error("aifina.tuf.downgrade_rejected: current={current}, candidate={candidate}")]
    DowngradeRejected {
        /// Currently active SemVer version.
        current: String,
        /// Rejected candidate SemVer version.
        candidate: String,
    },
    /// Zip-Slip path traversal or symlink detected inside `.aup` archive BEFORE extraction.
    #[error("aifina.tuf.zip_slip_detected: entry={0}")]
    ZipSlipDetected(String),
    /// Actual target byte length did not match signed `targets.length`.
    #[error("aifina.tuf.size_mismatch: expected={expected}, actual={actual}")]
    SizeMismatch {
        /// Signed byte length in `targets.json`.
        expected: u64,
        /// Actual byte length read.
        actual: u64,
    },
    /// Re-hashed staging `.aup` archive digest did not match the TUF-verified SHA-256 (`B3`).
    #[error("aifina.tuf.digest_mismatch: expected={expected}, actual={actual}")]
    DigestMismatch {
        /// Expected lowercase hex SHA-256 recorded at TUF verification time.
        expected: String,
        /// Actual SHA-256 computed from the opened archive descriptor at extraction time.
        actual: String,
    },
    /// Root threshold `< 2` or non-Ed25519 root key policy violation.
    #[error("aifina.tuf.root_policy_rejected: {0}")]
    RootPolicyRejected(String),
    /// Timestamp TTL exceeded 24h online policy or regressed monotonically in Air-Gap mode.
    #[error("aifina.tuf.timestamp_policy_rejected: {0}")]
    TimestampPolicyRejected(String),
}

/// Verifies the 4-role PureEdDSA Ed25519 TUF chain (`root >= 2-of-3` with `N -> N+1` rotation,
/// `timestamp`, `snapshot`, `targets`), downloads the `.aup` bundle into `staging_file`, and
/// audits all ZIP entries against Zip-Slip STRICTLY BEFORE any extraction into `Slot B`.
#[allow(clippy::too_many_arguments)]
pub async fn verify_and_fetch_aup(
    embedded_root_json: &[u8],
    metadata_base_url: Url,
    targets_base_url: Url,
    target_rel_path: &str,
    current_semver: &semver::Version,
    candidate_semver: &semver::Version,
    staging_file: &Path,
    clock_mode: TufClockMode,
) -> Result<VerifiedAupBundle, TufVerifyError> {
    if candidate_semver <= current_semver {
        return Err(TufVerifyError::DowngradeRejected {
            current: current_semver.to_string(),
            candidate: candidate_semver.to_string(),
        });
    }

    // Pre-validate initial pinned root metadata before handing to `tough`.
    let initial_root: Signed<Root> = serde_json::from_slice(embedded_root_json)
        .map_err(|e| TufVerifyError::MetadataInvalid(format!("invalid pinned root JSON: {e}")))?;
    validate_tuf_root_policy(&initial_root.signed)?;

    let repo = RepositoryLoader::new(&embedded_root_json, metadata_base_url, targets_base_url)
        .expiration_enforcement(ExpirationEnforcement::Safe)
        .load()
        .await
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    // Policy 1: Enforce PureEdDSA Ed25519 across ALL 4 roles and `root >= 2-of-3` on final rotated root.
    let root_signed = &repo.root().signed;
    validate_tuf_root_policy(root_signed)?;
    let verified_root_json = canonicalize_jcs_bytes(repo.root())
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    // Policy 2: Enforce online `timestamp` TTL <= 24h or Air-Gap monotonic version.
    let ts_signed = &repo.timestamp().signed;
    let verified_timestamp_version = ts_signed.version.get();
    match clock_mode {
        TufClockMode::Online { max_ttl_secs } => {
            let hard_ttl = max_ttl_secs.clamp(1, MAX_ONLINE_TIMESTAMP_TTL_SECS);
            let now = Timestamp::now();
            let remaining = ts_signed.expires.as_second() - now.as_second();
            if remaining <= 0 {
                return Err(TufVerifyError::TimestampPolicyRejected(
                    "timestamp metadata expired".into(),
                ));
            }
            if remaining > hard_ttl {
                return Err(TufVerifyError::TimestampPolicyRejected(format!(
                    "timestamp TTL {remaining}s exceeds hard online cap {hard_ttl}s"
                )));
            }
        }
        TufClockMode::AirGap {
            last_seen_timestamp_version,
        } => {
            if verified_timestamp_version < last_seen_timestamp_version {
                return Err(TufVerifyError::TimestampPolicyRejected(format!(
                    "air-gap timestamp version regression: {verified_timestamp_version} < {last_seen_timestamp_version}"
                )));
            }
        }
    }

    let target_name = TargetName::new(target_rel_path)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    let signed_target = repo
        .targets()
        .signed
        .targets
        .get(&target_name)
        .ok_or_else(|| {
            TufVerifyError::MetadataInvalid("target missing in signed targets".into())
        })?;
    let expected_len = signed_target.length;

    // Anti-downgrade strictly against SIGNED `targets.custom.version`.
    let signed_version = signed_target
        .custom
        .get("version")
        .and_then(|v| v.as_str())
        .and_then(|s| semver::Version::parse(s).ok())
        .ok_or_else(|| {
            TufVerifyError::MetadataInvalid("signed targets.custom.version missing".into())
        })?;
    if &signed_version != candidate_semver || signed_version <= *current_semver {
        return Err(TufVerifyError::DowngradeRejected {
            current: current_semver.to_string(),
            candidate: signed_version.to_string(),
        });
    }

    let stream = repo
        .read_target(&target_name)
        .await
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?
        .ok_or_else(|| TufVerifyError::MetadataInvalid("target stream empty".into()))?;
    let mut stream = std::pin::pin!(stream);

    if let Some(parent) = staging_file.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    }
    let tmp_staging = unique_tmp_path(staging_file);
    let mut out = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&tmp_staging)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => {
                drop(out);
                let _ = fs::remove_file(&tmp_staging);
                return Err(TufVerifyError::MetadataInvalid(e.to_string()));
            }
        };
        hasher.update(&bytes);
        if let Err(e) = out.write_all(&bytes) {
            drop(out);
            let _ = fs::remove_file(&tmp_staging);
            return Err(TufVerifyError::MetadataInvalid(e.to_string()));
        }
        written = written.saturating_add(bytes.len() as u64);
    }
    if let Err(e) = out.sync_all() {
        drop(out);
        let _ = fs::remove_file(&tmp_staging);
        return Err(TufVerifyError::MetadataInvalid(e.to_string()));
    }

    if written != expected_len {
        drop(out);
        let _ = fs::remove_file(&tmp_staging);
        return Err(TufVerifyError::SizeMismatch {
            expected: expected_len,
            actual: written,
        });
    }

    let actual_sha256_hex = hex::encode(hasher.finalize());
    let signed_sha256_hex = hex::encode(signed_target.hashes.sha256.as_ref());
    if !actual_sha256_hex.eq_ignore_ascii_case(&signed_sha256_hex) {
        drop(out);
        let _ = fs::remove_file(&tmp_staging);
        return Err(TufVerifyError::DigestMismatch {
            expected: signed_sha256_hex,
            actual: actual_sha256_hex,
        });
    }

    // Anti-Zip-Slip audit on the exact open file descriptor STRICTLY BEFORE publishing staging_file.
    if let Err(e) = out.seek(SeekFrom::Start(0)) {
        drop(out);
        let _ = fs::remove_file(&tmp_staging);
        return Err(TufVerifyError::MetadataInvalid(e.to_string()));
    }
    if let Err(err) = audit_archive_reader_no_zip_slip(&mut out) {
        drop(out);
        let _ = fs::remove_file(&tmp_staging);
        return Err(err);
    }
    drop(out);

    fs::rename(&tmp_staging, staging_file).map_err(|e| {
        let _ = fs::remove_file(&tmp_staging);
        TufVerifyError::MetadataInvalid(e.to_string())
    })?;
    #[cfg(unix)]
    if let Some(parent) = staging_file.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }

    Ok(VerifiedAupBundle {
        target_name: target_rel_path.to_owned(),
        target_version: signed_version.to_string(),
        sha256_hex: actual_sha256_hex,
        size_bytes: written,
        verified_root_version: root_signed.version.get(),
        verified_root_json,
        verified_timestamp_version,
        bundle_path: staging_file.to_path_buf(),
    })
}

/// Audits every entry in a ZIP `.aup` bundle from an already-opened seekable reader against
/// Zip-Slip traversal, symlinks, backslashes, NUL bytes, and absolute paths strictly before
/// extraction (eliminating open-then-reopen TOCTOU races).
pub fn audit_archive_reader_no_zip_slip<R: Read + Seek>(reader: R) -> Result<(), TufVerifyError> {
    let mut zip =
        zip::ZipArchive::new(reader).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        let raw_name = entry
            .name()
            .map_err(|e| TufVerifyError::ZipSlipDetected(e.to_string()))?
            .into_owned();
        if entry.is_symlink()
            || entry.enclosed_name().is_none()
            || raw_name.contains('\\')
            || raw_name.contains('\0')
        {
            return Err(TufVerifyError::ZipSlipDetected(raw_name));
        }
        let p = Path::new(&raw_name);
        if p.is_absolute()
            || p.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(TufVerifyError::ZipSlipDetected(raw_name));
        }
    }
    Ok(())
}

/// Audits every entry in a ZIP `.aup` bundle against Zip-Slip traversal, symlinks, backslashes,
/// NUL bytes, and absolute paths strictly before extraction.
pub fn audit_archive_paths_no_zip_slip(archive_path: &Path) -> Result<(), TufVerifyError> {
    let file =
        File::open(archive_path).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    audit_archive_reader_no_zip_slip(file)
}

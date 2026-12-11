use super::*;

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

pub(super) fn unique_tmp_path(dest: &Path) -> PathBuf {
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
    let mut seen_pubkeys = BTreeSet::new();
    for (key_id, key) in &root_signed.keys {
        let Key::Ed25519 { keyval, .. } = key else {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "non-Ed25519 key '{key_id:?}' forbidden in TUF root keys map"
            )));
        };
        if !seen_pubkeys.insert(keyval.public.as_ref().to_vec()) {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "duplicate Ed25519 public key material detected at key '{key_id:?}'"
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
        if distinct_keyids.len() != role.keyids.len() {
            return Err(TufVerifyError::RootPolicyRejected(format!(
                "role '{role_type:?}' contains duplicate keyid entries"
            )));
        }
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

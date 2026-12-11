use super::*;

// ============================================================================
// External Retention Keyring Port Adapter (152-FZ Crypto-Shredding Outside DB & Backups)
// ============================================================================

#[derive(Serialize, Deserialize)]
enum KeyringVersion {
    #[serde(rename = "aifina.retention-keyring.v1")]
    V1,
}

#[derive(Serialize, Deserialize)]
struct RetentionKeyringDocument {
    format_version: KeyringVersion,
    buckets: BTreeMap<String, String>,
    #[serde(default)]
    subject_slots: BTreeMap<String, String>,
    #[serde(default)]
    revoked_slots: BTreeSet<String>,
}

impl Drop for RetentionKeyringDocument {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        for v in self.buckets.values_mut() {
            v.zeroize();
        }
        for v in self.subject_slots.values_mut() {
            v.zeroize();
        }
    }
}

fn keyring_entry_matches_subject_slot(canonical_key: &str, slot: &SubjectKeySlotRef) -> bool {
    let mut parts = canonical_key.splitn(4, ':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(org), Some(_bucket), Some(subject), Some(key_slot)) => {
            org == slot.org_id && subject == slot.subject_id && key_slot == slot.key_slot
        }
        _ => false,
    }
}

/// File-backed external retention keyring residing strictly OUTSIDE the database directory.
///
/// Implements [`aifina_ports::ExternalRetentionKeyringPort`] with BOTH quarterly bucket keys
/// (`KEK_org_ret_<YYYYQn>`) AND per-subject-slot custody secrets + permanent revocation list,
/// ensuring individual subject destruction invalidates historical wrapped DEKs across backups
/// without affecting any other subject sharing the same quarterly bucket.
pub struct FileExternalRetentionKeyring {
    keyring_path: PathBuf,
}

impl FileExternalRetentionKeyring {
    /// Opens or initializes an external retention keyring at `keyring_path`, rejecting any path
    /// that falls inside `db_dir` (`ADR-005`).
    pub fn open_outside_db_dir(
        keyring_path: PathBuf,
        db_dir: &Path,
    ) -> Result<Self, KeystoreError> {
        let canon_db = fs::canonicalize(db_dir).unwrap_or_else(|_| db_dir.to_path_buf());
        let parent = keyring_path
            .parent()
            .ok_or_else(|| KeystoreError::Io("retention keyring has no parent dir".to_owned()))?;
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| KeystoreError::Io(e.to_string()))?;
        }
        let canon_parent =
            fs::canonicalize(parent).map_err(|e| KeystoreError::Io(e.to_string()))?;
        if canon_parent.starts_with(&canon_db) {
            return Err(KeystoreError::RetentionKeyringInsideDbDir);
        }
        Ok(Self { keyring_path })
    }

    /// Returns the filesystem path of the external retention keyring file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.keyring_path
    }

    /// Encrypts PII bytes under `bucket_id` using `XChaCha20-Poly1305` (24-byte nonce || ct).
    pub fn encrypt_pii(&self, bucket_id: &str, plaintext: &[u8]) -> Result<Vec<u8>, KeystoreError> {
        let key = self
            .get_or_create_bucket_key(bucket_id)
            .map_err(map_keyring_err)?;
        let nonce = random_nonce_24()?;
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key[..]));
        let aad = format!("aifina.pii.retention:{bucket_id}:v1");
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| KeystoreError::AadOrAuthFailed)?;
        let mut out = Vec::with_capacity(24 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypts PII bytes encrypted under `bucket_id`; fails once [`Self::shred_bucket`] is called.
    pub fn decrypt_pii(
        &self,
        bucket_id: &str,
        blob: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeystoreError> {
        if blob.len() < 24 + 16 {
            return Err(KeystoreError::CorruptedPayload);
        }
        let key = self.get_bucket_key(bucket_id).map_err(map_keyring_err)?;
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key[..]));
        let aad = format!("aifina.pii.retention:{bucket_id}:v1");
        let pt = cipher
            .decrypt(
                XNonce::from_slice(&blob[..24]),
                Payload {
                    msg: &blob[24..],
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| KeystoreError::AadOrAuthFailed)?;
        Ok(Zeroizing::new(pt))
    }

    // Lock a stable sibling: saving replaces the document inode. Opening a separate
    // handle for each operation serializes both threads and other server processes.
    fn lock_document(&self) -> Result<File, RetentionKeyringError> {
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.keyring_path.with_added_extension("lock"))
            .map_err(keyring_io)?;
        lock.lock().map_err(keyring_io)?;
        Ok(lock)
    }

    fn load_doc(&self) -> Result<RetentionKeyringDocument, RetentionKeyringError> {
        let bytes = match fs::read(&self.keyring_path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RetentionKeyringDocument {
                    format_version: KeyringVersion::V1,
                    buckets: BTreeMap::new(),
                    subject_slots: BTreeMap::new(),
                    revoked_slots: BTreeSet::new(),
                });
            }
            Err(e) => return Err(keyring_io(e)),
        };
        serde_json::from_slice(&bytes).map_err(|_| RetentionKeyringError::CorruptedPayload)
    }

    fn save_doc(&self, doc: &RetentionKeyringDocument) -> Result<(), RetentionKeyringError> {
        // The canonical document holds every key as hex, so the buffer is wiped on drop.
        let jcs = Zeroizing::new(
            canonicalize_jcs_bytes(doc).map_err(|e| RetentionKeyringError::Io(e.to_string()))?,
        );
        let parent = self
            .keyring_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(keyring_io)?;
        tmp.write_all(&jcs).map_err(keyring_io)?;
        tmp.as_file().sync_all().map_err(keyring_io)?;
        tmp.persist(&self.keyring_path)
            .map_err(|e| keyring_io(e.error))?;
        // A revocation must survive power loss as well as an ordinary restart.
        #[cfg(unix)]
        File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(keyring_io)?;
        Ok(())
    }
}

fn keyring_io(e: std::io::Error) -> RetentionKeyringError {
    RetentionKeyringError::Io(e.to_string())
}

fn map_keyring_err(err: RetentionKeyringError) -> KeystoreError {
    match err {
        RetentionKeyringError::BucketShredded(b) => KeystoreError::RetentionBucketShredded(b),
        RetentionKeyringError::SubjectSlotRevoked(s) => KeystoreError::RetentionBucketShredded(s),
        RetentionKeyringError::SubjectSlotMissing(s) => KeystoreError::RetentionBucketShredded(s),
        RetentionKeyringError::AadOrAuthFailed => KeystoreError::AadOrAuthFailed,
        RetentionKeyringError::CorruptedPayload => KeystoreError::CorruptedPayload,
        RetentionKeyringError::KeyringInsideDbDir => KeystoreError::RetentionKeyringInsideDbDir,
        RetentionKeyringError::RngFailure(s) => KeystoreError::RngFailure(s),
        RetentionKeyringError::Io(s) => KeystoreError::Io(s),
    }
}

fn decode_key_32(hex_key: &str) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
    let decoded =
        Zeroizing::new(hex::decode(hex_key).map_err(|_| RetentionKeyringError::CorruptedPayload)?);
    if decoded.len() != 32 {
        return Err(RetentionKeyringError::CorruptedPayload);
    }
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&decoded);
    Ok(key)
}

fn derive_effective_slot_kek(
    bucket_key: &[u8; 32],
    slot_secret: &[u8; 32],
    slot: &SubjectKeySlotRef,
) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(bucket_key);
    ikm[32..].copy_from_slice(slot_secret);
    let canonical = slot.canonical_id();
    let hk = Hkdf::<Sha256>::new(Some(canonical.as_bytes()), &ikm[..]);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(b"aifina.pii.external_slot_kek.v1", okm.as_mut())
        .map_err(|_| RetentionKeyringError::CorruptedPayload)?;
    Ok(okm)
}

impl ExternalRetentionKeyringPort for FileExternalRetentionKeyring {
    fn get_or_create_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let mut doc = self.load_doc()?;
        if let Some(hex_key) = doc.buckets.get(bucket_id) {
            return decode_key_32(hex_key);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(key.as_mut())
            .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
        doc.buckets
            .insert(bucket_id.to_owned(), hex::encode(key.as_slice()));
        self.save_doc(&doc)?;
        Ok(key)
    }

    fn get_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let doc = self.load_doc()?;
        let hex_key = doc
            .buckets
            .get(bucket_id)
            .ok_or_else(|| RetentionKeyringError::BucketShredded(bucket_id.to_owned()))?;
        decode_key_32(hex_key)
    }

    fn shred_bucket(&self, bucket_id: &str) -> Result<(), RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let mut doc = self.load_doc()?;
        let _ = doc.buckets.remove(bucket_id);
        self.save_doc(&doc)
    }

    fn get_or_create_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let mut doc = self.load_doc()?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        if doc.revoked_slots.contains(&canonical) || doc.revoked_slots.contains(&identity) {
            return Err(RetentionKeyringError::SubjectSlotRevoked(canonical));
        }
        let bucket_key_name = slot.org_bucket_key();
        let mut dirty = false;
        let bucket_key = if let Some(hex_key) = doc.buckets.get(&bucket_key_name) {
            decode_key_32(hex_key)?
        } else {
            let mut k = Zeroizing::new([0u8; 32]);
            getrandom::fill(k.as_mut())
                .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
            doc.buckets
                .insert(bucket_key_name, hex::encode(k.as_slice()));
            dirty = true;
            k
        };
        let slot_secret = if let Some(hex_secret) = doc.subject_slots.get(&canonical) {
            decode_key_32(hex_secret)?
        } else {
            let mut s = Zeroizing::new([0u8; 32]);
            getrandom::fill(s.as_mut())
                .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
            doc.subject_slots
                .insert(canonical, hex::encode(s.as_slice()));
            dirty = true;
            s
        };
        if dirty {
            self.save_doc(&doc)?;
        }
        derive_effective_slot_kek(&bucket_key, &slot_secret, slot)
    }

    fn get_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let doc = self.load_doc()?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        if doc.revoked_slots.contains(&canonical) || doc.revoked_slots.contains(&identity) {
            return Err(RetentionKeyringError::SubjectSlotRevoked(canonical));
        }
        let bucket_key_name = slot.org_bucket_key();
        let bucket_hex = doc
            .buckets
            .get(&bucket_key_name)
            .ok_or(RetentionKeyringError::BucketShredded(bucket_key_name))?;
        let slot_hex = doc
            .subject_slots
            .get(&canonical)
            .ok_or(RetentionKeyringError::SubjectSlotMissing(canonical))?;
        let bucket_key = decode_key_32(bucket_hex)?;
        let slot_secret = decode_key_32(slot_hex)?;
        derive_effective_slot_kek(&bucket_key, &slot_secret, slot)
    }

    fn revoke_subject_slot(&self, slot: &SubjectKeySlotRef) -> Result<(), RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let mut doc = self.load_doc()?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        // Blocker 5 invariant: remove EVERY historical/pre-rotation bucket secret for
        // `(org_id, subject_id, key_slot)` without disturbing any other subject in those buckets!
        let matching_keys: Vec<String> = doc
            .subject_slots
            .keys()
            .filter(|k| keyring_entry_matches_subject_slot(k, slot))
            .cloned()
            .collect();
        for k in matching_keys {
            if let Some(mut old) = doc.subject_slots.remove(&k) {
                use zeroize::Zeroize as _;
                old.zeroize();
            }
        }
        doc.revoked_slots.insert(canonical);
        doc.revoked_slots.insert(identity);
        self.save_doc(&doc)
    }

    fn is_subject_slot_revoked(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<bool, RetentionKeyringError> {
        let _guard = self.lock_document()?;
        let doc = self.load_doc()?;
        Ok(doc.revoked_slots.contains(&slot.canonical_id())
            || doc.revoked_slots.contains(&slot.subject_slot_identity()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keyring_version_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retention.keyring");
        let ring =
            FileExternalRetentionKeyring::open_outside_db_dir(path.clone(), &dir.path().join("db"))
                .unwrap();
        let bytes = br#"{"format_version":"aifina.retention-keyring.v2","buckets":{}}"#;
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            ring.get_or_create_bucket_key("2026Q4"),
            Err(RetentionKeyringError::CorruptedPayload)
        ));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn independent_keyrings_preserve_concurrent_bucket_updates() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let path = dir.path().join("retention.keyring");
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let callers: Vec<_> = (0..8)
                .map(|id| {
                    let keyring =
                        FileExternalRetentionKeyring::open_outside_db_dir(path.clone(), &db)
                            .unwrap();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let bucket = format!("bucket-{id}");
                        barrier.wait();
                        let key = keyring.get_or_create_bucket_key(&bucket).unwrap();
                        (bucket, key)
                    })
                })
                .collect();
            let reader =
                FileExternalRetentionKeyring::open_outside_db_dir(path.clone(), &db).unwrap();
            for caller in callers {
                let (bucket, key) = caller.join().unwrap();
                assert_eq!(*reader.get_bucket_key(&bucket).unwrap(), *key);
            }
        });
    }

    #[test]
    fn saved_keyring_is_private_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("db");
        let keyring_path = dir.path().join("keys").join("retention.keyring");
        let keyring =
            FileExternalRetentionKeyring::open_outside_db_dir(keyring_path.clone(), &db_dir)
                .unwrap();
        let first = keyring.get_or_create_bucket_key("2026Q4").unwrap();
        assert_eq!(*first, *keyring.get_bucket_key("2026Q4").unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&keyring_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(!keyring_path.with_extension("keyring.tmp").exists());
        keyring.shred_bucket("2026Q4").unwrap();
        assert!(keyring.get_bucket_key("2026Q4").is_err());
    }
}

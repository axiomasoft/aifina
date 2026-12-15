//! End-to-end integration tests for `aifina-launcher` (4-role PureEdDSA Ed25519 TUF `.aup`
//! verification via `tough >= 0.24.0` + `Slot A / Slot B` atomic swap, `409 Busy`, migration
//! rollback, `15 s` watchdog kill + quarantine, and Astra ZPS `update_mode = "managed"`).

#[path = "slot_ab_autoupdate_and_rollback/airgap.rs"]
mod airgap;
#[path = "slot_ab_autoupdate_and_rollback/database_backup.rs"]
mod database_backup;
#[path = "slot_ab_autoupdate_and_rollback/installation_lock.rs"]
mod installation_lock;
#[path = "slot_ab_autoupdate_and_rollback/release_migration.rs"]
mod release_migration;
#[path = "slot_ab_autoupdate_and_rollback/root_rotation.rs"]
mod root_rotation;
#[path = "slot_ab_autoupdate_and_rollback/slot_recovery.rs"]
mod slot_recovery;
#[path = "slot_ab_autoupdate_and_rollback/tuf_rejections.rs"]
mod tuf_rejections;
#[path = "slot_ab_autoupdate_and_rollback/verified_update.rs"]
mod verified_update;
#[path = "slot_ab_autoupdate_and_rollback/watchdog.rs"]
mod watchdog;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aifina_core::canonicalize_jcs_bytes;
use aifina_launcher::slot_ab_coordinator::{
    LauncherError, LauncherUpdateMode, SlotAbCoordinator, SlotId, commit_slot_state_atomic,
    detect_update_mode, load_slot_state, read_current_pointer_slot, switch_current_pointer_atomic,
};
use aifina_launcher::tuf_aup_bundle_verifier::{
    MAX_ONLINE_TIMESTAMP_TTL_SECS, TufClockMode, TufTrustStore, TufVerifyError,
    validate_tuf_root_policy, verify_and_fetch_aup,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_store_sqlite::storage_safety_gate::StorageSafetyGate;
use ed25519_dalek::{Signer, SigningKey};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static LAUNCHER_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> Result<PathBuf, String> {
    let n = LAUNCHER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("aifina_p16_launcher_{label}_{pid}_{n}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn dir_url(dir: &Path) -> Result<Url, String> {
    Url::from_directory_path(dir).map_err(|()| format!("invalid dir url: {}", dir.display()))
}

struct TufEd25519Key {
    signing: SigningKey,
    key_id: String,
    key_json: Value,
}

impl TufEd25519Key {
    fn from_seed(seed: u8) -> Result<Self, String> {
        let signing = SigningKey::from_bytes(&[seed; 32]);
        let pub_hex = hex::encode(signing.verifying_key().to_bytes());
        let key_json = json!({
            "keytype": "ed25519",
            "keyval": { "public": pub_hex },
            "scheme": "ed25519"
        });
        let canon = canonicalize_jcs_bytes(&key_json).map_err(|e| e.to_string())?;
        let key_id = hex::encode(Sha256::digest(&canon));
        Ok(Self {
            signing,
            key_id,
            key_json,
        })
    }
}

fn sign_tuf_role(signed_obj: &Value, signers: &[&TufEd25519Key]) -> Result<Vec<u8>, String> {
    let canon_signed = canonicalize_jcs_bytes(signed_obj).map_err(|e| e.to_string())?;
    let mut signatures = Vec::with_capacity(signers.len());
    for k in signers {
        let sig = k.signing.sign(&canon_signed);
        signatures.push(json!({
            "keyid": k.key_id,
            "sig": hex::encode(sig.to_bytes()),
        }));
    }
    let envelope = json!({
        "signatures": signatures,
        "signed": signed_obj,
    });
    canonicalize_jcs_bytes(&envelope).map_err(|e| e.to_string())
}

struct TufFixture {
    root_dir: PathBuf,
    metadata_dir: PathBuf,
    targets_dir: PathBuf,
    embedded_root_path: PathBuf,
    embedded_root_bytes: Vec<u8>,
}

struct TufBuildOpts<'a> {
    root_threshold: u64,
    root_signer_count: usize,
    rotate_root_to_v2: bool,
    timestamp_expires: Timestamp,
    target_rel_path: &'a str,
    target_version: &'a str,
    target_bytes: &'a [u8],
    override_target_length: Option<u64>,
}

fn build_tuf_repo(label: &str, opts: &TufBuildOpts<'_>) -> Result<TufFixture, String> {
    let root_dir = temp_dir(label)?;
    let metadata_dir = root_dir.join("metadata");
    let targets_dir = root_dir.join("targets");
    fs::create_dir_all(&metadata_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&targets_dir).map_err(|e| e.to_string())?;

    let r1 = TufEd25519Key::from_seed(0x11)?;
    let r2 = TufEd25519Key::from_seed(0x22)?;
    let r3 = TufEd25519Key::from_seed(0x33)?;
    let targets_k = TufEd25519Key::from_seed(0x44)?;
    let snapshot_k = TufEd25519Key::from_seed(0x55)?;
    let timestamp_k = TufEd25519Key::from_seed(0x66)?;

    let future_long = Timestamp::from_second(Timestamp::now().as_second() + 24 * 3600 * 30)
        .map_err(|e| e.to_string())?
        .to_string();

    let mut keys_map = serde_json::Map::new();
    for k in [&r1, &r2, &r3, &targets_k, &snapshot_k, &timestamp_k] {
        keys_map.insert(k.key_id.clone(), k.key_json.clone());
    }

    let make_root_signed = |version: u64| {
        json!({
            "_type": "root",
            "consistent_snapshot": false,
            "expires": future_long,
            "keys": Value::Object(keys_map.clone()),
            "roles": {
                "root": { "keyids": [r1.key_id, r2.key_id, r3.key_id], "threshold": opts.root_threshold },
                "snapshot": { "keyids": [snapshot_k.key_id], "threshold": 1 },
                "targets": { "keyids": [targets_k.key_id], "threshold": 1 },
                "timestamp": { "keyids": [timestamp_k.key_id], "threshold": 1 }
            },
            "spec_version": "1.0.0",
            "version": version
        })
    };

    let all_roots = [&r1, &r2, &r3];
    let active_root_signers = &all_roots[..opts.root_signer_count.min(3)];

    let root_v1_bytes = sign_tuf_role(&make_root_signed(1), active_root_signers)?;
    fs::write(metadata_dir.join("1.root.json"), &root_v1_bytes).map_err(|e| e.to_string())?;
    let embedded_root_path = root_dir.join("embedded_1.root.json");
    fs::write(&embedded_root_path, &root_v1_bytes).map_err(|e| e.to_string())?;

    if opts.rotate_root_to_v2 {
        // Root rotation N -> N+1 signed by 2-of-3 keys.
        let root_v2_bytes = sign_tuf_role(&make_root_signed(2), &[&r2, &r3])?;
        fs::write(metadata_dir.join("2.root.json"), &root_v2_bytes).map_err(|e| e.to_string())?;
    }

    // Write target file.
    let target_disk_path = targets_dir.join(opts.target_rel_path);
    if let Some(parent) = target_disk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&target_disk_path, opts.target_bytes).map_err(|e| e.to_string())?;

    let target_sha256 = hex::encode(Sha256::digest(opts.target_bytes));
    let declared_len = opts
        .override_target_length
        .unwrap_or(opts.target_bytes.len() as u64);

    let targets_signed = json!({
        "_type": "targets",
        "expires": future_long,
        "spec_version": "1.0.0",
        "targets": {
            opts.target_rel_path: {
                "custom": { "version": opts.target_version },
                "hashes": { "sha256": target_sha256 },
                "length": declared_len
            }
        },
        "version": 1
    });
    let targets_bytes = sign_tuf_role(&targets_signed, &[&targets_k])?;
    fs::write(metadata_dir.join("targets.json"), &targets_bytes).map_err(|e| e.to_string())?;

    let targets_meta_sha256 = hex::encode(Sha256::digest(&targets_bytes));
    let snapshot_signed = json!({
        "_type": "snapshot",
        "expires": future_long,
        "meta": {
            "targets.json": {
                "hashes": { "sha256": targets_meta_sha256 },
                "length": targets_bytes.len() as u64,
                "version": 1
            }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let snapshot_bytes = sign_tuf_role(&snapshot_signed, &[&snapshot_k])?;
    fs::write(metadata_dir.join("snapshot.json"), &snapshot_bytes).map_err(|e| e.to_string())?;

    let snapshot_meta_sha256 = hex::encode(Sha256::digest(&snapshot_bytes));
    let ts_exp_sec = Timestamp::from_second(opts.timestamp_expires.as_second())
        .map_err(|e| e.to_string())?
        .to_string();
    let timestamp_signed = json!({
        "_type": "timestamp",
        "expires": ts_exp_sec,
        "meta": {
            "snapshot.json": {
                "hashes": { "sha256": snapshot_meta_sha256 },
                "length": snapshot_bytes.len() as u64,
                "version": 1
            }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let timestamp_bytes = sign_tuf_role(&timestamp_signed, &[&timestamp_k])?;
    fs::write(metadata_dir.join("timestamp.json"), &timestamp_bytes).map_err(|e| e.to_string())?;

    Ok(TufFixture {
        root_dir,
        metadata_dir,
        targets_dir,
        embedded_root_path,
        embedded_root_bytes: root_v1_bytes,
    })
}

fn build_aup_zip(entries: &BTreeMap<&str, (&[u8], u32)>) -> Result<Vec<u8>, String> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        for (name, (data, mode)) in entries {
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(*mode);
            zip.start_file(*name, opts).map_err(|e| e.to_string())?;
            zip.write_all(data).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

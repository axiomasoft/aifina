//! End-to-end integration tests for `aifina-launcher` (4-role PureEdDSA Ed25519 TUF `.aup`
//! verification via `tough >= 0.24.0` + `Slot A / Slot B` atomic swap, `409 Busy`, migration
//! rollback, `15 s` watchdog kill + quarantine, and Astra ZPS `update_mode = "managed"`).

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

#[tokio::test]
async fn tuf_4role_valid_upgrade_v100_to_v110() -> Result<(), String> {
    let script = b"#!/bin/sh
set -e
PIPE=\"\"
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --health-pipe) PIPE=\"$2\"; shift 2 ;;
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'migrated-v1.1.0' > \"$DB\"
printf 'HEALTH_OK' > \"$PIPE\"
exit 0
";
    let aup_bytes = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (script.as_slice(), 0o755),
    )]))?;

    let fixture = build_tuf_repo(
        "valid_upgrade",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: true,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(12),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup_bytes,
            override_target_length: None,
        },
    )?;

    let state_dir = temp_dir("state_valid")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline-v1.0.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    let init = coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;
    assert_eq!(init.active_slot, SlotId::SlotA);

    // Execute real compiled `aifina-launcher` CLI binary end-to-end:
    // 1. Pin initial trust root ONCE via `init-trust`.
    let launcher_bin = env!("CARGO_BIN_EXE_aifina-launcher");
    let init_trust_out = Command::new(launcher_bin)
        .args([
            "init-trust",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        init_trust_out.status.success(),
        "init-trust failed: stderr={}",
        String::from_utf8_lossy(&init_trust_out.stderr)
    );

    // Second `init-trust` MUST fail-closed (cannot replace pinned root).
    let reinit_out = Command::new(launcher_bin)
        .args([
            "init-trust",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        !reinit_out.status.success(),
        "re-pinning trust root must fail-closed"
    );

    // Supplying `--root-json` to `apply-update` MUST be rejected fail-closed.
    let override_out = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
            "--metadata-url",
            dir_url(&fixture.metadata_dir)?.as_str(),
            "--targets-url",
            dir_url(&fixture.targets_dir)?.as_str(),
            "--target",
            "aifina-1.1.0.aup",
            "--candidate-version",
            "1.1.0",
            "--db",
            db_path.to_str().ok_or("non-utf8 db_path")?,
            "--candidate-bin",
            "aifina-app",
            "--watchdog-ms",
            "5000",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        !override_out.status.success(),
        "apply-update MUST reject CLI --root-json override"
    );

    // 2. Apply update strictly against pinned trust root (which rotates v1 -> v2).
    let output = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--metadata-url",
            dir_url(&fixture.metadata_dir)?.as_str(),
            "--targets-url",
            dir_url(&fixture.targets_dir)?.as_str(),
            "--target",
            "aifina-1.1.0.aup",
            "--candidate-version",
            "1.1.0",
            "--db",
            db_path.to_str().ok_or("non-utf8 db_path")?,
            "--candidate-bin",
            "aifina-app",
            "--watchdog-ms",
            "5000",
        ])
        .output()
        .map_err(|e| e.to_string())?;

    assert!(
        output.status.success(),
        "aifina-launcher CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Verify rotated root v2 and timestamp version were persisted across invocations!
    let (_pinned_bytes, persisted_trust) = TufTrustStore::new(&state_dir)
        .load_pinned()
        .map_err(|e| e.to_string())?;
    assert_eq!(persisted_trust.pinned_root_version, 2);
    assert_eq!(persisted_trust.last_seen_timestamp_version, 1);
    assert_eq!(
        persisted_trust.last_verified_target_version.as_deref(),
        Some("1.1.0")
    );

    let final_state = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(final_state.active_slot, SlotId::SlotB);
    assert_eq!(final_state.active_version, "1.1.0");
    assert_eq!(final_state.trial_attempts, 0);
    assert!(final_state.pre_migration_backup_path.is_some());
    assert_eq!(
        fs::read(&db_path).map_err(|e| e.to_string())?,
        b"migrated-v1.1.0"
    );

    let _ = fs::remove_dir_all(&fixture.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn tuf_rejects_1of3_corrupt_expired_downgrade_zipslip() -> Result<(), String> {
    let benign_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (b"#!/bin/sh\nexit 0\n".as_slice(), 0o755),
    )]))?;
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    // (a) 1-of-3 root signatures (threshold=2 but only 1 signature) -> rejected fail-closed.
    {
        let fx = build_tuf_repo(
            "neg_1of3",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 1,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &benign_aup,
                override_target_length: None,
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(res, Err(TufVerifyError::MetadataInvalid(_))));
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (a2) Downgraded root policy threshold = 1 -> RootPolicyRejected.
    {
        let fx = build_tuf_repo(
            "neg_thresh1",
            &TufBuildOpts {
                root_threshold: 1,
                root_signer_count: 1,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &benign_aup,
                override_target_length: None,
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(res, Err(TufVerifyError::RootPolicyRejected(_))));
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (b) 1-byte corruption of `.aup` payload -> rejected BEFORE staging completes.
    {
        let fx = build_tuf_repo(
            "neg_1byte",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 2,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &benign_aup,
                override_target_length: None,
            },
        )?;
        let target_file = fx.targets_dir.join("aifina-1.1.0.aup");
        let mut bytes = fs::read(&target_file).map_err(|e| e.to_string())?;
        bytes[0] ^= 0x01;
        fs::write(&target_file, &bytes).map_err(|e| e.to_string())?;

        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(res.is_err(), "1-byte corrupt .aup MUST fail");
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (c) Wrong `sizeBytes` in signed targets metadata -> rejected fail-closed.
    {
        let fx = build_tuf_repo(
            "neg_size",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 2,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &benign_aup,
                override_target_length: Some((benign_aup.len() as u64) + 17),
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(
            matches!(
                res,
                Err(TufVerifyError::SizeMismatch { .. } | TufVerifyError::MetadataInvalid(_))
            ),
            "wrong sizeBytes MUST fail"
        );
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (d) Expired `timestamp` -> rejected by ExpirationEnforcement::Safe.
    {
        let fx = build_tuf_repo(
            "neg_expired",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 2,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() - SignedDuration::from_hours(1),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &benign_aup,
                override_target_length: None,
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(res, Err(TufVerifyError::MetadataInvalid(_))));
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (e) Downgrade `v1.0.0` (and signed targets.custom.version mismatch) -> DowngradeRejected.
    {
        let fx = build_tuf_repo(
            "neg_downgrade",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 2,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.0.0.aup",
                target_version: "1.0.0",
                target_bytes: &benign_aup,
                override_target_length: None,
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        // Direct downgrade attempt.
        let r1 = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.0.0.aup",
            &v100,
            &v100,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(r1, Err(TufVerifyError::DowngradeRejected { .. })));

        // Caller claims v1.1.0, but signed targets.custom.version is v1.0.0 -> DowngradeRejected!
        let r2 = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.0.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(r2, Err(TufVerifyError::DowngradeRejected { .. })));
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    // (f) Zip-Slip `../evil.sh` inside signed `.aup` -> ZipSlipDetected BEFORE unpacking to Slot B.
    {
        let slip_aup = build_aup_zip(&BTreeMap::from([(
            "../evil.sh",
            (b"#!/bin/sh\necho pwned\n".as_slice(), 0o755),
        )]))?;
        let fx = build_tuf_repo(
            "neg_zipslip",
            &TufBuildOpts {
                root_threshold: 2,
                root_signer_count: 2,
                rotate_root_to_v2: false,
                timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
                target_rel_path: "aifina-1.1.0.aup",
                target_version: "1.1.0",
                target_bytes: &slip_aup,
                override_target_length: None,
            },
        )?;
        let staging = fx.root_dir.join("staging.aup");
        let res = verify_and_fetch_aup(
            &fx.embedded_root_bytes,
            dir_url(&fx.metadata_dir)?,
            dir_url(&fx.targets_dir)?,
            "aifina-1.1.0.aup",
            &v100,
            &v110,
            &staging,
            online_mode,
        )
        .await;
        assert!(matches!(res, Err(TufVerifyError::ZipSlipDetected(_))));
        assert!(
            !staging.exists(),
            "zip-slip staging archive must be deleted"
        );
        assert!(!fx.root_dir.join("evil.sh").exists());
        let _ = fs::remove_dir_all(&fx.root_dir);
    }

    Ok(())
}

#[tokio::test]
async fn slot_ab_409_busy_migration_fail_and_15s_watchdog_rollback() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let v120 = semver::Version::parse("1.2.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("slot_neg")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"good-v1.0.0-db").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_millis(350),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // (a) `409 Busy`: active commands OR active `.aifina.lock` blocks update before touching slots.
    let failing_mig_script = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'CORRUPTED_PARTIAL_MIGRATION' > \"$DB\"
exit 1
";
    let fail_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (failing_mig_script.as_slice(), 0o755),
    )]))?;
    let fx_fail = build_tuf_repo(
        "fail_mig",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &fail_aup,
            override_target_length: None,
        },
    )?;
    let verified_fail = verify_and_fetch_aup(
        &fx_fail.embedded_root_bytes,
        dir_url(&fx_fail.metadata_dir)?,
        dir_url(&fx_fail.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging_fail.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Active command -> 409 Busy.
    let busy_cmd = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 1);
    assert!(matches!(busy_cmd, Err(LauncherError::CoreBusy(_))));

    // Active DB `.aifina.lock` -> 409 Busy.
    {
        let _lock = StorageSafetyGate::check(&db_path, true).map_err(|e| e.to_string())?;
        let busy_lock = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
        assert!(matches!(busy_lock, Err(LauncherError::CoreBusy(_))));
    }

    // (b) Migration failure -> rolls back BOTH Slot A AND DB contents!
    let mig_res = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
    assert!(matches!(mig_res, Err(LauncherError::MigrationFailed(_))));
    assert_eq!(
        fs::read(&db_path).map_err(|e| e.to_string())?,
        b"good-v1.0.0-db",
        "DB MUST be restored from pre-migration backup on migration failure"
    );
    let after_fail = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(after_fail.active_slot, SlotId::SlotA);
    assert_eq!(after_fail.active_version, "1.0.0");

    // (c) Watchdog hang (`sleep 60`) -> forceful SIGKILL within watchdog timeout, after 2 attempts
    // adds `1.2.0` to `quarantine_versions`, rolls back Slot A & DB!
    let hang_script = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'DIRTY_BEFORE_HANG' > \"$DB\"
sleep 60
";
    let hang_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (hang_script.as_slice(), 0o755),
    )]))?;
    let fx_hang = build_tuf_repo(
        "hang_wd",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.2.0.aup",
            target_version: "1.2.0",
            target_bytes: &hang_aup,
            override_target_length: None,
        },
    )?;
    let verified_hang = verify_and_fetch_aup(
        &fx_hang.embedded_root_bytes,
        dir_url(&fx_hang.metadata_dir)?,
        dir_url(&fx_hang.targets_dir)?,
        "aifina-1.2.0.aup",
        &v100,
        &v120,
        &state_dir.join("staging_hang.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    for attempt in 1..=2 {
        let t0 = Instant::now();
        let wd_res = coord.apply_verified_bundle(&verified_hang, &db_path, "aifina-app", 0);
        let elapsed = t0.elapsed();
        assert!(
            matches!(wd_res, Err(LauncherError::WatchdogTimeout(_))),
            "attempt {attempt}: expected WatchdogTimeout, got {wd_res:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "watchdog must kill hanging process promptly without blocking"
        );
        assert_eq!(
            fs::read(&db_path).map_err(|e| e.to_string())?,
            b"good-v1.0.0-db",
            "DB must be restored after watchdog kill"
        );
    }

    let quarantined_state = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(quarantined_state.active_slot, SlotId::SlotA);
    assert!(quarantined_state.quarantine_versions.contains("1.2.0"));

    // 3rd attempt on quarantined version MUST fail immediately with VersionQuarantined.
    let q_res = coord.apply_verified_bundle(&verified_hang, &db_path, "aifina-app", 0);
    assert!(matches!(q_res, Err(LauncherError::VersionQuarantined(_))));

    // (d) Astra Linux ZPS `update_mode = "managed"` -> ManagedOsPackage -> ZERO slot writes!
    let policy_path = state_dir.join("policy.toml");
    fs::write(&policy_path, "update_mode = \"managed\"\n").map_err(|e| e.to_string())?;
    let detected = detect_update_mode(Some(&policy_path));
    assert_eq!(detected, LauncherUpdateMode::ManagedOsPackage);

    let managed_dir = temp_dir("managed_zps")?;
    let managed_coord = SlotAbCoordinator::new(&managed_dir, detected, Duration::from_secs(5));
    let managed_res =
        managed_coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
    assert!(matches!(managed_res, Err(LauncherError::ManagedOsPackage)));
    assert!(
        !managed_dir.join("slots").exists(),
        "ManagedOsPackage mode MUST write zero files to slots"
    );

    let _ = fs::remove_dir_all(&fx_fail.root_dir);
    let _ = fs::remove_dir_all(&fx_hang.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    let _ = fs::remove_dir_all(&managed_dir);
    Ok(())
}

#[tokio::test]
async fn candidate_binary_path_escape_rejected_before_execution() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("bin_escape")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // Create a hostile executable OUTSIDE the slot that writes a marker file if executed.
    let marker = state_dir.join("PWNED_OUTSIDE_SLOT");
    let outside_bin = state_dir.join("outside_evil.sh");
    fs::write(
        &outside_bin,
        format!("#!/bin/sh\necho pwned > '{}'\nexit 0\n", marker.display()),
    )
    .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&outside_bin, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }

    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (b"#!/bin/sh\nexit 0\n".as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "bin_escape_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Absolute path, parent traversal, and non-bundle path MUST all be rejected fail-closed.
    for bad_path in [
        outside_bin.to_string_lossy().as_ref(),
        "../../outside_evil.sh",
        "./aifina-app",
        "nonexistent-not-in-bundle",
    ] {
        let res = coord.apply_verified_bundle(&verified, &db_path, bad_path, 0);
        assert!(
            matches!(res, Err(LauncherError::InvalidCandidateBinaryPath(_))),
            "expected InvalidCandidateBinaryPath for '{bad_path}', got {res:?}"
        );
    }
    assert!(
        !marker.exists(),
        "outside executable MUST NEVER be executed"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn wal_uncheckpointed_rows_preserved_and_migration_wal_cleaned_on_rollback()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("wal_rollback")?;
    let db_path = state_dir.join("ledger.aifina");
    let dek = Zeroizing::new([0x3Cu8; 32]);

    // 1. Create a real encrypted sqlite3mc WAL database with rows committed ONLY in `-wal`
    // (by disabling auto-checkpoint and keeping a reader open while writing, then dropping both
    // without TRUNCATE checkpoint so committed frames remain in `-wal` or by writing after
    // disabling checkpoint on close via SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE / active WAL frames).
    // Even simpler: write rows in WAL mode, open a second RO connection so closing writer cannot
    // auto-checkpoint `-wal`, copy/snapshot state — or simulate an uncheckpointed crash WAL!
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);

    {
        let (writer, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE ledger (id INTEGER PRIMARY KEY, memo TEXT NOT NULL) STRICT;
                 INSERT INTO ledger VALUES (1, 'baseline-checkpointed-row');
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|e| e.to_string())?;

        // Open a read-only connection that holds a snapshot so subsequent writes stay in `-wal`!
        let (reader, _) = open_hardened_connection(
            &db_path,
            &dek,
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        reader
            .execute_batch("BEGIN DEFERRED; SELECT count(*) FROM ledger;")
            .map_err(|e| e.to_string())?;

        // Commit row 2 into `-wal` while `reader` prevents checkpointing into main `.aifina`!
        writer
            .execute_batch("INSERT INTO ledger VALUES (2, 'committed-only-in-wal');")
            .map_err(|e| e.to_string())?;
        assert!(wal_path.exists(), "expected live -wal file with row 2");
        assert!(
            fs::metadata(&wal_path).map_err(|e| e.to_string())?.len() > 0,
            "expected non-empty -wal file"
        );

        // Save exact raw pre-migration DB + WAL bytes as they exist when reader/writer drop
        // without checkpointing (simulating crash/uncheckpointed WAL prior to update).
        let raw_db = fs::read(&db_path).map_err(|e| e.to_string())?;
        let raw_wal = fs::read(&wal_path).map_err(|e| e.to_string())?;
        drop(writer);
        drop(reader);
        // Restore exact uncheckpointed DB + WAL pair onto disk so row 2 resides STRICTLY in `-wal`.
        fs::write(&db_path, &raw_db).map_err(|e| e.to_string())?;
        fs::write(&wal_path, &raw_wal).map_err(|e| e.to_string())?;
    }

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // Failing candidate migration corrupts main DB, overwrites `-wal` with garbage, and creates `-shm`.
    let corrupt_mig = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'BROKEN_DB_MIGRATION' > \"$DB\"
printf 'BROKEN_WAL_MIGRATION' > \"${DB}-wal\"
printf 'BROKEN_SHM_MIGRATION' > \"${DB}-shm\"
exit 1
";
    let fail_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (corrupt_mig.as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "wal_fail_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &fail_aup,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Without DEK, an uncheckpointed encrypted `-wal` MUST be rejected fail-closed as CoreBusy
    // (never creating a split `(db, wal)` backup that could leave a mismatched pair on crash).
    let no_dek_err = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(no_dek_err, Err(LauncherError::CoreBusy(_))),
        "uncheckpointed encrypted -wal without DEK MUST fail-closed with CoreBusy, got {no_dek_err:?}"
    );
    assert!(
        wal_path.exists(),
        "CoreBusy rejection must leave original DB and -wal completely untouched"
    );

    // With DEK provided, launcher runs `PRAGMA wal_checkpoint(TRUNCATE)` under the exclusive lock,
    // creating a single self-contained snapshot (no companion `-wal` backup file needed).
    let mig_err = coord.apply_verified_bundle_with_checkpoint_dek(
        &verified,
        &db_path,
        "aifina-app",
        0,
        Some(&dek),
    );
    assert!(
        matches!(mig_err, Err(LauncherError::MigrationFailed(_))),
        "expected MigrationFailed, got {mig_err:?}"
    );
    assert!(
        !shm_path.exists(),
        "rollback MUST remove stale migration -shm sidecar"
    );
    assert!(
        !wal_path.exists(),
        "rollback from self-contained WAL-truncated snapshot MUST leave ZERO stale -wal sidecar"
    );

    // Reopen restored encrypted sqlite3mc DB: BOTH row 1 and WAL-only row 2 MUST be intact!
    {
        let (reopened, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        let ic: String = reopened
            .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(ic, "ok");
        let row2: String = reopened
            .query_row("SELECT memo FROM ledger WHERE id = 2;", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(
            row2, "committed-only-in-wal",
            "committed row stored only in -wal MUST survive failed migration rollback"
        );
        // Checkpoint cleanly so no `-wal` exists prior to case 2.
        reopened
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&shm_path);

    // Case 2: Pre-migration DB has NO `-wal`, failed migration creates `-wal` + `-shm` -> rollback
    // MUST remove the migration `-wal` and `-shm` so no stray WAL stays beside restored DB!
    let mig_err2 = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(matches!(mig_err2, Err(LauncherError::MigrationFailed(_))));
    assert!(
        !wal_path.exists(),
        "rollback MUST delete migration-created -wal when pre-migration DB had no -wal"
    );
    assert!(
        !shm_path.exists(),
        "rollback MUST delete migration-created -shm"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[test]
fn tuf_root_policy_rejects_2of2_duplicate_keys_and_non_ed25519_delegated_roles()
-> Result<(), String> {
    let r1 = TufEd25519Key::from_seed(0x01)?;
    let r2 = TufEd25519Key::from_seed(0x02)?;
    let r3 = TufEd25519Key::from_seed(0x03)?;
    let ts = TufEd25519Key::from_seed(0x04)?;
    let sn = TufEd25519Key::from_seed(0x05)?;
    let tg = TufEd25519Key::from_seed(0x06)?;
    let expires = Timestamp::from_second(Timestamp::now().as_second() + 86_400)
        .map_err(|e| e.to_string())?
        .to_string();

    // 1. 2-of-2 root (only 2 distinct root keys) MUST be rejected.
    let root_2of2 = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &ts.key_id: ts.key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ts.key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_2of2: tough::schema::Root =
        serde_json::from_value(root_2of2).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_2of2),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    // 2. Duplicate root keyids (`[r1, r2, r2]`) MUST NOT bypass 2-of-3 distinct key requirement.
    let root_dup = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &ts.key_id: ts.key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id, r2.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ts.key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_dup: tough::schema::Root =
        serde_json::from_value(root_dup).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_dup),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    // 3. Non-Ed25519 key (ECDSA) used by timestamp/snapshot/targets MUST be rejected!
    let ecdsa_key_json = json!({
        "keytype": "ecdsa-sha2-nistp256",
        "keyval": {
            "public": "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==\n-----END PUBLIC KEY-----\n"
        },
        "scheme": "ecdsa-sha2-nistp256"
    });
    let parsed_ecdsa_key: tough::schema::key::Key =
        serde_json::from_value(ecdsa_key_json.clone()).map_err(|e| e.to_string())?;
    let ecdsa_key_id = hex::encode(parsed_ecdsa_key.key_id().map_err(|e| e.to_string())?);
    let root_ecdsa_ts = json!({
        "_type": "root",
        "consistent_snapshot": false,
        "expires": expires,
        "keys": {
            &r1.key_id: r1.key_json,
            &r2.key_id: r2.key_json,
            &r3.key_id: r3.key_json,
            &ecdsa_key_id: ecdsa_key_json,
            &sn.key_id: sn.key_json,
            &tg.key_id: tg.key_json
        },
        "roles": {
            "root": { "keyids": [r1.key_id, r2.key_id, r3.key_id], "threshold": 2 },
            "timestamp": { "keyids": [ecdsa_key_id], "threshold": 1 },
            "snapshot": { "keyids": [sn.key_id], "threshold": 1 },
            "targets": { "keyids": [tg.key_id], "threshold": 1 }
        },
        "spec_version": "1.0.0",
        "version": 1
    });
    let parsed_ecdsa: tough::schema::Root =
        serde_json::from_value(root_ecdsa_ts).map_err(|e| e.to_string())?;
    assert!(matches!(
        validate_tuf_root_policy(&parsed_ecdsa),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));
    Ok(())
}

#[tokio::test]
async fn airgap_cli_retains_root_and_timestamp_versions_and_blocks_rollback_across_restarts()
-> Result<(), String> {
    let ok_script = b"#!/bin/sh
set -e
PIPE=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --health-pipe) PIPE=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'HEALTH_OK' > \"$PIPE\"
exit 0
";
    let aup_110 = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (ok_script.as_slice(), 0o755),
    )]))?;

    let root_dir = temp_dir("airgap_cli")?;
    let meta1 = root_dir.join("meta_ts5");
    let meta_rollback = root_dir.join("meta_ts4_rollback");
    let targets_dir = root_dir.join("targets");
    fs::create_dir_all(&meta1).map_err(|e| e.to_string())?;
    fs::create_dir_all(&meta_rollback).map_err(|e| e.to_string())?;
    fs::create_dir_all(&targets_dir).map_err(|e| e.to_string())?;

    let r1 = TufEd25519Key::from_seed(0x11)?;
    let r2 = TufEd25519Key::from_seed(0x22)?;
    let r3 = TufEd25519Key::from_seed(0x33)?;
    let tg_k = TufEd25519Key::from_seed(0x44)?;
    let sn_k = TufEd25519Key::from_seed(0x55)?;
    let ts_k = TufEd25519Key::from_seed(0x66)?;

    let future_long = Timestamp::from_second(Timestamp::now().as_second() + 24 * 3600 * 30)
        .map_err(|e| e.to_string())?
        .to_string();
    let mut keys_map = serde_json::Map::new();
    for k in [&r1, &r2, &r3, &tg_k, &sn_k, &ts_k] {
        keys_map.insert(k.key_id.clone(), k.key_json.clone());
    }
    let root_v1 = sign_tuf_role(
        &json!({
            "_type": "root",
            "consistent_snapshot": false,
            "expires": future_long,
            "keys": Value::Object(keys_map),
            "roles": {
                "root": { "keyids": [r1.key_id, r2.key_id, r3.key_id], "threshold": 2 },
                "snapshot": { "keyids": [sn_k.key_id], "threshold": 1 },
                "targets": { "keyids": [tg_k.key_id], "threshold": 1 },
                "timestamp": { "keyids": [ts_k.key_id], "threshold": 1 }
            },
            "spec_version": "1.0.0",
            "version": 1
        }),
        &[&r1, &r2],
    )?;

    let pinned_root_src = root_dir.join("initial_root.json");
    fs::write(&pinned_root_src, &root_v1).map_err(|e| e.to_string())?;

    let write_repo = |meta_dir: &Path,
                      target_name: &str,
                      target_ver: &str,
                      ts_version: u64|
     -> Result<(), String> {
        fs::write(meta_dir.join("1.root.json"), &root_v1).map_err(|e| e.to_string())?;
        fs::write(targets_dir.join(target_name), &aup_110).map_err(|e| e.to_string())?;
        let target_sha = hex::encode(Sha256::digest(&aup_110));
        let targets_bytes = sign_tuf_role(
            &json!({
                "_type": "targets",
                "expires": future_long,
                "spec_version": "1.0.0",
                "targets": {
                    target_name: {
                        "custom": { "version": target_ver },
                        "hashes": { "sha256": target_sha },
                        "length": aup_110.len() as u64
                    }
                },
                "version": ts_version
            }),
            &[&tg_k],
        )?;
        fs::write(meta_dir.join("targets.json"), &targets_bytes).map_err(|e| e.to_string())?;
        let snap_bytes = sign_tuf_role(
            &json!({
                "_type": "snapshot",
                "expires": future_long,
                "meta": {
                    "targets.json": {
                        "hashes": { "sha256": hex::encode(Sha256::digest(&targets_bytes)) },
                        "length": targets_bytes.len() as u64,
                        "version": ts_version
                    }
                },
                "spec_version": "1.0.0",
                "version": ts_version
            }),
            &[&sn_k],
        )?;
        fs::write(meta_dir.join("snapshot.json"), &snap_bytes).map_err(|e| e.to_string())?;
        let ts_bytes = sign_tuf_role(
            &json!({
                "_type": "timestamp",
                "expires": future_long,
                "meta": {
                    "snapshot.json": {
                        "hashes": { "sha256": hex::encode(Sha256::digest(&snap_bytes)) },
                        "length": snap_bytes.len() as u64,
                        "version": ts_version
                    }
                },
                "spec_version": "1.0.0",
                "version": ts_version
            }),
            &[&ts_k],
        )?;
        fs::write(meta_dir.join("timestamp.json"), &ts_bytes).map_err(|e| e.to_string())?;
        Ok(())
    };

    // Note: `future_long` is 30 days (> 24h online cap), which is valid ONLY in air-gap mode!
    write_repo(&meta1, "aifina-1.1.0.aup", "1.1.0", 5)?;
    write_repo(&meta_rollback, "aifina-1.2.0.aup", "1.2.0", 4)?;

    let state_dir = temp_dir("airgap_state")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"db-v1").map_err(|e| e.to_string())?;
    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    let launcher_bin = env!("CARGO_BIN_EXE_aifina-launcher");
    let pin = Command::new(launcher_bin)
        .args([
            "init-trust",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8")?,
            "--root-json",
            pinned_root_src.to_str().ok_or("non-utf8")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(pin.status.success());

    // First air-gap invocation succeeds with timestamp.version = 5 and persists it!
    let up1 = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8")?,
            "--clock-mode",
            "air-gap",
            "--metadata-url",
            dir_url(&meta1)?.as_str(),
            "--targets-url",
            dir_url(&targets_dir)?.as_str(),
            "--target",
            "aifina-1.1.0.aup",
            "--candidate-version",
            "1.1.0",
            "--db",
            db_path.to_str().ok_or("non-utf8")?,
            "--candidate-bin",
            "aifina-app",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        up1.status.success(),
        "air-gap update 1 failed: {}",
        String::from_utf8_lossy(&up1.stderr)
    );

    // Second air-gap invocation (new process) with regressed timestamp.version = 4 < 5 MUST FAIL!
    let rollback_out = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8")?,
            "--clock-mode",
            "air-gap",
            "--metadata-url",
            dir_url(&meta_rollback)?.as_str(),
            "--targets-url",
            dir_url(&targets_dir)?.as_str(),
            "--target",
            "aifina-1.2.0.aup",
            "--candidate-version",
            "1.2.0",
            "--db",
            db_path.to_str().ok_or("non-utf8")?,
            "--candidate-bin",
            "aifina-app",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        !rollback_out.status.success(),
        "air-gap timestamp rollback (4 < 5) across restarts MUST fail-closed"
    );
    assert!(
        String::from_utf8_lossy(&rollback_out.stderr).contains("timestamp_policy_rejected"),
        "expected timestamp_policy_rejected, got: {}",
        String::from_utf8_lossy(&rollback_out.stderr)
    );

    let _ = fs::remove_dir_all(&root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn crash_between_pointer_switch_and_state_commit_never_wipes_live_slot() -> Result<(), String>
{
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let v120 = semver::Version::parse("1.2.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("crash_reconcile")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"db-v1.1.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    let mut state = coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // Simulate a crash strictly AFTER `switch_current_pointer_atomic` moved `current -> slot_b`
    // and BEFORE `commit_slot_state_atomic` updated `active_slot`:
    let slot_b_dir = coord.slot_dir(SlotId::SlotB);
    let running_sentinel = slot_b_dir.join("RUNNING_V110_BINARY");
    fs::write(&running_sentinel, b"live-v1.1.0").map_err(|e| e.to_string())?;
    state.trial_slot = Some(SlotId::SlotB);
    state.trial_version = Some("1.1.0".to_owned());
    state.trial_attempts = 1;
    commit_slot_state_atomic(&coord.state_file_path(), &state).map_err(|e| e.to_string())?;
    switch_current_pointer_atomic(&state_dir, &slot_b_dir).map_err(|e| e.to_string())?;

    // Now apply v1.2.0: launcher MUST reconcile `current == SlotB`, keep `SlotB` intact,
    // and extract/activate `1.2.0` in `SlotA`!
    let ok_script = b"#!/bin/sh
PIPE=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --health-pipe) PIPE=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'HEALTH_OK' > \"$PIPE\"
exit 0
";
    let aup_120 = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (ok_script.as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "crash_reconcile_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.2.0.aup",
            target_version: "1.2.0",
            target_bytes: &aup_120,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.2.0.aup",
        &v110,
        &v120,
        &state_dir.join("staging.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    let outcome = coord
        .apply_verified_bundle(&verified, &db_path, "aifina-app", 0)
        .map_err(|e| e.to_string())?;
    assert_eq!(outcome.active_slot, SlotId::SlotA);
    assert_eq!(outcome.active_version, "1.2.0");
    assert_eq!(
        read_current_pointer_slot(&state_dir).map_err(|e| e.to_string())?,
        Some(SlotId::SlotA)
    );
    assert_eq!(
        fs::read(&running_sentinel).map_err(|e| e.to_string())?,
        b"live-v1.1.0",
        "previous live SlotB contents MUST NOT have been wiped during extraction!"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn b3_replaced_staging_aup_rejected_by_digest_before_extraction_or_execution()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("b3_toctou")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline-v1.0.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    let marker = state_dir.join("PWNED_TOCTOU");
    let good_script = b"#!/bin/sh\nexit 0\n";
    let good_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (good_script.as_slice(), 0o755),
    )]))?;

    let fx = build_tuf_repo(
        "b3_toctou_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &good_aup,
            override_target_length: None,
        },
    )?;

    let staging = state_dir.join("staging_b3.aup");
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &staging,
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Case 1: Replace staging archive with a hostile `.aup` of a different size.
    let hostile_script = format!("#!/bin/sh\necho pwned > '{}'\nexit 0\n", marker.display());
    let hostile_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (hostile_script.as_bytes(), 0o755),
    )]))?;
    fs::write(&staging, &hostile_aup).map_err(|e| e.to_string())?;
    let err_size = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(
            err_size,
            Err(LauncherError::Tuf(
                TufVerifyError::SizeMismatch { .. } | TufVerifyError::DigestMismatch { .. }
            ))
        ),
        "expected SizeMismatch/DigestMismatch on swapped staging .aup, got {err_size:?}"
    );
    assert!(!marker.exists(), "swapped archive MUST NEVER be executed");

    // Case 2: Replace staging archive with exact-same-length modified bytes (1-byte flip).
    let mut same_len_tampered = good_aup.clone();
    let mid = same_len_tampered.len() / 2;
    same_len_tampered[mid] ^= 0xFF;
    fs::write(&staging, &same_len_tampered).map_err(|e| e.to_string())?;
    let err_digest = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(
            err_digest,
            Err(LauncherError::Tuf(TufVerifyError::DigestMismatch { .. }))
        ),
        "expected DigestMismatch on same-size tampered staging .aup, got {err_digest:?}"
    );
    assert!(!marker.exists());

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn b4_exclusive_lock_held_across_migration_and_plaintext_wal_truncate_rollback()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("b4_lock_and_wal")?;
    let db_path = state_dir.join("plain.sqlite");
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);

    // Create a plaintext SQLite WAL DB with row 2 committed strictly in `-wal`.
    {
        let conn =
            aifina_store_sqlite::rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT NOT NULL) STRICT;
             INSERT INTO items VALUES (1, 'base-row');
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(|e| e.to_string())?;
        let reader = aifina_store_sqlite::rusqlite::Connection::open_with_flags(
            &db_path,
            aifina_store_sqlite::rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| e.to_string())?;
        reader
            .execute_batch("BEGIN DEFERRED; SELECT count(*) FROM items;")
            .map_err(|e| e.to_string())?;
        conn.execute_batch("INSERT INTO items VALUES (2, 'wal-only-row');")
            .map_err(|e| e.to_string())?;
        let raw_db = fs::read(&db_path).map_err(|e| e.to_string())?;
        let raw_wal = fs::read(&wal_path).map_err(|e| e.to_string())?;
        drop(conn);
        drop(reader);
        fs::write(&db_path, &raw_db).map_err(|e| e.to_string())?;
        fs::write(&wal_path, &raw_wal).map_err(|e| e.to_string())?;
    }

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    let started_flag = state_dir.join("mig_started");
    let release_flag = state_dir.join("mig_release");
    let script = format!(
        "#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'started' > '{}'
i=0
while [ ! -f '{}' ] && [ $i -lt 200 ]; do
  sleep 0.02
  i=$((i + 1))
done
printf 'CORRUPTED_BY_MIGRATION' > \"$DB\"
printf 'CORRUPTED_WAL' > \"${{DB}}-wal\"
exit 1
",
        started_flag.display(),
        release_flag.display(),
    );
    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (script.as_bytes(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "b4_lock_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging_b4.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    let state_dir_bg = state_dir.clone();
    let db_path_bg = db_path.clone();
    let verified_bg = verified.clone();
    let handle = std::thread::spawn(move || {
        let c = SlotAbCoordinator::new(
            &state_dir_bg,
            LauncherUpdateMode::SelfManagedSlots,
            Duration::from_secs(5),
        );
        c.apply_verified_bundle(&verified_bg, &db_path_bg, "aifina-app", 0)
    });

    // Wait until candidate migrator is actively running.
    let deadline = Instant::now() + Duration::from_secs(4);
    while !started_flag.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(started_flag.exists(), "migrator should have started");

    // While migrator is running, external writer lock acquisition MUST fail with LockContention!
    let lock_attempt = StorageSafetyGate::check(&db_path, true);
    assert!(
        matches!(
            lock_attempt,
            Err(aifina_store_sqlite::storage_safety_gate::StorageSafetyError::LockContention(_))
        ),
        "B4 invariant: exclusive DB lock MUST stay held across snapshot + trial + migration, got {lock_attempt:?}"
    );

    // Let migrator fail and trigger rollback.
    fs::write(&release_flag, b"go").map_err(|e| e.to_string())?;
    let mig_res = handle
        .join()
        .map_err(|_| "worker thread panicked".to_owned())?;
    assert!(matches!(mig_res, Err(LauncherError::MigrationFailed(_))));

    // After rollback, lock is released, `-wal`/`-shm` are absent, and WAL-only row 2 is intact!
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    let _post_lock = StorageSafetyGate::check(&db_path, true).map_err(|e| e.to_string())?;
    let conn =
        aifina_store_sqlite::rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
    let row2: String = conn
        .query_row("SELECT val FROM items WHERE id = 2;", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(row2, "wal-only-row");

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn m1_tuf_trust_store_is_single_atomic_file_across_root_rotation() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (b"#!/bin/sh\nexit 0\n".as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "m1_single_file_trust",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: true,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;

    let state_dir = temp_dir("m1_trust_state")?;
    let store = TufTrustStore::new(&state_dir);
    let s1 = store
        .pin_initial_root(&fx.embedded_root_bytes)
        .map_err(|e| e.to_string())?;
    assert_eq!(s1.pinned_root_version, 1);

    // M1: Only ONE trust file (`tuf_state.jcs.json`) may exist (no split `tuf_pinned_root.json`).
    assert!(!state_dir.join("tuf_pinned_root.json").exists());
    let entries_v1: Vec<String> = fs::read_dir(&state_dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries_v1, vec!["tuf_state.jcs.json".to_owned()]);

    // Rotate root v1 -> v2 atomically in-place.
    let (pinned_v1, _) = store.load_pinned().map_err(|e| e.to_string())?;
    let verified = verify_and_fetch_aup(
        &pinned_v1,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &fx.root_dir.join("staging_m1.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;
    let s2 = store
        .record_verified_bundle(&verified)
        .map_err(|e| e.to_string())?;
    assert_eq!(s2.pinned_root_version, 2);
    assert!(!state_dir.join("tuf_pinned_root.json").exists());

    let (pinned_v2, loaded_s2) = store.load_pinned().map_err(|e| e.to_string())?;
    assert_eq!(loaded_s2.pinned_root_version, 2);
    assert_eq!(
        hex::encode(Sha256::digest(&pinned_v2)),
        loaded_s2.pinned_root_sha256_hex
    );

    // Tampering with embedded pinnedRootJson inside tuf_state.jcs.json MUST fail closed!
    let raw = fs::read_to_string(store.state_path()).map_err(|e| e.to_string())?;
    let tampered = raw.replacen("\\\"version\\\":2", "\\\"version\\\":1", 1);
    assert_ne!(
        tampered, raw,
        "tamper replacement must modify tuf_state.jcs.json"
    );
    fs::write(store.state_path(), tampered).map_err(|e| e.to_string())?;
    assert!(matches!(
        store.load_pinned(),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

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
    LauncherError, LauncherUpdateMode, SlotAbCoordinator, SlotId, detect_update_mode,
    load_slot_state,
};
use aifina_launcher::tuf_aup_bundle_verifier::{
    MAX_ONLINE_TIMESTAMP_TTL_SECS, TufClockMode, TufVerifyError, verify_and_fetch_aup,
};
use aifina_store_sqlite::storage_safety_gate::StorageSafetyGate;
use ed25519_dalek::{Signer, SigningKey};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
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

    // Execute real compiled `aifina-launcher` CLI binary end-to-end!
    let launcher_bin = env!("CARGO_BIN_EXE_aifina-launcher");
    let output = Command::new(launcher_bin)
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
        output.status.success(),
        "aifina-launcher CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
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

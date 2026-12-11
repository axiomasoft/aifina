use super::*;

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

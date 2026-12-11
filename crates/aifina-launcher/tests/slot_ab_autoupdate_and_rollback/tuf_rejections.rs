use super::*;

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

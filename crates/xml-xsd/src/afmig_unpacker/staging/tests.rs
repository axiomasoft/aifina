use super::*;

#[test]
fn staging_txn_commit_rolls_back_all_published_files_on_mid_commit_failure() -> Result<(), String> {
    let seq = STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_staging_rollback_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let canon_root = fs::canonicalize(&root).map_err(|e| e.to_string())?;

    // Pre-existing file `existing.jsonl` that must be restored verbatim if commit fails on file #3.
    let existing_path = canon_root.join("existing.jsonl");
    fs::write(&existing_path, b"OLD_DATA_V1\n").map_err(|e| e.to_string())?;

    let mut txn = StagingTxn::begin(&canon_root).map_err(|e| e.to_string())?;
    {
        let mut f1 = txn
            .create_temp_file("existing.jsonl")
            .map_err(|e| e.to_string())?;
        f1.write_all(b"NEW_DATA_V2\n").map_err(|e| e.to_string())?;
        let mut f2 = txn
            .create_temp_file("sub/brand_new.jsonl")
            .map_err(|e| e.to_string())?;
        f2.write_all(b"BRAND_NEW\n").map_err(|e| e.to_string())?;
        let mut f3 = txn
            .create_temp_file("third_fails.jsonl")
            .map_err(|e| e.to_string())?;
        f3.write_all(b"THIRD\n").map_err(|e| e.to_string())?;
    }

    // Sabotage the 3rd staged temp file so Phase 1 succeeds on files #1 and #2, then fails on #3!
    let third_temp = txn.staged_pairs[2].0.clone();
    fs::remove_file(&third_temp).map_err(|e| e.to_string())?;

    let err = txn
        .commit()
        .err()
        .ok_or_else(|| "commit must fail when 3rd rename fails".to_owned())?;
    assert!(matches!(err, XmlXsdError::AfmigContainerInvalid(_)));

    // File #1 MUST still contain OLD_DATA_V1 (rolled back from backup), NOT NEW_DATA_V2!
    let restored = fs::read(&existing_path).map_err(|e| e.to_string())?;
    assert_eq!(restored, b"OLD_DATA_V1\n");
    // File #2 and its newly created parent directory MUST be completely gone!
    assert!(!canon_root.join("sub/brand_new.jsonl").exists());
    assert!(!canon_root.join("sub").exists());
    assert!(!canon_root.join("third_fails.jsonl").exists());

    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn staging_txn_rollback_preserves_tmp_dir_backup_when_restore_rename_fails() -> Result<(), String> {
    let base = std::env::temp_dir().join(format!(
        "afmig_rollback_preserve_test_{}_{}",
        std::process::id(),
        STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let orig_dir = base.join("sub");
    fs::create_dir_all(&orig_dir).map_err(|e| e.to_string())?;
    let final_dest = orig_dir.join("data.jsonl");
    let original_payload = b"{\"original\":true}\n";
    fs::write(&final_dest, original_payload).map_err(|e| e.to_string())?;

    let (tmp_dir_path, backup_path) = {
        let mut txn = StagingTxn::begin(&base).map_err(|e| e.to_string())?;
        let backup_dir = txn.tmp_dir.join(".backup");
        fs::create_dir(&backup_dir).map_err(|e| e.to_string())?;
        let bak = backup_dir.join("orig_0.bak");
        fs::rename(&final_dest, &bak).map_err(|e| e.to_string())?;
        // Simulate a non-empty directory occupying `final_dest` so reverse `fs::rename` fails.
        fs::create_dir(&final_dest).map_err(|e| e.to_string())?;
        fs::write(final_dest.join("blocker"), b"x").map_err(|e| e.to_string())?;
        txn.published.push((final_dest.clone(), Some(bak.clone())));

        let saved_tmp = txn.tmp_dir.clone();
        txn.rollback();
        assert!(
            txn.preserve_tmp_dir,
            "rollback must record failure when backup rename fails"
        );
        (saved_tmp, bak)
        // `txn` drops here and calls `rollback()` a second time; backup MUST still survive!
    };

    assert!(
        tmp_dir_path.exists(),
        "tmp_dir with backup must NOT be deleted when rollback rename fails"
    );
    let recovered = fs::read(&backup_path).map_err(|e| e.to_string())?;
    assert_eq!(recovered.as_slice(), original_payload);

    let _ = fs::remove_dir_all(&base);
    Ok(())
}

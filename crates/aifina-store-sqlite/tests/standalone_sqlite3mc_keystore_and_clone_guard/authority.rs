use super::*;

#[test]
fn local_authority_anchor_clone_guard_and_upd_1541_reconciliation() -> Result<(), String> {
    let dir = temp_dir("authority_anchor")?;
    let db_dir = dir.join("db_home");
    let external_dir = dir.join("external_anchor");
    fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&external_dir).map_err(|e| e.to_string())?;

    let signing_key = SigningKey::from_bytes(&[0x5Au8; 32]);
    let verifying_key = signing_key.verifying_key();

    // Seal inside DB directory MUST be rejected fail-closed.
    let bad_seal_path = db_dir.join("seal.jcs");
    let init_payload = AuthoritySealPayload {
        origin_lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        active_lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        expected_writer_epoch: 1,
        high_water_effect_seq: 100,
        high_water_doc_numbers: BTreeMap::from([("UPD_2026".to_owned(), 1500)]),
    };
    assert!(
        LocalAuthorityAnchor::initialize_new(
            bad_seal_path,
            &db_dir,
            init_payload.clone(),
            &signing_key
        )
        .is_err(),
        "seal.jcs inside DB dir must fail"
    );

    let seal_path = external_dir.join("seal.jcs");
    let mut anchor = LocalAuthorityAnchor::initialize_new(
        seal_path.clone(),
        &db_dir,
        init_payload,
        &signing_key,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(anchor.mode(), InstanceWriteMode::ActiveWriter);
    anchor.assert_write_allowed().map_err(|e| e.to_string())?;

    // Advance external seal as primary instance issues УПД №1501..1540.
    anchor
        .record_commit_high_water(
            140,
            &BTreeMap::from([("UPD_2026".to_owned(), 1540)]),
            &signing_key,
        )
        .map_err(|e| e.to_string())?;

    // Now simulate DR restore of an older backup snapshot stuck at УПД №1500 (effect_seq=100).
    let mut restored_local = LocalDbAuthorityState {
        lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        writer_epoch: 1,
        effect_seq: 100,
        doc_numbers: BTreeMap::from([("UPD_2026".to_owned(), 1500)]),
    };
    let mut dr_anchor =
        LocalAuthorityAnchor::load_and_verify(seal_path, &db_dir, verifying_key, &restored_local)
            .map_err(|e| e.to_string())?;
    assert_eq!(dr_anchor.mode(), InstanceWriteMode::ClonedInstanceReadOnly);

    // Writes MUST be rejected with HTTP 423.
    let write_err = dr_anchor
        .assert_write_allowed()
        .err()
        .ok_or_else(|| "expected 423 in CLONED_INSTANCE_READ_ONLY".to_owned())?;
    assert_eq!(write_err.status, 423);

    // Enter FENCED_RECONCILIATION_MODE and reconcile against external УПД №1501–1540.
    dr_anchor
        .enter_fenced_reconciliation()
        .map_err(|e| e.to_string())?;
    assert_eq!(
        dr_anchor.mode(),
        InstanceWriteMode::FencedReconciliationMode
    );
    assert_eq!(
        dr_anchor.assert_write_allowed().err().map(|e| e.status),
        Some(423)
    );

    let next_nums = dr_anchor
        .reconcile_doc_sequences_and_promote(
            &mut restored_local,
            "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            &BTreeMap::from([("UPD_2026".to_owned(), 1540)]),
            &signing_key,
        )
        .map_err(|e| e.to_string())?;

    // Next document number MUST be strictly 1541 and writer mode restored with epoch == 2.
    assert_eq!(next_nums.get("UPD_2026"), Some(&1541));
    assert_eq!(dr_anchor.mode(), InstanceWriteMode::ActiveWriter);
    assert_eq!(dr_anchor.seal().expected_writer_epoch, 2);
    dr_anchor
        .assert_write_allowed()
        .map_err(|e| e.to_string())?;

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

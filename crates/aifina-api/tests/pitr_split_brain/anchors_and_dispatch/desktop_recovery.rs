use super::*;

pub(super) async fn verify_clone_recovery(
    org: &OrgId,
    act: &ActorId,
    token_sk: &SigningKey,
    lin1: &str,
    tmp_dir: &std::path::Path,
) -> Result<(), String> {
    // 3. Desktop OS Keychain `aifina.lineage.<lineage_id>` clone fence + DR recovery
    let desk_dir = tmp_dir.join("desktop_db");
    std::fs::create_dir_all(&desk_dir).map_err(|e| e.to_string())?;
    let desk_sqlite = desk_dir.join("desk.sqlite");
    let conn = rusqlite::Connection::open(&desk_sqlite).map_err(|e| e.to_string())?;
    conn.execute_batch(
        &compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES (?1, ?2, ?2, 1, 0, '0', 0, 'CLEAN', 1000)",
        rusqlite::params![org.as_str(), lin1],
    ).map_err(|e| e.to_string())?;

    let d_seal = tmp_dir.join("desktop_seal").join("seal.jcs");
    let desk_vault = InMemoryOsSecretStore::new();
    let mut anc_ok = LocalAuthorityAnchor::initialize_new_with_keychain(
        d_seal.clone(),
        &desk_dir,
        AuthoritySealPayload {
            origin_lineage_id: lin1.to_owned(),
            active_lineage_id: lin1.to_owned(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: BTreeMap::new(),
        },
        token_sk,
        &desk_vault,
    )
    .map_err(|e| e.to_string())?;
    anc_ok
        .record_commit_high_water_with_keychain(1, &BTreeMap::new(), token_sk, &desk_vault)
        .map_err(|e| e.to_string())?;

    // Copy DB onto another host with EMPTY keychain -> clone detected & fenced ClonedInstanceReadOnly!
    let cloned_vault = InMemoryOsSecretStore::new();
    let mut cloned_anc = LocalAuthorityAnchor::load_and_verify_with_keychain(
        d_seal,
        &desk_dir,
        token_sk.verifying_key(),
        &LocalDbAuthorityState {
            lineage_id: lin1.to_owned(),
            writer_epoch: 1,
            effect_seq: 1,
            doc_numbers: BTreeMap::new(),
        },
        &cloned_vault,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(cloned_anc.mode(), InstanceWriteMode::ClonedInstanceReadOnly);

    // Seed a pending DISPATCHING intent on Desktop SQLite to prove Blocker 9 receipt reconciliation + clearance!
    conn.execute(
        "INSERT INTO sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
         VALUES (?1, 1, 0, 0, 1, 1000)",
        rusqlite::params![org.as_str()],
    )
    .map_err(|e| e.to_string())?;
    let desk_cmd_id = "cmd_01J00000000000000000000777";
    let desk_idem = desktop_external_effect_idempotency_key(lin1, org.as_str(), desk_cmd_id);
    conn.execute(
        "INSERT INTO sys_external_effect_intent
         (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
         VALUES (?1, ?2, ?3, 2, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
        rusqlite::params![org.as_str(), desk_cmd_id, &desk_idem],
    )
    .map_err(|e| e.to_string())?;

    // Promote cloned Desktop node via claim_disaster_recovery_writer_sqlite:
    // First WITHOUT clearance -> MUST fail closed and leave DB in FENCED_RECONCILIATION_MODE (Blocker 9!)
    let lin2 = generate_lineage_uuid_v4().map_err(|e| e.to_string())?;
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecSig<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        reconciled_effect_seq: String,
        recovery_nonce: &'a str,
    }
    let rsig_bytes = aifina_core::canonicalize_jcs_bytes(&RecSig {
        org_id: org.as_str(),
        origin_lineage_id: lin1,
        proposed_active_lineage_id: &lin2,
        reconciled_effect_seq: "2".to_owned(),
        recovery_nonce: "d-nonce",
    })
    .map_err(|e| e.to_string())?;
    let desk_sig_hex = hex::encode(token_sk.sign(&rsig_bytes).to_bytes());
    let desk_hap = HumanActorProof {
        actor_user_id: act.clone(),
        session_id: SessionId::generate(),
        proof_token: "hap_desk".to_owned(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 300,
    };
    let expected_idem_c = desk_idem.clone();
    let no_clr_err = claim_disaster_recovery_writer_sqlite(
        &conn,
        &mut cloned_anc,
        &cloned_vault,
        org.as_str(),
        lin2.clone(),
        &BTreeMap::new(),
        2,
        &desk_hap,
        "d-nonce",
        &desk_sig_hex,
        &token_sk.verifying_key(),
        None,
        move |k| {
            if k == expected_idem_c {
                Ok(Some("desk_rcpt_2".to_owned()))
            } else {
                Ok(None)
            }
        },
        token_sk,
        200_000,
    );
    assert!(
        no_clr_err.is_err(),
        "Desktop DR without SignedReconciliationClearance MUST fail closed"
    );
    let desk_status_after_no_clr: String = conn
        .query_row(
            "SELECT reconciliation_status FROM sys_runtime_lineage WHERE org_id = ?1",
            rusqlite::params![org.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(desk_status_after_no_clr, "FENCED_RECONCILIATION_MODE");
    let desk_intent_state: String = conn
        .query_row(
            "SELECT state FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = ?2",
            rusqlite::params![org.as_str(), desk_cmd_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        desk_intent_state, "SENT_EXTERNAL_RECONCILED",
        "pending DISPATCHING intent MUST be reconciled via external receipt query"
    );

    // Now supply valid owner-signed SqliteSignedReconciliationClearance -> promotes cleanly!
    let desk_clr = SqliteSignedReconciliationClearance::sign(
        org.as_str().to_owned(),
        lin2.clone(),
        2,
        act.as_str().to_owned(),
        200_000,
        token_sk,
    )
    .map_err(|e| e.to_string())?;
    let prom = claim_disaster_recovery_writer_sqlite(
        &conn,
        &mut cloned_anc,
        &cloned_vault,
        org.as_str(),
        lin2.clone(),
        &BTreeMap::new(),
        2,
        &desk_hap,
        "d-nonce",
        &desk_sig_hex,
        &token_sk.verifying_key(),
        Some(&desk_clr),
        |_| Ok(None),
        token_sk,
        200_000,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(prom.origin_lineage_id, lin1);
    assert_eq!(prom.new_active_lineage_id, lin2);
    assert_eq!(prom.promoted_effect_seq, 2);
    Ok(())
}

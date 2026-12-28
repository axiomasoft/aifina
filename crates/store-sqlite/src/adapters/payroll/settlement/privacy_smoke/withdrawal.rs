use super::*;

#[tokio::test]
async fn withdrawal_preserves_archive() -> std::result::Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir_all(&db_dir)?;
    let kr = Arc::new(FileExternalRetentionKeyring::open_outside_db_dir(
        dir.path().join("kr.json"),
        &db_dir,
    )?);
    let cas = Arc::new(LocalVaultCasAdapter::new(
        dir.path().join("cas"),
        [9; 32].into(),
    )?);
    let conn = Connection::open(db_dir.join("vault.db"))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        conn.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    crate::apply_month_close_migration(&conn)?;
    conn.execute_batch(aifina_org::SQLITE_STRICT_PII_VAULT_DDL)?;
    conn.execute_batch("COMMIT;")?;
    let store = Arc::new(SqlitePiiVaultStore::new(conn)?);
    let ctx = TenantCtx {
        tenant_id: aifina_core::TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: aifina_core::ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: aifina_core::SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 0,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let org = ctx.org_id.as_str();
    let hire_p = json!({
        "signedEventId": "ord-h1", "signedOrderDate": "2026-03-06", "hiredOn": "2026-03-10",
        "directionId": DIR_A, "snilsRaw": "11223344595", "fullNamePii": "Ivanov Ivan",
        "operationalContactPii": "+79990001122", "employmentKind": "PRIMARY_TD"
    });
    let (emp_id, subj_id, vault_id, snils_hmac, old_slot, old_wrapped, reg_fp): (String, String, String, String, SubjectKeySlotRef, Vec<u8>, String) = store.with_conn(|db| {
        db.execute_batch("BEGIN IMMEDIATE;").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let jur = PrefixedUlid::generate("jur").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Co',?2,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}')", params![org, jur.as_str()]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'A','a',1,'/')", params![org, DIR_A]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES(?1,?2,1,'2026-01-01',1,'2026-03-07','SHORTENED',2026,?3)",
            params![PrefixedUlid::generate("cal").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str(), jur.as_str(), PrefixedUlid::generate("src").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str()]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        // Missing external custody fails closed before writing any PII.
        let no_kr = run_cmd(db, &ctx, "hr.order.hire", &hire_p, None);
        assert_eq!(no_kr.err().map(|e| e.status), Some(503));
        let h = run_cmd(db, &ctx, "hr.order.hire", &hire_p, Some(kr.as_ref())).map_err(|e| PiiVaultError::Storage(e.detail))?;
        let emp = h["employmentId"].as_str().ok_or_else(|| PiiVaultError::Storage("emp".into()))?.to_owned();
        let pid = h["personId"].as_str().ok_or_else(|| PiiVaultError::Storage("pid".into()))?.to_owned();
        let (vid, sid, hmac): (String, String, String) = db.query_row("SELECT id,subject_id,snils_hmac_sha256_hex FROM hr_pii_vault WHERE org_id=?1", [org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let (bucket, wrapped): (String, Vec<u8>) = db.query_row("SELECT retention_bucket_id,wrapped_dek_blob FROM pii_vault_key WHERE org_id=?1 AND subject_id=?2 AND key_slot='OPT_OPERATIONAL_DEK'", params![org, &sid], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-03','2026-03','2026-03-01','2026-03-31','SALARY',10,'2000','RES_MAIN_5STEP',10000,100000,1)",
            params![PrefixedUlid::generate("pcr").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str(), org, pid, &emp, DIR_A]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let fp: String = db.query_row("SELECT id||':'||CAST(amount_minor AS TEXT) FROM pay_calc_register WHERE org_id=?1", [org], |r| r.get(0)).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        run_cmd(db, &ctx, "hr.order.terminate", &json!({"employmentId": &emp, "signedEventId": "ord-t1", "signedOrderDate": "2026-03-06", "terminatedOn": "2026-03-11"}), Some(kr.as_ref())).map_err(|e| PiiVaultError::Storage(e.detail))?;
        let reveal_err = reads::query(db, &ctx, "hr.pii_vault.reveal", &json!({"vaultId": &vid}), NOW_SECS * 1000);
        assert_eq!(reveal_err.err().map(|e| e.status), Some(403));
        db.execute_batch("COMMIT;").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let slot = SubjectKeySlotRef::new(org, &bucket, &sid, "OPT_OPERATIONAL_DEK");
        Ok((emp, sid, vid, hmac, slot, wrapped, fp))
    })?;
    let _ = (emp_id, vault_id);
    let sk = SigningKey::from_bytes(&[42; 32]);
    let svc = PiiVaultService::new(
        Arc::clone(&store),
        kr.clone(),
        Arc::new(TestPdfRenderer),
        cas,
        sk.clone(),
        Rkn179EntityDetails {
            legal_name: "Test LLC".into(),
            inn: "7707083893".into(),
            address: "Moscow".into(),
        },
        None,
        Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId,
    );
    let authz = PiiVaultAuthzContext {
        org_id: ctx.org_id.clone(),
        actor_id: ctx.actor_id.as_str().into(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            proof_token: "mfa-ok".into(),
            issued_at_epoch_seconds: NOW_SECS,
            max_age_seconds: 300,
        }),
        now_epoch_secs: NOW_SECS,
    };
    let signers = vec![Rkn179Signer::from_verifying_key(
        ctx.actor_id.as_str(),
        None,
        "DPO",
        &sk.verifying_key(),
    )];
    assert!(matches!(
        svc.read_subject_pii(
            &authz,
            &OperationalReadRequest {
                subject_id: subj_id.clone(),
                cipher_slot: CipherSlot::OperationalPii,
                correlation_id: "c1".into()
            }
        )
        .await,
        Err(PiiVaultError::Forbidden(_))
    ));
    let out1 = svc
        .withdraw_consent(&authz, &subj_id, signers.clone(), "corr-w1", None)
        .await?;
    assert_eq!(out1.act.destroyed_slot, DestructionSlot::OptOperationalDek);
    let out2 = svc
        .withdraw_consent(&authz, &subj_id, signers, "corr-w2", None)
        .await?;
    assert!(out2.idempotent_replay && out2.act.id == out1.act.id);
    assert!(PiiEnvelopeCrypto::unwrap_dek_external(kr.as_ref(), &old_slot, &old_wrapped).is_err());
    let arch = svc
        .read_statutory_archive_pii(
            &authz,
            &ArchiveReadRequest {
                subject_id: subj_id.clone(),
                statutory_purpose: StatutoryArchivePurpose::Archive125FzInspection,
                correlation_id: "c2".into(),
            },
        )
        .await?;
    let arch_s = String::from_utf8(arch.to_vec())?;
    assert!(
        arch_s.contains("Ivanov Ivan")
            && arch_s.contains("11223344595")
            && !arch_s.contains("+79990001122")
    );
    store.with_conn(|db| {
        let (hmac2, op_null, state, acts, fp2): (String, bool, String, i64, String) = db.query_row(
            "SELECT v.snils_hmac_sha256_hex, v.operational_pii_ciphertext IS NULL, v.archive_lock_state, \
             (SELECT COUNT(*) FROM pii_vault_destruction_act WHERE org_id=?1), \
             (SELECT id||':'||CAST(amount_minor AS TEXT) FROM pay_calc_register WHERE org_id=?1) \
             FROM hr_pii_vault v WHERE v.org_id=?1 AND v.subject_id=?2",
            params![org, &subj_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        assert!(hmac2 == snils_hmac && op_null && state == "ARCHIVED_LOCKED_125FZ_50Y" && acts == 1 && fp2 == reg_fp);
        Ok(())
    })?;
    Ok(())
}

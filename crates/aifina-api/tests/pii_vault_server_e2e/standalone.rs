use super::*;

#[tokio::test]
async fn live_axum_pii_vault_423_ai_403_sanitizer_422_person_surrogate_and_scheduler()
-> Result<(), String> {
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::new(ApiConfig::default(), shutdown.clone()));
    let now_secs = now_utc_secs();
    let today_iso = utc_date_from_epoch_secs(now_secs);
    let yesterday_iso = today_iso
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();

    let ten_id = TenantId::parse("ten_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let shred_actor =
        ActorId::parse("usr_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let ai_actor = ActorId::parse("usr_01J00000000000000000000502").map_err(|e| e.to_string())?;
    let acct_actor = ActorId::parse("usr_01J00000000000000000000503").map_err(|e| e.to_string())?;
    let unreg_actor =
        ActorId::parse("usr_01J00000000000000000000504").map_err(|e| e.to_string())?;
    let shred_ses =
        SessionId::parse("ses_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let ai_ses = SessionId::parse("ses_01J00000000000000000000502").map_err(|e| e.to_string())?;
    let acct_ses = SessionId::parse("ses_01J00000000000000000000503").map_err(|e| e.to_string())?;
    let unreg_ses =
        SessionId::parse("ses_01J00000000000000000000504").map_err(|e| e.to_string())?;

    // Blocker 7: Configure real deployment operator & register responsible officer with unique key + full name.
    state
        .pii_vault
        .configure_operator(deployment_operator(), None)
        .map_err(|e| e.to_string())?;
    let officer_sk = SigningKey::from_bytes(&[0xA7u8; 32]);
    let other_sk = SigningKey::from_bytes(&[0xB8u8; 32]);
    state
        .pii_vault
        .register_responsible_signer(
            RegisteredRkn179Signer::new(
                shred_actor.as_str(),
                "Соколова Елена Сергеевна",
                "Ответственный за организацию обработки ПДн",
                officer_sk.clone(),
            )
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

    for (uid, role) in [
        (shred_actor.as_str(), "builtin.instance_admin"),
        (unreg_actor.as_str(), "builtin.instance_admin"),
        (ai_actor.as_str(), "builtin.instance_admin"),
        (acct_actor.as_str(), "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{uid}_{role}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: now_secs - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "p25_e2e_seed".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }

    for (tok, aid, kind, sid, role, sens) in [
        (
            "tok_shredder",
            shred_actor.clone(),
            ActorKind::Human,
            shred_ses.clone(),
            "instance_admin",
            true,
        ),
        (
            "tok_unreg",
            unreg_actor.clone(),
            ActorKind::Human,
            unreg_ses.clone(),
            "instance_admin",
            true,
        ),
        (
            "tok_acct",
            acct_actor.clone(),
            ActorKind::Human,
            acct_ses.clone(),
            "chief_accountant",
            true,
        ),
        (
            "tok_ai",
            ai_actor,
            ActorKind::Ai,
            ai_ses,
            "instance_admin",
            false,
        ),
    ] {
        crate::jwt_harness::on(&state).reg(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: aid,
                actor_kind: kind,
                session_id: sid,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: sens,
            },
        );
    }
    for (aid, sid, tok) in [
        (shred_actor.clone(), shred_ses.clone(), "mfa_shred_proof"),
        (unreg_actor.clone(), unreg_ses.clone(), "mfa_unreg_proof"),
        (acct_actor.clone(), acct_ses.clone(), "mfa_acct_proof"),
    ] {
        state.register_human_actor_proof(HumanActorProof {
            actor_user_id: aid,
            session_id: sid,
            proof_token: tok.to_owned(),
            issued_at_epoch_seconds: now_secs,
            max_age_seconds: 300,
        });
    }

    // Seed held subject + expired CANDIDATE_30D subject in live server PII Vault!
    let held_sid = "pii_01J00000000000000000000511".to_owned();
    let exp_sid = "pii_01J00000000000000000000512".to_owned();
    state
        .pii_vault
        .create_person_subject(
            Arc::clone(&state.custody),
            org_id.clone(),
            held_sid.clone(),
            None,
            SubjectCategory::Employee,
            RetentionBasis::Fz402Nk5y,
            Some("2032-01-01".to_owned()),
            true,
            false,
            Zeroizing::new(r#"{"fio":"Сотрудник Холда"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79995550001"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            today_iso.clone(),
        )
        .await
        .map_err(|e| e.to_string())?;
    state
        .pii_vault
        .create_person_subject(
            Arc::clone(&state.custody),
            org_id.clone(),
            exp_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(yesterday_iso.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Кандидат Истёкший"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79995550002"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            yesterday_iso,
        )
        .await
        .map_err(|e| e.to_string())?;

    let app = crate::jwt_harness::router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    consent::revoke_held(addr, &held_sid).await?;
    // Blocker 7: Verify custody signature cryptographically binds the registered responsible officer!
    let ServerPiiVaultStore::Sqlite(sqlite_store) =
        state.pii_vault.current_store().map_err(|e| e.to_string())?
    else {
        return Err("expected standalone sqlite store".to_owned());
    };
    let committed_act = aifina_org::pii_vault::PiiVaultStore::load_destruction_act(
        sqlite_store.as_ref(),
        org_id.as_str(),
        &held_sid,
        DestructionSlot::OptOperationalDek,
    )
    .await
    .map_err(|e| e.to_string())?
    .ok_or("missing committed act")?;
    let sig_ref = aifina_ports::CustodyBlobRef(
        committed_act
            .ukep_signature_id
            .clone()
            .ok_or("missing signature ref")?,
    );
    let sig_bytes = state
        .custody
        .get_blob_stream(&org_id, &sig_ref, None, None)
        .await
        .map_err(|e| e.detail)?;
    let sig_json: Value = serde_json::from_slice(&sig_bytes).map_err(|e| e.to_string())?;
    assert_eq!(sig_json["signerActorId"], shred_actor.as_str());
    assert_eq!(
        sig_json["certificateThumbprint"],
        aifina_org::pii_vault::Rkn179Signer::certificate_thumbprint_for_key(
            &officer_sk.verifying_key()
        )
    );
    assert_ne!(
        sig_json["verifyingKeyHex"],
        hex::encode(other_sk.verifying_key().to_bytes())
    );

    // Subsequent ordinary GET -> 403; statutory archive GET with MFA + purpose -> 200!
    let (st_ord, _, _) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{held_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_acct")],
        None,
    )
    .await?;
    assert_eq!(st_ord, StatusCode::FORBIDDEN);
    let (st_arch, raw_arch, json_arch) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{held_sid}?mode=archive&purpose=NDFL6_REPORT"),
        &[
            ("Authorization", "Bearer tok_acct"),
            ("X-Human-Actor-Proof", "mfa_acct_proof"),
        ],
        None,
    )
    .await?;
    assert_eq!(st_arch, StatusCode::OK, "raw={raw_arch}");
    assert_eq!(json_arch["data"]["payload"]["fio"], "Сотрудник Холда");

    consent::ledger_and_party(addr, &state).await?;
    // 6. Major 6: Production scheduler tick (`run_scheduled_expiry_tick`) driven by signed officer
    //    `ScheduledRetentionMandate` (rejects forged/wrong-key mandate, records `actor_kind = 'service'`
    //    + `initiator_user_id = shred_actor`, 0 forged `HumanActorProof`!).
    let bad_mandate = ScheduledRetentionMandate::issue_signed(
        "mnd_bad_key",
        org_id.clone(),
        shred_actor.clone(),
        now_secs - 60,
        now_secs + 3600,
        &other_sk,
    )
    .map_err(|e| e.to_string())?;
    assert!(
        state
            .pii_vault
            .register_retention_mandate(bad_mandate, now_secs)
            .is_err(),
        "mandate signed by wrong key MUST be rejected"
    );

    let good_mandate = ScheduledRetentionMandate::issue_signed(
        "mnd_valid_001",
        org_id.clone(),
        shred_actor.clone(),
        now_secs - 60,
        now_secs + 3600,
        &officer_sk,
    )
    .map_err(|e| e.to_string())?;
    state
        .pii_vault
        .register_retention_mandate(good_mandate, now_secs)
        .map_err(|e| e.to_string())?;

    let reports = run_scheduled_expiry_tick(state.as_ref(), now_secs)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(reports.len(), 1);
    assert!(reports[0].shredded_subject_ids.contains(&exp_sid));
    assert!(!reports[0].shredded_subject_ids.contains(&held_sid));

    let (exp_after, _, _, _) = aifina_org::pii_vault::PiiVaultStore::load_subject_state(
        sqlite_store.as_ref(),
        org_id.as_str(),
        &exp_sid,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(exp_after.vault_status, VaultStatus::CryptoShredded);

    // Verify `sys_audit_record` attributes scheduled sweep cleanly to `service` + authorizing human officer!
    let (ak, aid, init_uid): (String, String, Option<String>) = sqlite_store
        .with_conn(|c| {
            c.query_row(
                "SELECT actor_kind, actor_id, initiator_user_id FROM sys_audit_record
                 WHERE object_id = ?1 AND action = 'pii.subject.destroyed'",
                [&exp_sid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(ak, "service");
    assert_eq!(aid, "svc_retention_scheduler");
    assert_eq!(init_uid.as_deref(), Some(shred_actor.as_str()));

    srv.abort();
    shutdown.cancel();
    Ok(())
}

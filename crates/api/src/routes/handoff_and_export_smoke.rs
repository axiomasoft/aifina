//! Real HTTP + SQLite verification for `L54` (`Z220`) draft handoff and `L57` (`Z223`) masked HR XLSX export.

use super::*;
use aifina_authz::{PersonaId, UserRoleAssignment};
use std::io::{Cursor, Read};
use aifina_store_sqlite::rusqlite::params;

async fn call_as_proof(
    app: &Router,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    key: &str,
    human_proof: Option<&str>,
) -> Result<(u16, Vec<u8>), Error> {
    let mut builder = if method == "POST" {
        Request::post(path)
    } else {
        Request::get(path)
    };
    if let Some(proof) = human_proof {
        builder = builder.header("X-Human-Actor-Proof", proof);
    }
    let request = builder
        .header("Authorization", format!("Bearer {token}"))
        .header("Idempotency-Key", key)
        .header("Content-Type", "application/json")
        .body(Body::from(
            body.map(canonicalize_jcs_bytes)
                .transpose()?
                .unwrap_or_default(),
        ))?;
    let r = app.clone().oneshot(request).await?;
    Ok((
        r.status().as_u16(),
        r.into_body().collect().await?.to_bytes().to_vec(),
    ))
}

async fn call_as(
    app: &Router,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    key: &str,
) -> Result<(u16, Vec<u8>), Error> {
    call_as_proof(app, token, method, path, body, key, None).await
}

fn grant(f: &BankFixture, actor: &str, persona: PersonaId, now: i64) -> Result<(), Error> {
    f.state.authz.with_lock(|s| {
        s.registry.grant_role_to_user(
            UserRoleAssignment {
                id: format!("asn_{}_{actor}", persona.as_str()),
                org_id: f.org.clone(),
                user_id: actor.to_owned(),
                role_id: persona.builtin_role_key().to_owned(),
                valid_from_secs: now - 60,
                valid_to_secs: None,
                granted_by: actor.to_owned(),
                grant_reason: "handoff_and_export_smoke".to_owned(),
            },
            |_| Ok(()),
        )?;
        Ok(())
    })?;
    Ok(())
}

#[tokio::test]
async fn primary_doc_handoff_z220_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = 1_766_300_000i64;
    f.state.set_clock_override_epoch_secs(Some(now));

    let doc_id = "doc_01J00000000000000000000054";
    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
             VALUES(?1,?2,1,'upd_503','DRAFT','2026-12-20',1,'RUB',34050,0,'manual','{}',1)",
            params![f.org.as_str(), doc_id],
        )?;
        tx.commit()?;
    }

    let author_sess = treasury::persona_session(&f, PersonaId::PrimaryAccountant)?;
    let author_id = author_sess.actor_id.to_string();
    grant(&f, &author_id, PersonaId::PrimaryAccountant, now)?;
    f.state.register_bearer_session("author_p7", author_sess);

    let chief_sess = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let chief_id = chief_sess.actor_id.to_string();
    grant(&f, &chief_id, PersonaId::ChiefAccountant, now)?;
    f.state.register_bearer_session("chief_p7", chief_sess);

    let base = format!("/api/v1/docs/primary/{doc_id}/handoff");

    // 1. Posting receipt cannot substitute for handoff acknowledgement.
    let bad_receipt = json!({
        "caseKey": "P",
        "revision": 1,
        "recipientRole": "chief_accountant",
        "total": { "minor": "34050", "currency": "RUB" },
        "lineWarehouses": { "1": "WH-1", "2": "WH-OLD" },
        "submittedAt": "2026-12-20",
        "deliveryKey": "dlv-z220-v1",
        "receiptKind": "POSTED_RECEIPT"
    });
    let (st_bad, bad_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &base,
        Some(&bad_receipt),
        "z220-bad-rcpt-0001",
    )
    .await?;
    assert_eq!(st_bad, 422, "{}", String::from_utf8_lossy(&bad_bytes));
    assert!(String::from_utf8_lossy(&bad_bytes).contains("aifina.docs.handoff_wrong_receipt_kind"));

    // 2. Author submits DRAFT 34050 RUB under case P as v1.
    let v1 = json!({
        "caseKey": "P",
        "revision": 1,
        "recipientRole": "chief_accountant",
        "total": { "minor": "34050", "currency": "RUB" },
        "lineWarehouses": { "1": "WH-1", "2": "WH-OLD" },
        "submittedAt": "2026-12-20",
        "deliveryKey": "dlv-z220-v1",
        "receiptKind": "HANDOFF_ACK"
    });
    let (st_v1, v1_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &base,
        Some(&v1),
        "z220-submit-v1-0001",
    )
    .await?;
    assert_eq!(st_v1, 200, "{}", String::from_utf8_lossy(&v1_bytes));
    let v1_resp: Value = serde_json::from_slice(&v1_bytes)?;
    assert_eq!(v1_resp["data"]["currentRevision"], 1);
    assert_eq!(v1_resp["data"]["receiptKind"], "HANDOFF_ACK");
    assert_eq!(v1_resp["data"]["documentStatus"], "DRAFT");

    // 3a. primary_accountant author is blocked at the PDP ABAC layer on /handoff/return (403).
    let ret = json!({
        "expectedRevision": 1,
        "lineNo": 2,
        "reason": "Неверный склад строки 2",
        "returnedAt": "2026-12-20"
    });
    let (st_self, self_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &format!("{base}/return"),
        Some(&ret),
        "z220-self-ret-0001",
    )
    .await?;
    let self_text = String::from_utf8_lossy(&self_bytes);
    assert_eq!(st_self, 403, "{self_text}");
    assert!(
        self_text.contains("aifina.auth.permission_denied"),
        "expected ABAC permission_denied for author, got: {self_text}"
    );

    // 3b. Even if the SAME author switches to chief_accountant (dual-role), domain SoD rejects self-return (403).
    let mut author_dual = f
        .state
        .lookup_bearer_session("author_p7")
        .ok_or("author_p7")?;
    author_dual.active_role_id = PersonaId::ChiefAccountant.as_str().into();
    f.state.authz.with_lock(|s| {
        s.registry.grant_role_to_user(
            UserRoleAssignment {
                id: "asn_dual_chief_z220".into(),
                org_id: f.org.clone(),
                user_id: author_id.clone(),
                role_id: PersonaId::ChiefAccountant.builtin_role_key().to_owned(),
                valid_from_secs: now - 60,
                valid_to_secs: None,
                granted_by: chief_id.clone(),
                grant_reason: "dual_role_sod_test".into(),
            },
            |_| Ok(()),
        )?;
        Ok(())
    })?;
    f.state
        .register_bearer_session("author_dual_p7", author_dual);
    let (st_dual, dual_bytes) = call_as(
        &f.app,
        "author_dual_p7",
        "POST",
        &format!("{base}/return"),
        Some(&ret),
        "z220-dual-self-ret-0001",
    )
    .await?;
    let dual_text = String::from_utf8_lossy(&dual_bytes);
    assert_eq!(st_dual, 403, "{dual_text}");
    assert!(
        dual_text.contains("aifina.authz.sod_violation"),
        "expected sod_violation for dual-role self-return, got: {dual_text}"
    );

    // 4. Independent chief accountant returns line 2 with reason and date.
    let (st_ret, ret_bytes) = call_as(
        &f.app,
        "chief_p7",
        "POST",
        &format!("{base}/return"),
        Some(&ret),
        "z220-chief-ret-0001",
    )
    .await?;
    assert_eq!(st_ret, 200, "{}", String::from_utf8_lossy(&ret_bytes));

    // 5. Author fixes warehouse on line 2 and submits v2 on 2026-12-21.
    let v2 = json!({
        "caseKey": "P",
        "revision": 2,
        "recipientRole": "chief_accountant",
        "total": { "minor": "34050", "currency": "RUB" },
        "lineWarehouses": { "1": "WH-1", "2": "WH-NEW" },
        "submittedAt": "2026-12-21",
        "deliveryKey": "dlv-z220-v2",
        "receiptKind": "HANDOFF_ACK"
    });
    let (st_v2, v2_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &base,
        Some(&v2),
        "z220-submit-v2-0001",
    )
    .await?;
    assert_eq!(st_v2, 200, "{}", String::from_utf8_lossy(&v2_bytes));

    // 6. Late v1 arriving after disconnect is rejected as stale (409) and does not overwrite v2.
    let (st_stale, stale_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &base,
        Some(&v1),
        "z220-late-v1-0001",
    )
    .await?;
    assert_eq!(st_stale, 409, "{}", String::from_utf8_lossy(&stale_bytes));
    assert!(String::from_utf8_lossy(&stale_bytes).contains("aifina.docs.handoff_stale_revision"));

    // 7. Replay of v2 is idempotent and never posts the document.
    let (st_rep, rep_bytes) = call_as(
        &f.app,
        "author_p7",
        "POST",
        &base,
        Some(&v2),
        "z220-replay-v2-0002",
    )
    .await?;
    assert_eq!(st_rep, 200, "{}", String::from_utf8_lossy(&rep_bytes));
    let rep: Value = serde_json::from_slice(&rep_bytes)?;
    assert_eq!(rep["data"]["replayed"], true);
    assert_eq!(rep["data"]["currentRevision"], 2);
    assert_eq!(rep["data"]["documentStatus"], "DRAFT");

    // 8. Both participants see v2, v1 return reason, and both dates; ?revision=1 reads read-only snapshot.
    for token in ["author_p7", "chief_p7"] {
        let (st_get, get_bytes) =
            call_as(&f.app, token, "GET", &base, None, "z220-get-curr-0001").await?;
        assert_eq!(st_get, 200, "{}", String::from_utf8_lossy(&get_bytes));
        let cur: Value = serde_json::from_slice(&get_bytes)?;
        assert_eq!(cur["data"]["currentRevision"], 2);
        assert_eq!(cur["data"]["total"]["minor"], "34050");
        assert_eq!(cur["data"]["lineWarehouses"]["2"], "WH-NEW");
        assert_eq!(cur["data"]["submittedAt"], "2026-12-21");
        assert_eq!(cur["data"]["returnedEvents"][0]["lineNo"], 2);
        assert_eq!(
            cur["data"]["returnedEvents"][0]["reason"],
            "Неверный склад строки 2"
        );
        assert_eq!(cur["data"]["returnedEvents"][0]["returnedAt"], "2026-12-20");
    }
    let (st_hist, hist_bytes) = call_as(
        &f.app,
        "chief_p7",
        "GET",
        &format!("{base}?revision=1"),
        None,
        "z220-get-hist-0001",
    )
    .await?;
    assert_eq!(st_hist, 200, "{}", String::from_utf8_lossy(&hist_bytes));
    let hist: Value = serde_json::from_slice(&hist_bytes)?;
    assert_eq!(hist["data"]["readOnlySnapshot"], true);
    assert_eq!(hist["data"]["currentRevision"], 2);
    assert_eq!(hist["data"]["lineWarehouses"]["2"], "WH-OLD");

    // 9. Document stays DRAFT with 0 journal entries.
    let tx = f.host.begin_immediate_write().await?;
    let status: String = tx.conn()?.query_row(
        "SELECT status FROM doc_header WHERE org_id=?1 AND id=?2",
        params![f.org.as_str(), doc_id],
        |r| r.get(0),
    )?;
    let journal_count: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    assert_eq!(status, "DRAFT");
    assert_eq!(journal_count, 0);

    // 10. p7 -> p8 revocation blocks reading handoff data without leaking case P.
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &author_id,
            PersonaId::PrimaryAccountant.builtin_role_key(),
        );
        Ok(())
    })?;
    let (st_p8, p8_bytes) =
        call_as(&f.app, "author_p7", "GET", &base, None, "z220-p8-read-0001").await?;
    assert_eq!(st_p8, 403);
    assert!(!String::from_utf8_lossy(&p8_bytes).contains("WH-NEW"));
    Ok(())
}

#[tokio::test]
async fn hr_pii_z223_export_masks_closed_column_and_revokes_link_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = 1_766_300_000i64;
    f.state.set_clock_override_epoch_secs(Some(now));

    let emp_e = "emp_01J00000000000000000000023";
    let vault_e = "vlt_01J00000000000000000000023";
    let sub_e = "sub_01J00000000000000000009917";
    let marker = "Z223_CLOSED_MARKER_9917";
    let dir_a = "dir_01J0000000000000000000000A";
    let snils_hex = format!("{marker}{}", "a".repeat(37))
        .chars()
        .take(60)
        .collect::<String>()
        + "4321";
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
             VALUES(?1,?2,1,?2,?2,1,'/')",
            params![f.org.as_str(), dir_a],
        )?;
        db.execute(
            "INSERT INTO hr_pii_vault(id,org_id,subject_id,snils_hmac_sha256_hex,operational_pii_ciphertext,statutory_archive_ciphertext,archive_lock_state,updated_at)
             VALUES(?1,?2,?3,?4,X'010203',X'040506','ACTIVE_HR',1)",
            params![vault_e, f.org.as_str(), sub_e, &snils_hex],
        )?;
        db.execute(
            "INSERT INTO hr_person(id,org_id,hr_pii_vault_id,snils_blind_idx,tax_residency_kind,is_eio_director,children_deduction_spec_jcs,created_at)
             VALUES(?1,?2,?3,?4,'RESIDENT_RF',0,'[]',1)",
            params![emp_e, f.org.as_str(), vault_e, &snils_hex],
        )?;
        db.execute(
            "INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,hired_on,created_at)
             VALUES('emt_01J00000000000000000000023',?1,?2,?3,'PRIMARY_TD',10000,10000,0,0,'2026-01-10',1)",
            params![f.org.as_str(), emp_e, dir_a],
        )?;
        tx.commit()?;
    }

    // Export right WITHOUT reveal right (read_sensitive = false).
    let mut hr_session = treasury::persona_session(&f, PersonaId::HrPayroll)?;
    let hr_actor = hr_session.actor_id.to_string();
    hr_session.visible_direction_ids = dir_a.to_owned();
    hr_session.read_sensitive = false;
    grant(&f, &hr_actor, PersonaId::HrPayroll, now)?;
    f.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: hr_session.actor_id.clone(),
        session_id: hr_session.session_id.clone(),
        proof_token: "z223-human-proof".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });
    f.state.register_bearer_session("hr_export_p7", hr_session);

    // 1. Issue masked XLSX export; preview contains zero marker.
    let (st_exp, exp_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "POST",
        "/api/v1/hr/employees/export/xlsx",
        Some(&json!({})),
        "z223-export-0001",
    )
    .await?;
    assert_eq!(st_exp, 201, "{}", String::from_utf8_lossy(&exp_bytes));
    let exp_text = String::from_utf8_lossy(&exp_bytes);
    assert!(!exp_text.contains(marker), "marker leaked in preview");
    let exp: Value = serde_json::from_slice(&exp_bytes)?;
    let dl_url = exp["downloadUrl"].as_str().ok_or("downloadUrl")?;
    let rev_url = exp["revokeUrl"].as_str().ok_or("revokeUrl")?;
    assert_eq!(exp["rowCount"], 1);
    assert_eq!(exp["previewRows"][0]["maskedIdentifier"], "•••4321");

    // 2. Download real XLSX archive and inspect EVERY XML entry (sheets, sharedStrings, metadata, hidden cols).
    let (st_dl, xlsx_bytes) =
        call_as(&f.app, "hr_export_p7", "GET", dl_url, None, "z223-dl-0001").await?;
    assert_eq!(st_dl, 200);
    assert!(xlsx_bytes.starts_with(b"PK"));
    let mut archive = zip::ZipArchive::new(Cursor::new(&xlsx_bytes))?;
    let mut entry_count = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        entry_count += 1;
        assert!(
            !content.contains(marker),
            "marker leaked inside xlsx part `{:?}`",
            entry.name()
        );
        assert!(
            !content.contains("hidden=\"1\"") && !content.contains("hidden=\"true\""),
            "hidden column/sheet detected inside xlsx part `{:?}`",
            entry.name()
        );
    }
    assert!(entry_count >= 3, "expected real xlsx xml parts");

    // 3. Explicit link revocation requires HumanActorProof and separates already-issued count.
    let (st_no_proof, no_proof_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "POST",
        rev_url,
        Some(&json!({})),
        "z223-rev-no-proof-0001",
    )
    .await?;
    assert_eq!(st_no_proof, 403);
    assert!(
        String::from_utf8_lossy(&no_proof_bytes).contains("aifina.auth.ai_execution_forbidden")
    );

    let (st_rev_link, rev_link_bytes) = call_as_proof(
        &f.app,
        "hr_export_p7",
        "POST",
        rev_url,
        Some(&json!({})),
        "z223-rev-link-0001",
        Some("z223-human-proof"),
    )
    .await?;
    assert_eq!(
        st_rev_link,
        200,
        "{}",
        String::from_utf8_lossy(&rev_link_bytes)
    );
    let rev_link: Value = serde_json::from_slice(&rev_link_bytes)?;
    assert_eq!(rev_link["revoked"], true);
    assert_eq!(rev_link["issuedDownloadsBeforeRevoke"], 1);

    let (st_old_rev, old_rev_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "GET",
        dl_url,
        None,
        "z223-dl-rev-0002",
    )
    .await?;
    assert_eq!(st_old_rev, 403);
    assert!(String::from_utf8_lossy(&old_rev_bytes).contains("aifina.auth.export_link_revoked"));
    assert!(!old_rev_bytes.starts_with(b"PK"));

    // 4. Fresh snapshot export works while access is valid, then p7 -> p8 blocks old link AND new export.
    let (st_exp2, exp2_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "POST",
        "/api/v1/hr/employees/export/xlsx",
        Some(&json!({})),
        "z223-export-0002",
    )
    .await?;
    assert_eq!(st_exp2, 201);
    let exp2: Value = serde_json::from_slice(&exp2_bytes)?;
    let dl_url2 = exp2["downloadUrl"].as_str().ok_or("downloadUrl2")?;

    f.state.authz.with_lock(|s| {
        s.registry
            .revoke_user_role(&f.org, &hr_actor, PersonaId::HrPayroll.builtin_role_key());
        Ok(())
    })?;

    let (st_old_p8, old_p8_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "GET",
        dl_url2,
        None,
        "z223-dl-p8-0001",
    )
    .await?;
    assert_eq!(st_old_p8, 403);
    assert!(!old_p8_bytes.starts_with(b"PK"));
    assert!(!String::from_utf8_lossy(&old_p8_bytes).contains(marker));

    let (st_new_p8, new_p8_bytes) = call_as(
        &f.app,
        "hr_export_p7",
        "POST",
        "/api/v1/hr/employees/export/xlsx",
        Some(&json!({})),
        "z223-export-p8-0001",
    )
    .await?;
    assert_eq!(st_new_p8, 403);
    assert!(!String::from_utf8_lossy(&new_p8_bytes).contains(marker));
    Ok(())
}

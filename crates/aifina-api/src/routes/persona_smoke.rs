use super::*;

#[tokio::test]
async fn dual_persona_smoke_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let denied = f
        .app
        .clone()
        .oneshot(Request::get("/api/v1/ui/shell").body(Body::empty())?)
        .await?;
    assert_eq!(denied.status(), 401);
    f.state.register_bearer_session(
        "operator",
        treasury::persona_session(&f, PersonaId::ChiefAccountant)?,
    );
    let read = async |path: &str, body: Option<Value>| -> Result<Value, Error> {
        let (status, bytes) = call(&f.app, path, body.as_ref(), "").await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
        let v = serde_json::from_slice(&bytes)?;
        assert_eq!(canonicalize_jcs_bytes(&v)?, bytes);
        Ok(v)
    };
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let other = OrgId::generate();
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,0,'Other','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[other.as_str()])?;
    let local_id = aifina_core::DocumentId::generate();
    let foreign_id = aifina_core::DocumentId::generate();
    for (org, id) in [(&f.org, &local_id), (&other, &foreign_id)] {
        db.execute_batch(
            &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
                .replace("{org}", org.as_str())
                .replace("doc_00000000000000000000000005", id.as_str()),
        )?;
        db.execute("INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
         SELECT org_id,id,'UPD_503',economic_date,economic_date,currency,2,0,0,0 FROM doc_header WHERE org_id=?1",[org.as_str()])?;
    }
    db.execute(
        r#"UPDATE doc_header SET ext='{"sellerTitle":{"number":"Invoice-41"}}' WHERE org_id=?1"#,
        [f.org.as_str()],
    )?;
    tx.commit()?;
    assert_eq!(
        read("/api/v1/ui/shell", None).await?["active"]["role"],
        "chief_accountant"
    );
    let chief = read("/api/v1/ui/screens/studio.chief_workbench", None).await?;
    assert_eq!(chief["drafts"][0]["id"], local_id.as_str());
    assert_eq!(chief["drafts"].as_array().ok_or("drafts")?.len(), 1);
    assert_eq!(chief["orgId"], f.org.as_str());
    assert_eq!(chief["canCreateDraft"], true);
    assert_eq!(chief["queueCount"], 1);
    assert_eq!(chief["queueComplete"], true);
    assert_eq!(chief["queueEmptyConfirmed"], false);
    assert_eq!(
        chief["navigation"],
        json!({
            "screenId": "aifina.chief_accountant.primary_docs",
            "routeKey": "primary_docs",
            "primary": {
                "actionId": "new_receipt",
                "label": "Создать поступление",
                "scope": "view_or_prepare",
            },
            "whenEmpty": "Создать первый документ",
        })
    );
    // Verify pagination (nextCursor) when more than 3 drafts exist (Z197 scale).
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for idx in 1..=3 {
        let extra_id = aifina_core::DocumentId::generate();
        let ext = format!(r#"{{"sellerTitle":{{"number":"UPD-{idx}"}}}}"#);
        db.execute(
            "INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
             VALUES(?1,?2,0,'ADVANCE','DRAFT','2026-02-13',0,'dir_00000000000000000000000006','RUB',0,0,'NATIVE',?3,1)",
            [f.org.as_str(), extra_id.as_str(), ext.as_str()],
        )?;
        db.execute(
            "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
             SELECT org_id,id,'UPD_503',economic_date,economic_date,currency,2,0,0,0 FROM doc_header WHERE org_id=?1 AND id=?2",
            [f.org.as_str(), extra_id.as_str()],
        )?;
    }
    tx.commit()?;
    let page1 = read("/api/v1/ui/screens/studio.chief_workbench", None).await?;
    assert_eq!(page1["queueCount"], 4);
    assert_eq!(page1["queueComplete"], false);
    assert_eq!(page1["queueEmptyConfirmed"], false);
    assert_eq!(page1["drafts"].as_array().ok_or("drafts")?.len(), 3);
    let cursor = page1["nextCursor"].as_str().ok_or("nextCursor")?;
    let page2 = read(
        &format!("/api/v1/ui/screens/studio.chief_workbench?after={cursor}"),
        None,
    )
    .await?;
    assert_eq!(page2["drafts"].as_array().ok_or("drafts2")?.len(), 1);
    assert!(page2.get("nextCursor").is_none());
    let palette = "/api/v1/ui/command-palette/search";
    assert_eq!(
        read(palette, Some(json!({"query":foreign_id}))).await?["items"],
        json!([])
    );
    assert_eq!(
        read(palette, Some(json!({"query":"Invoice-41"}))).await?["items"][0],
        json!({"id":local_id,"label":"Invoice-41"})
    );
    assert_eq!(
        call(&f.app, "/api/v1/ui/screens/studio.owner_cockpit", None, "")
            .await?
            .0,
        403
    );
    let date = aifina_core::BusinessDate::parse("2026-06-05")?;
    f.state
        .set_clock_override_epoch_secs(Some(date.to_utc_midnight_ms()? / 1000));
    f.state
        .register_bearer_session("operator", treasury::persona_session(&f, PersonaId::Owner)?);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let ledger: String = db.query_row(
        "SELECT id FROM fin_account WHERE org_id=?1 AND code='51' AND book_scope='RSBU'",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [
            f.org.as_str(),
            &json!({"bankLedgerAccounts":{f.account.as_str():ledger}}).to_string(),
        ],
    )?;
    db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES(?1,?2,?3,'2026-01-01',1,?4)",[f.org.as_str(),aifina_core::PrefixedUlid::generate("inf")?.as_str(),f.account.as_str(),
        &json!({"art76Frozen":{"minor":"0","currency":"RUB"},"irreducibleMin":{"minor":"0","currency":"RUB"},"fullDebitStop":false}).to_string()])?;
    for (day, amount) in [("2026-05-29", 175), ("2026-06-05", 250)] {
        db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
            VALUES(?1,?2,?3,?4,'RUB',?5,0,0,?5,?5,0,0,'RECONCILED')",aifina_store_sqlite::rusqlite::params![f.org.as_str(),PaymentId::generate().as_str(),f.account.as_str(),day,amount])?;
    }
    tx.commit()?;
    let owner = read("/api/v1/ui/screens/studio.owner_cockpit", None).await?;
    assert_eq!(owner["orgId"], f.org.as_str());
    assert!(
        owner["permissionsVersion"]
            .as_str()
            .is_some_and(|v| v.starts_with('p'))
    );
    assert_eq!(
        owner["navigation"],
        json!({
            "screenId": "aifina.owner.cockpit",
            "routeKey": "cockpit",
            "primary": {
                "actionId": "open_risk",
                "label": "Показать причину",
                "scope": "view_or_prepare",
            },
            "whenEmpty": "Проверить источники данных",
        })
    );
    let signal = &owner["screen"]["bindings"]["free_cash"];
    assert_eq!(signal["value"], json!({"minor":"250","currency":"RUB"}));
    assert_eq!(
        signal["comparison"],
        json!({"minor":"175","currency":"RUB"})
    );
    Ok(())
}

#[tokio::test]
async fn chief_workbench_live_http_completeness_and_revocation() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let chief_session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let chief_actor = chief_session.actor_id.to_string();
    f.state.register_bearer_session("operator", chief_session);

    let read = async |path: &str| -> Result<Value, Error> {
        let (status, bytes) = call(&f.app, path, None, "").await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
        let v = serde_json::from_slice(&bytes)?;
        assert_eq!(canonicalize_jcs_bytes(&v)?, bytes);
        Ok(v)
    };

    // 1. Real empty org -> server confirms empty without any client-side fake flags.
    let empty = read("/api/v1/ui/screens/studio.chief_workbench").await?;
    assert_eq!(empty["orgId"], json!(f.org.as_str()));
    assert_eq!(empty["drafts"], json!([]));
    assert_eq!(empty["queueCount"], json!(0));
    assert_eq!(empty["queueComplete"], json!(true));
    assert_eq!(empty["queueEmptyConfirmed"], json!(true));
    assert_eq!(empty["canCreateDraft"], json!(true));

    // 2. Seed 24 local drafts + 1 foreign draft directly in SQLite3MC.
    let other = OrgId::generate();
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,0,'Other','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [other.as_str()],
    )?;
    let mut local_ids = Vec::with_capacity(24);
    let first_id = aifina_core::DocumentId::from_parts(1, 0, 1);
    let foreign_id = aifina_core::DocumentId::from_parts(2, 0, 99);
    for (org, id) in [(&f.org, &first_id), (&other, &foreign_id)] {
        db.execute_batch(
            &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
                .replace("{org}", org.as_str())
                .replace("doc_00000000000000000000000005", id.as_str()),
        )?;
        db.execute(
            "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
             VALUES(?1,?2,'UPD_503','2026-02-13','2026-02-13','RUB',2,0,0,0)",
            aifina_store_sqlite::rusqlite::params![org.as_str(), id.as_str()],
        )?;
    }
    local_ids.push(first_id.as_str().to_owned());
    for n in 2..=24 {
        let id = aifina_core::DocumentId::from_parts(1, 0, n);
        let ext = json!({"sellerTitle":{"number":format!("UPD-{n}")}}).to_string();
        db.execute(
            "INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
             VALUES(?1,?2,0,'ADVANCE','DRAFT','2026-02-13',0,'dir_00000000000000000000000006','RUB',0,0,'NATIVE',?3,0)",
            aifina_store_sqlite::rusqlite::params![f.org.as_str(), id.as_str(), ext],
        )?;
        db.execute(
            "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
             VALUES(?1,?2,'UPD_503','2026-02-13','2026-02-13','RUB',2,0,0,0)",
            aifina_store_sqlite::rusqlite::params![f.org.as_str(), id.as_str()],
        )?;
        local_ids.push(id.as_str().to_owned());
    }
    tx.commit()?;

    // 3. Paginate all 24 drafts via ?after=<last_id>; verify completeness flags and zero leaks.
    let mut after = String::new();
    let mut seen = Vec::new();
    for page_idx in 0..8 {
        let path = if after.is_empty() {
            "/api/v1/ui/screens/studio.chief_workbench".to_owned()
        } else {
            format!("/api/v1/ui/screens/studio.chief_workbench?after={after}")
        };
        let page = read(&path).await?;
        let items = page["drafts"].as_array().ok_or("drafts")?;
        assert_eq!(items.len(), 3, "page {page_idx}");
        assert_eq!(page["queueComplete"], json!(false));
        assert_eq!(page["queueEmptyConfirmed"], json!(false));
        if page_idx == 0 {
            assert_eq!(page["queueCount"], json!(24));
        }
        for item in items {
            let id = item["id"].as_str().ok_or("id")?;
            assert_ne!(id, foreign_id.as_str());
            seen.push(id.to_owned());
            after = id.to_owned();
        }
    }
    assert_eq!(seen, local_ids);

    // 4. Restricted role without primary_docs destination gets 403.
    f.state
        .register_bearer_session("operator", treasury::persona_session(&f, PersonaId::Cfo)?);
    assert_eq!(
        call(
            &f.app,
            "/api/v1/ui/screens/studio.chief_workbench",
            None,
            ""
        )
        .await?
        .0,
        403
    );

    // 5. Revoking chief_accountant assignment immediately fails closed with 403.
    let chief_again = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let actor2 = chief_again.actor_id.to_string();
    f.state.register_bearer_session("operator", chief_again);
    assert_eq!(
        call(
            &f.app,
            "/api/v1/ui/screens/studio.chief_workbench",
            None,
            ""
        )
        .await?
        .0,
        200
    );
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &actor2,
            PersonaId::ChiefAccountant.builtin_role_key(),
        );
        Ok(())
    })?;
    let (revoked_status, revoked_bytes) = call(
        &f.app,
        "/api/v1/ui/screens/studio.chief_workbench",
        None,
        "",
    )
    .await?;
    assert_eq!(revoked_status, 403);
    let revoked_body = String::from_utf8_lossy(&revoked_bytes);
    assert!(!revoked_body.contains("UPD-24"));
    assert!(!revoked_body.contains(foreign_id.as_str()));

    // Verify zero writes occurred (still 24 drafts in org).
    let tx = f.host.begin_immediate_write().await?;
    let count: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM doc_header WHERE org_id=?1 AND status='DRAFT'",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    assert_eq!(count, 24);
    let _ = chief_actor;
    Ok(())
}

#[tokio::test]
async fn owner_cockpit_live_http_missing_account_and_revocation() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let date = aifina_core::BusinessDate::parse("2026-12-21")?;
    f.state
        .set_clock_override_epoch_secs(Some(date.to_utc_midnight_ms()? / 1000));
    let owner_session = treasury::persona_session(&f, PersonaId::Owner)?;
    let owner_actor = owner_session.actor_id.to_string();
    f.state.register_bearer_session("operator", owner_session);

    // Unreconciled bank balance must fail closed instead of claiming sufficient liquidity.
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let ledger: String = db.query_row(
        "SELECT id FROM fin_account WHERE org_id=?1 AND code='51' AND book_scope='RSBU'",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [
            f.org.as_str(),
            &json!({"bankLedgerAccounts":{f.account.as_str():ledger}}).to_string(),
        ],
    )?;
    db.execute(
        "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
         VALUES(?1,?2,?3,'2026-12-21','RUB',42000000,0,0,42000000,41999900,0,100,'GAP_DETECTED')",
        aifina_store_sqlite::rusqlite::params![f.org.as_str(), PaymentId::generate().as_str(), f.account.as_str()],
    )?;
    tx.commit()?;

    let (status_incomplete, bytes_incomplete) =
        call(&f.app, "/api/v1/ui/screens/studio.owner_cockpit", None, "").await?;
    assert!(
        status_incomplete >= 400,
        "unreconciled account must not return 200 sufficiency: {status_incomplete} {}",
        String::from_utf8_lossy(&bytes_incomplete)
    );

    // Revoking owner assignment fails closed immediately with 403.
    f.state.authz.with_lock(|s| {
        s.registry
            .revoke_user_role(&f.org, &owner_actor, PersonaId::Owner.builtin_role_key());
        Ok(())
    })?;
    let (status_revoked, _) =
        call(&f.app, "/api/v1/ui/screens/studio.owner_cockpit", None, "").await?;
    assert_eq!(status_revoked, 403);
    Ok(())
}

#[tokio::test]
async fn primary_accountant_primary_docs_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let primary_session = treasury::persona_session(&f, PersonaId::PrimaryAccountant)?;
    let primary_actor = primary_session.actor_id.to_string();
    f.state.register_bearer_session("operator", primary_session);
    let read = async |path: &str, body: Option<Value>| -> Result<Value, Error> {
        let (status, bytes) = call(&f.app, path, body.as_ref(), "").await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
        let v = serde_json::from_slice(&bytes)?;
        assert_eq!(canonicalize_jcs_bytes(&v)?, bytes);
        Ok(v)
    };

    // 1. Shell advertises primary_accountant landing on primary_docs.
    let shell = read("/api/v1/ui/shell", None).await?;
    assert_eq!(shell["active"]["role"], "primary_accountant");
    assert_eq!(shell["active"]["screenKey"], "primary_accountant");
    assert_eq!(shell["active"]["navSections"][0], "primary_docs");

    // 2. Confirmed empty queue exposes new_receipt + "Ввести первый документ" and zero posting toolbar.
    let empty = read("/api/v1/ui/screens/primary_accountant", None).await?;
    assert_eq!(empty["orgId"], f.org.as_str());
    assert_eq!(empty["canCreateDraft"], true);
    assert_eq!(empty["drafts"], json!([]));
    assert_eq!(empty["queueCount"], 0);
    assert_eq!(empty["queueComplete"], true);
    assert_eq!(empty["queueEmptyConfirmed"], true);
    assert_eq!(
        empty["navigation"]["screenId"],
        "aifina.primary_accountant.primary_docs"
    );
    assert_eq!(empty["navigation"]["whenEmpty"], "Ввести первый документ");
    assert_eq!(
        empty["sectionEndpoints"]["handoff"],
        "/api/v1/docs/primary/{docId}/handoff"
    );
    let nodes = empty["screen"]["document"]["schemaJson"]["root"]["children"]
        .as_array()
        .ok_or("missing children")?;
    assert!(nodes.iter().all(|n| n["id"] != "posting_toolbar"));

    // 3. Populated queue (4 drafts -> page 1 incomplete with nextCursor, page 2 finishes).
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let mut ids = Vec::new();
    let first_id = aifina_core::DocumentId::generate();
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str())
            .replace("doc_00000000000000000000000005", first_id.as_str()),
    )?;
    db.execute(
        "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
         SELECT org_id,id,'UPD_503',economic_date,economic_date,currency,2,34050,0,34050 FROM doc_header WHERE org_id=?1 AND id=?2",
        [f.org.as_str(), first_id.as_str()],
    )?;
    db.execute(
        r#"UPDATE doc_header SET ext='{"sellerTitle":{"number":"PRI-1"}}' WHERE org_id=?1 AND id=?2"#,
        [f.org.as_str(), first_id.as_str()],
    )?;
    ids.push(first_id);
    for idx in 2..=4 {
        let id = aifina_core::DocumentId::generate();
        let ext = format!(r#"{{"sellerTitle":{{"number":"PRI-{idx}"}}}}"#);
        db.execute(
            "INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
             VALUES(?1,?2,0,'ADVANCE','DRAFT','2026-12-20',0,'dir_00000000000000000000000006','RUB',34050,0,'NATIVE',?3,1)",
            [f.org.as_str(), id.as_str(), ext.as_str()],
        )?;
        db.execute(
            "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
             SELECT org_id,id,'UPD_503',economic_date,economic_date,currency,2,34050,0,34050 FROM doc_header WHERE org_id=?1 AND id=?2",
            [f.org.as_str(), id.as_str()],
        )?;
        ids.push(id);
    }
    tx.commit()?;

    let p1 = read("/api/v1/ui/screens/primary_accountant", None).await?;
    assert_eq!(p1["queueCount"], 4);
    assert_eq!(p1["queueComplete"], false);
    assert_eq!(p1["queueEmptyConfirmed"], false);
    assert_eq!(p1["drafts"].as_array().ok_or("drafts")?.len(), 3);
    let cursor = p1["nextCursor"].as_str().ok_or("nextCursor")?;
    let p2 = read(
        &format!("/api/v1/ui/screens/primary_accountant?after={cursor}"),
        None,
    )
    .await?;
    assert_eq!(p2["drafts"].as_array().ok_or("drafts2")?.len(), 1);
    assert!(p2.get("nextCursor").is_none());

    // 4. Palette search works for primary_accountant; chief workbench and journal stay 403.
    let found = read(
        "/api/v1/ui/command-palette/search",
        Some(json!({"query": "PRI-2"})),
    )
    .await?;
    assert_eq!(found["items"][0]["label"], "PRI-2");
    assert_eq!(
        call(
            &f.app,
            "/api/v1/ui/screens/studio.chief_workbench",
            None,
            ""
        )
        .await?
        .0,
        403
    );

    // 5. v1 command palette advertises aifina.primary_accountant.primary_docs + new_receipt.
    let v1 = read(
        "/api/v1/ui/command-palette/search",
        Some(json!({
            "schemaVersion": "aifina.search/v1",
            "query": "new_receipt",
            "kinds": ["command"],
            "limit": 10
        })),
    )
    .await?;
    assert!(v1["items"].as_array().ok_or("items")?.iter().any(|i| {
        i["screenId"] == "aifina.primary_accountant.primary_docs" && i["actionId"] == "new_receipt"
    }));

    // 6. Disabling primary_accountant assignment returns 403 immediately with 0 ledger entries.
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &primary_actor,
            PersonaId::PrimaryAccountant.builtin_role_key(),
        );
        Ok(())
    })?;
    let (status_revoked, _) =
        call(&f.app, "/api/v1/ui/screens/primary_accountant", None, "").await?;
    assert_eq!(status_revoked, 403);
    let tx = f.host.begin_immediate_write().await?;
    let ledger_rows: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(ledger_rows, 0);
    Ok(())
}

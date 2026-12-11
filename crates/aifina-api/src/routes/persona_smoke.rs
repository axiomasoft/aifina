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
    let signal = &owner["screen"]["bindings"]["free_cash"];
    assert_eq!(signal["value"], json!({"minor":"250","currency":"RUB"}));
    assert_eq!(
        signal["comparison"],
        json!({"minor":"175","currency":"RUB"})
    );
    Ok(())
}

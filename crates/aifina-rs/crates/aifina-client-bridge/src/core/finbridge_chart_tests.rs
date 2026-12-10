use super::*;

#[tokio::test]
async fn custom_chart_gaps_preserve_dated_definitions_and_aliases() -> TestResult {
    let (_temp, _, _, _, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = seed(engine).await?;
    super::super::matrix_native::provision(engine).await?;
    let signer = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &signer);
    let query = NativeSemanticQuery(engine.host.clone());
    let owner = engine.local_tenant_context(CommandReceiptId::generate())?;
    let install = async |profile: &Value| -> TestResult {
        let mut ctx = owner.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        engine.command_bus.dispatch(&ctx,CommandEnvelope{command_key:"coa.profile.bootstrap".into(),idempotency_key:jcs_sha256_hex(profile)?,payload:json!({"profileJcs":canonicalize_jcs_string(profile)?,"currency":"RUB","effectiveOn":"2026-01-01"})}).await?;
        Ok(())
    };
    let mut profile: Value =
        serde_json::from_str(aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS)?;
    let accounts = profile["accounts"].as_array_mut().unwrap();
    accounts.retain(|a| {
        !matches!(
            a["code"].as_str(),
            Some("M.CASH_IN_TRANSIT" | "M.DEFERRED_REV")
        )
    });
    accounts.iter_mut().find(|a| a["code"] == "M.CASH").unwrap()["nameI18n"]["en"] =
        json!("Custom settlement cash");
    profile["profileVersion"] = json!(2);
    // A separate custom install leaves the stock header in place but changes dated definitions.
    for id in ["custom_cash", "mgmt_baseline"] {
        profile["profileId"] = json!(id);
        install(&profile).await?;
        let versions = engine.host.snapshot("fin_account_version").await?;
        let header = engine.host.snapshot("fin_coa_profile").await?;
        assert!(
            svc.prepare(engine.command_bus.as_ref(), &query, &ctx)
                .await
                .is_err()
        );
        assert_eq!(svc.authorize_delivery(&ctx).unwrap_err().status, 403);
        assert_eq!(engine.host.snapshot("fin_account_version").await?, versions);
        assert_eq!(engine.host.snapshot("fin_coa_profile").await?, header);
    }
    let template = profile["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["code"] == "M.CASH")
        .unwrap()
        .clone();
    for code in ["57.03", "98.01"] {
        let mut account = template.clone();
        account["code"] = json!(code);
        account["parentCode"] = Value::Null;
        account["bookScope"] = json!("SHARED");
        let p = json!({"profileId":format!("custom_{}",code.replace('.',"_")),"profileVersion":1,"defaultBookScope":"SHARED","accounts":[account]});
        install(&p).await?;
        if code == "57.03" {
            assert!(
                svc.prepare(engine.command_bus.as_ref(), &query, &ctx)
                    .await
                    .is_err()
            );
        }
    }
    let definitions = engine.host.snapshot("fin_account_version").await?;
    svc.prepare(engine.command_bus.as_ref(), &query, &ctx)
        .await?;
    assert_eq!(
        engine.host.snapshot("fin_account_version").await?,
        definitions
    );
    engine.host.execute(&format!("UPDATE fin_account SET closed_on='2026-03-31' WHERE org_id='{}' AND book_scope='SHARED' AND code='57.03'",ctx.org_id)).await?;
    assert!(
        svc.prepare(engine.command_bus.as_ref(), &query, &ctx)
            .await
            .is_err()
    );
    assert_eq!(svc.authorize_delivery(&ctx).unwrap_err().status, 403);
    Ok(())
}

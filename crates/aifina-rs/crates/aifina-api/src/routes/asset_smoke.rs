use super::*;
use aifina_core::AssetId;

#[tokio::test]
async fn asset_wiring_smoke() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.register_bearer_session("operator", session);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str()),
    )?;
    acquiring::accounts(db, &f.org, &["01", "08.04", "02.04"])?;
    tx.commit()?;
    let request = async |path: &str,
                         body: Option<&Value>,
                         key: &str,
                         expected: u16|
           -> Result<Value, Error> {
        let (status, raw) = call_with_key(&f.app, path, body, "", key).await?;
        assert_eq!(
            status,
            expected,
            "{path}: {}",
            String::from_utf8_lossy(&raw)
        );
        Ok(serde_json::from_slice(&raw)?)
    };
    let purchase: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let source = purchase["document"]["header"]["id"]
        .as_str()
        .ok_or("source")?;
    request(
        "/api/v1/docs/primary",
        Some(&purchase),
        "asset-purchase-create",
        201,
    )
    .await?;
    let post: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/post.json"
    ))?;
    request(
        &format!("/api/v1/docs/primary/{source}/post"),
        Some(&post),
        "asset-purchase-post",
        200,
    )
    .await?;
    let asset = AssetId::generate();
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"RUB"});
    let estimate = json!({"salvage":money(200),"lifeMonths":4,"method":"LINEAR"});
    let commission = json!({"assetId":asset,"sourceLineIds":[purchase["document"]["lines"][0]["id"]],"assetClass":"FIXED","effectiveOn":"2026-04-15","estimate":estimate,"lowValueLimit":money(0),"nuAmortBonusBps":0,"nuLifeMonths":4});
    let result = request(
        "/api/v1/assets/commission",
        Some(&commission),
        "asset-commission-first",
        201,
    )
    .await?;
    let first = &result["data"]["revisionId"];
    assert!(first.is_string());
    assert_eq!(
        result["data"]["effects"],
        json!([{"amount":money(12200),"debit":"01","credit":"08.04"}])
    );
    let root = format!("/api/v1/assets/{asset}");
    let revise = |day: &str| json!({"expectedRevisionId":first,"effectiveOn":day,"estimate":{"salvage":money(200),"lifeMonths":2,"method":"LINEAR"}});
    let overlap = request(
        &format!("{root}/revise"),
        Some(&revise("2026-04-15")),
        "asset-overlap-revise",
        409,
    )
    .await?;
    assert_eq!(overlap["code"], "aifina.assets.overlap_violation");
    let end = json!({"effectiveOn":"2026-04-30"});
    let charge = request(
        &format!("{root}/depreciate"),
        Some(&end),
        "asset-april-expense",
        200,
    )
    .await?;
    assert_eq!(charge["data"]["bu"], money(3000));
    assert_eq!(charge["data"]["nu"], money(0));
    request(
        &format!("{root}/revise"),
        Some(&revise("2026-04-20")),
        "asset-locked-revision",
        409,
    )
    .await?;
    let revised = request(
        &format!("{root}/revise"),
        Some(&revise("2026-05-01")),
        "asset-may-revision",
        200,
    )
    .await?;
    let projection = request(&root, None, "asset-card-read-may", 200).await?;
    let card = &projection["data"];
    assert_eq!(card["opening"], money(9200));
    assert_eq!(card["revisionId"], revised["data"]["revisionId"]);
    assert_eq!(
        card["charges"],
        json!([{"periodEnd":"2026-04-30","revisionId":first,"bu":money(3000),"nu":money(0)}])
    );
    let historical = request(
        &format!("{root}?asOf=2026-04-30"),
        None,
        "asset-read-april",
        200,
    )
    .await?;
    assert_eq!(historical["data"]["lifeMonths"], 4);
    let impair = json!({"expectedRevisionId":card["revisionId"],"effectiveOn":"2026-06-01","recoverable":money(4000),"estimate":{"salvage":money(200),"lifeMonths":1,"method":"LINEAR"}});
    let impaired = request(
        &format!("{root}/impair"),
        Some(&impair),
        "asset-june-impair",
        200,
    )
    .await?;
    assert_eq!(
        impaired["data"]["effects"],
        json!([{"debit":"91.02","credit":"02.04","amount":money(700)}])
    );
    let disposal =
        json!({"expectedRevisionId":impaired["data"]["revisionId"],"effectiveOn":"2026-07-01"});
    for _ in 0..2 {
        request(
            &format!("{root}/dispose"),
            Some(&disposal),
            "asset-disposal-replay",
            200,
        )
        .await?;
    }
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (n,event):(i64,String)=db.query_row("SELECT COUNT(*),MIN(payload_jcs) FROM sys_outbox WHERE org_id=?1 AND topic='AssetDisposedEvent'",[f.org.as_str()],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(n, 1);
    let payload: Value = serde_json::from_str(&event)?;
    assert_eq!(payload["assetId"], json!(asset));
    assert_eq!(payload["carryingAmount"], money(200));
    assert_eq!(
        db.query_row(
            "SELECT disposed_on FROM fa_asset WHERE org_id=?1 AND id=?2",
            [f.org.as_str(), asset.as_str()],
            |r| r.get::<_, String>(0)
        )?,
        "2026-07-01"
    );
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn lease_router_openapi_and_canonical_wire() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    f.state.register_bearer_session(
        "operator",
        treasury::persona_session(&f, PersonaId::ChiefAccountant)?,
    );
    let paths = &crate::build_canonical_openapi_document()["paths"];
    let root = "/api/v1/leases";
    assert!(paths[root]["get"].is_object());
    assert!(paths[root]["post"].is_object());
    let id = aifina_core::PrefixedUlid::generate("lse")?;
    let payload = json!({"contractId":id,"assetId":AssetId::generate(),"effectiveOn":"2026-01-01","terms":{
        "start":"2026-01-01","timing":"ARREARS","mode":"SHORT_OR_LOW_VALUE_001","rounding":"HALF_UP",
        "discount":{"method":"MONTHLY_NOMINAL","value":{"num":0,"den":1}},
        "installments":[{"until":"2026-02-01","net":{"minor":"8200","currency":"RUB"},"vat":{"minor":"0","currency":"RUB"}}]}});
    let (status, raw) =
        call_with_key(&f.app, root, Some(&payload), "", "lease-recognize-http").await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let path = format!("{root}?contractId={id}");
    let (status, raw) = call(&f.app, &path, None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(canonicalize_jcs_bytes(&view)?, raw);
    assert_eq!(
        view["data"]["schedule"][0]["payment"]["net"],
        json!({"minor":"8200","currency":"RUB"})
    );
    for action in ["accrue", "modify", "terminate"] {
        assert!(paths[format!("{root}/{{id}}/{action}")]["post"].is_object());
        let (status, _) = call_with_key(
            &f.app,
            &format!("{root}/{id}/{action}"),
            Some(&json!({"contractId":AssetId::generate()})),
            "",
            "lease-bad-path-id",
        )
        .await?;
        assert_eq!(status, 422);
    }
    let body = json!({"effectiveOn":"2026-01-01"});
    let (status, raw) = call_with_key(
        &f.app,
        &format!("{root}/{id}/terminate"),
        Some(&body),
        "",
        "lease-terminate-http",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["data"]["terminated"],
        true
    );
    Ok(())
}

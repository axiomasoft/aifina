use super::*;

#[tokio::test]
async fn offline_archive_matches_online_effects_and_replays_authenticated_members_after_restart()
-> TestResult {
    let (_temp, dir, seal, org, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let facts = [member(&key, 2, false), member(&key, 5, false)];
    let a = archive(&svc, &key, &facts);
    assert_eq!(import(&init.core, &a).await.unwrap_err().status, 403);
    let run = async |input: &SignedCollection| {
        crate::FINBRIDGE_ARCHIVE
            .scope(svc.clone(), import(&init.core, input))
            .await
    };
    let query = NativeSemanticQuery(init.core.engine.host.clone());
    let mut corrupted = facts.clone();
    corrupted[1] = serde_json::from_str(
        delivery(&key, 0, |f| f["cursorSeq"] = json!("5"))["body"]
            .as_str()
            .unwrap(),
    )?;
    corrupted[1]["money"]["amount"] = json!("2.00");
    assert!(run(&archive(&svc, &key, &corrupted)).await.is_err());
    let mut broken = a.clone();
    broken.body.pop();
    assert!(run(&broken).await.is_err());
    let mut wrong_fact = facts.clone();
    wrong_fact[1]["cursorSeq"] = json!("1");
    assert!(run(&archive(&svc, &key, &wrong_fact)).await.is_err());
    let manifest: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(a.manifest.as_ref().unwrap())?)?;
    for (field, value) in [
        ("count", json!(1)),
        ("limit", json!(1)),
        ("afterCursor", json!("1")),
        ("throughCursor", json!("6")),
        ("sellerRef", json!("other")),
        ("sha256", json!("wrong")),
        ("schema", json!("unknown")),
    ] {
        let mut m = manifest.clone();
        m[field] = value;
        let signed = signed_payload(&key, 0, &m);
        let mut broken = a.clone();
        broken.manifest = Some(URL_SAFE_NO_PAD.encode(signed["body"].as_str().unwrap()));
        broken.signature = signed["signature"].as_str().unwrap().into();
        assert!(run(&broken).await.is_err(), "{field}");
    }
    let mut forged = a.clone();
    forged.signature.clear();
    assert!(run(&forged).await.is_err());
    assert!(svc.inspect(&query, &ctx, json!({})).await?.data.is_null());
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("CREATE TRIGGER reject_delivery BEFORE INSERT ON finbridge_delivery WHEN NEW.cursor_seq=5 BEGIN SELECT RAISE(ABORT,'delivery fault'); END;")?;
    tx.commit()?;
    assert!(run(&a).await.is_err());
    assert_eq!(svc.prefix(&query, &ctx).await?.pending, 2);
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("DROP TRIGGER reject_delivery")?;
    tx.commit()?;
    crate::api::shutdown_graceful(&init.core, 5000).await?;
    let core = crate::api::open_local_core(
        dir,
        org.to_string(),
        "in_memory_test".into(),
        crate::api::KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    assert_eq!(import(&core, &a).await.unwrap_err().status, 403);
    assert_eq!(
        crate::FINBRIDGE_ARCHIVE
            .scope(svc.clone(), import(&core, &a))
            .await?,
        "5"
    );
    let query = NativeSemanticQuery(core.engine.host.clone());
    let offline = svc.inspect(&query, &ctx, json!({})).await?.data;
    assert_eq!(offline["confirmed"], "0");
    assert_eq!(offline["effectVersion"], "2");
    let rows = offline["openings"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let payload = json!({"opening":row["id"],"attempt":CommandReceiptId::generate()});
        let mut ctx = ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        assert_eq!(
            svc.dispatch(core.engine.command_bus.as_ref(), &ctx, REPLAY, payload)
                .await?
                .data["outcome"],
            "UNKNOWN_SCHEMA_VERSION"
        );
    }

    let (_temp2, _, _, _, online) = initialize().await?;
    let ctx = seed(&online.core.engine).await?;
    let svc = service(&ctx, &key);
    let gateway = Arc::new(Gateway::default());
    let (state, sub) = host(&online.core.engine, &svc, &ctx, &gateway)?;
    gateway.expect(&svc, 0, Some(&facts), None, &key);
    gateway.expect(&svc, 5, None, Some(receipt(&svc, 5)), &key);
    sub.tick(&state).await?;
    let data = svc
        .inspect(state.semantic_query.as_ref(), &ctx, json!({}))
        .await?
        .data;
    for field in ["processed", "pending", "effectVersion", "lines"] {
        assert_eq!(data[field], offline[field], "{field}");
    }
    assert_eq!(data["confirmed"], "5");
    assert_eq!(data["openings"].as_array().unwrap().len(), rows.len());
    let tx = online.core.engine.host.begin_immediate_write().await?;
    let committed: Vec<(i64, String)> = tx
        .conn()?
        .prepare("SELECT cursor_seq,outcome FROM finbridge_delivery ORDER BY cursor_seq")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(
        committed,
        [(2, "QUARANTINED".into()), (5, "QUARANTINED".into())]
    );
    tx.commit()?;
    Ok(())
}

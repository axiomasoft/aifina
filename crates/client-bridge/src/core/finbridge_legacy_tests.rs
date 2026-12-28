use super::*;
pub(super) use aifina_store_sqlite::adapters::finbridge::QuarantineIdentity;
use aifina_store_sqlite::adapters::finbridge::{self, Delivery, Quarantine, StreamBinding};

pub(in crate::core::finbridge_smoke) async fn restore_opening(
    tx: &aifina_store_sqlite::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    svc: &Service,
    f: &Value,
    payload: &str,
    identity: QuarantineIdentity<'_>,
) -> TestResult<String> {
    let mut store = finbridge::storage(tx, ctx).await?;
    let s = &svc.source;
    let id = store
        .subscription(&StreamBinding {
            tenant_ref: &s.tenant_ref,
            subscriber: &s.subscriber_ref,
            installation: &s.source.installation_ref,
            environment: &s.source.environment,
            seller: &s.source.seller_ref,
        })
        .await?;
    let stream = id.as_str();
    let cursor = f["cursorSeq"].as_str().unwrap().parse()?;
    let (reference, reason) = match identity {
        QuarantineIdentity::Opaque => (None, "UNKNOWN_SCHEMA_VERSION"),
        QuarantineIdentity::Economic(r, _) => (Some(r), "UNMAPPED_ORG"),
    };
    let envelope = canonicalize_jcs_string(f)?;
    let previous = store.progress(stream).await?.unwrap();
    let version = previous.version + 1;
    let opening = store
        .open_quarantine(&Quarantine {
            stream,
            cursor,
            identity,
            envelope: &envelope,
            proof: payload,
            reason,
            adjustments: None,
            opened_ms: 1,
            version,
        })
        .await?;
    store
        .record_delivery(
            stream,
            &Delivery {
                cursor,
                reference,
                envelope: &envelope,
                proof: payload,
                outcome: "QUARANTINED",
                quarantine: Some(&opening),
            },
        )
        .await?;
    store
        .set_progress(stream, &previous, cursor, cursor, version)
        .await?;
    Ok(opening)
}

#[tokio::test]
async fn numeric_proofs_and_cached_refusal_recover_on_the_original_keys() -> TestResult {
    for first in [None, Some("single"), Some("page"), Some("collection")] {
        legacy_history(first).await?;
    }
    Ok(())
}

async fn legacy_history(first: Option<&str>) -> TestResult {
    let (_root, dir, seal, org, init) = initialize().await?;
    let mut ctx = seed(&init.core.engine).await?;
    ctx.read_sensitive = first != Some("single");
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let grant = jcs_sha256_hex(&(
        &ctx.actor_id,
        &ctx.active_role_id,
        &ctx.visible_direction_ids,
        ctx.read_sensitive,
    ))?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let mut proofs = Vec::new();
    let mut openings = Vec::new();
    let history = [
        (0, 2, "single"),
        (2, 8, "page"),
        (8, 19, "collection"),
        (19, 30, "collection"),
    ];
    let entries = first.map_or_else(|| history.to_vec(), |kind| vec![(0, 8, kind)]);
    for (after, cursor, kind) in entries {
        let refusal = first.is_some() || cursor == 30;
        let f = member(&key, cursor, refusal);
        let collection = scenario::page(&svc, &key, after, std::slice::from_ref(&f));
        let mut old = json!(collection);
        old["after"] = json!(after);
        let mut proof = match kind {
            "single" => signed_payload(&key, after, &f),
            "page" => {
                json!({"kind":"page","after":after,"body":collection.body,"signature":collection.signature,"index":0})
            }
            _ => json!({"kind":"collection","grant":grant,"collection":old,"index":0}),
        };
        let identity = if kind != "collection" {
            proof["after"] = json!(after);
            proof.clone()
        } else {
            json!({"previous":after})
        };
        let payload = canonicalize_jcs_string(&proof)?;
        let result = if refusal {
            json!({"aggregateId":ctx.org_id,"outcome":"REFUSED_GL_RANGE","evidence":proof})
        } else {
            let opening =
                restore_opening(&tx, &ctx, &svc, &f, &payload, QuarantineIdentity::Opaque).await?;
            openings.push(opening.clone());
            json!({"aggregateId":opening,"outcome":"QUARANTINED"})
        };
        let receipt_id = CommandReceiptId::generate();
        tx.conn()?.execute("INSERT INTO local_cmd_receipt(org_id,idempotency_key,cmd_receipt_id,aggregate_id,new_version,command_type,payload_jcs,committed_at_utc_ms,result_jcs) VALUES (?1,?2,?3,?4,1,'finbridge.ingest',?5,1,?6)",
            (ctx.org_id.as_str(),scenario::old_key(&ctx,&svc,&identity)?,receipt_id.as_str(),result["aggregateId"].as_str().unwrap(),payload,canonicalize_jcs_string(&result)?))?;
        proofs.push((proof, receipt_id));
    }
    tx.commit()?;
    drop(svc);
    let core = retained::reopen(init, dir, org, seal).await?;
    let svc = service(&ctx, &key);
    let bus = core.engine.command_bus.as_ref();
    let db = &core.engine.host;
    let query = NativeSemanticQuery(db.clone());
    for (old, id) in &proofs {
        let mut request = old.clone();
        let pos = if request["kind"] == "collection" {
            &mut request["collection"]["after"]
        } else {
            &mut request["after"]
        };
        *pos = json!(pos.as_i64().unwrap().to_string());
        let hit = svc.dispatch(bus, &ctx, INGEST, request).await?;
        assert!(hit.idempotency_replayed);
        assert_eq!(&hit.cmd_receipt_id, id);
    }
    let after = if first.is_some() { 0 } else { 19 };
    let later = member(&key, if first.is_some() { 19 } else { 90 }, false);
    let different = scenario::page(&svc, &key, after, std::slice::from_ref(&later));
    let proof = json!({"kind":"collection","collection":different,"index":0});
    let direct = if first.is_some() {
        signed_payload(&key, after, &later)
    } else {
        proof
    };
    let error = svc.dispatch(bus, &ctx, INGEST, direct).await.unwrap_err();
    assert_eq!(error.status, 409);
    let retain = svc.ingest_collection(bus, &ctx, &different);
    assert_eq!(retain.await.unwrap_err().status, 409);
    if first.is_some() {
        db.expect("SELECT id FROM finbridge_stream", &[]).await?;
    }
    if !ctx.read_sensitive {
        let broader = TenantCtx {
            read_sensitive: true,
            ..ctx.clone()
        };
        let evidence = svc.inspect(&query, &broader, json!({"retained":true}));
        assert_eq!(evidence.await.unwrap_err().status, 403);
    }
    let gateway = Arc::default();
    let (state, worker) = host(&core.engine, &svc, &ctx, &gateway)?;
    for _ in 0..2 {
        if first.is_none() {
            gateway.expect(&svc, 19, None, Some(receipt(&svc, 19)), &key);
        }
        let error = worker.tick(&state).await.unwrap_err();
        assert!(error.detail.contains("REFUSED_GL_RANGE"), "{error:?}");
        if first.is_none() {
            break;
        }
        db.execute("DELETE FROM local_cmd_receipt WHERE command_type='finbridge.ingest'")
            .await?;
    }
    let filter = json!({"retained":true});
    let retained = svc.inspect(&query, &ctx, filter).await?.data;
    let original = &proofs.last().unwrap().0;
    let container = original.get("collection").unwrap_or(original);
    assert_eq!(retained["collection"]["body"], container["body"]);
    assert_eq!(retained["index"], 0);
    if first.is_some() {
        let p = svc.prefix(&query, &ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (0, 0, 0));
        db.expect("SELECT outcome FROM finbridge_delivery", &[])
            .await?;
        return Ok(());
    }
    for opening in openings {
        let replay = json!({"opening":opening,"attempt":CommandReceiptId::generate()});
        assert_eq!(
            svc.dispatch(bus, &ctx, REPLAY, replay).await?.data["outcome"],
            "UNKNOWN_SCHEMA_VERSION"
        );
    }
    let cutoff = json!({"cursor":8,"effectVersion":2});
    let history = svc.inspect(&query, &ctx, cutoff).await?.data;
    assert_eq!(history["openings"].as_array().unwrap().len(), 2);
    assert_eq!(history["effectVersion"], "3");
    let rows = core.engine.host.rows(HISTORY).await?;
    for (row, (proof, _)) in rows.iter().zip(&proofs) {
        assert_eq!(row, &canonicalize_jcs_string(proof)?);
    }
    assert_eq!(rows.len(), 3);
    Ok(())
}

#[tokio::test]
async fn historical_refusal_recovers_only_its_signed_prefix_and_subscriber() -> TestResult {
    for is_archive in [false, true] {
        let (_root, dir, seal, org, init) = initialize().await?;
        let ctx = seed(&init.core.engine).await?;
        let key = SigningKey::from_bytes(&[13; 32]);
        let svc = service(&ctx, &key);
        let signed = delivery(&key, 0, |f| f["cursorSeq"] = json!("8"));
        let mut bad: Value = serde_json::from_str(signed["body"].as_str().unwrap())?;
        bad["money"]["amount"] = json!("2.00");
        let facts = [member(&key, 2, false), bad, member(&key, 19, false)];
        let old = if is_archive {
            let mut collection = json!(archive(&svc, &key, &facts));
            collection["after"] = json!(0);
            json!({"kind":"collection","collection":collection,"index":0})
        } else {
            let mut page = json!(scenario::page(&svc, &key, 0, &facts).page_member(0));
            page["after"] = json!(0);
            page
        };
        let code = "aifina.finbridge.digest_mismatch";
        let result = json!({"aggregateId":ctx.org_id,"outcome":code,"evidence":old});
        let tx = init.core.engine.host.begin_immediate_write().await?;
        let receipt_id = CommandReceiptId::generate();
        tx.conn()?.execute("INSERT INTO local_cmd_receipt(org_id,idempotency_key,cmd_receipt_id,aggregate_id,new_version,command_type,payload_jcs,committed_at_utc_ms,result_jcs) VALUES (?1,?2,?3,?1,1,'finbridge.ingest',?4,1,?5)",
            (ctx.org_id.as_str(),scenario::old_key(&ctx,&svc,&old)?,receipt_id.as_str(),canonicalize_jcs_string(&old)?,canonicalize_jcs_string(&result)?))?;
        tx.commit()?;
        drop(svc);
        let core = retained::reopen(init, dir, org, seal).await?;
        let svc = service(&ctx, &key);
        let gateway = Arc::default();
        if is_archive {
            let mut other = service(&ctx, &key);
            Arc::get_mut(&mut other)
                .unwrap()
                .source
                .subscriber_ref
                .push_str("-other");
            let (state, worker) = host(&core.engine, &other, &ctx, &gateway)?;
            gateway.expect(&other, 0, Some(&facts[2..]), None, &key);
            gateway.expect(&other, 19, None, Some(receipt(&other, 19)), &key);
            worker.tick(&state).await?;
            assert_eq!(
                other
                    .prefix(state.semantic_query.as_ref(), &ctx)
                    .await?
                    .confirmed,
                19
            );
        }
        let (state, worker) = host(&core.engine, &svc, &ctx, &gateway)?;
        gateway.expect(&svc, 2, None, Some(receipt(&svc, 2)), &key);
        for _ in 0..2 {
            assert!(
                worker
                    .tick(&state)
                    .await
                    .unwrap_err()
                    .detail
                    .contains("digest mismatch")
            );
            let hit = svc
                .dispatch(state.command_bus.as_ref(), &ctx, INGEST, old.clone())
                .await?;
            assert_eq!(hit.cmd_receipt_id, receipt_id);
            assert_eq!(hit.data["outcome"], code);
            let data = svc
                .inspect(state.semantic_query.as_ref(), &ctx, json!({}))
                .await?
                .data;
            assert_eq!(data["processed"], "2");
            assert_eq!(data["confirmed"], "2");
            assert_eq!(data["effectVersion"], "1");
            assert_eq!(data["openings"].as_array().unwrap().len(), 1);
        }
    }
    Ok(())
}

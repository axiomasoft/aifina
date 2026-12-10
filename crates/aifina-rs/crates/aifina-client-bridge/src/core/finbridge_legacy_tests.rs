use super::*;
use aifina_store_sqlite::adapters::finbridge::{
    self, Delivery, Quarantine, QuarantineIdentity, StreamBinding,
};

pub(in crate::core::finbridge_smoke) async fn restore_opening(
    tx: &aifina_store_sqlite::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    stream: &str,
    f: &Value,
    payload: &str,
    identity: QuarantineIdentity<'_>,
) -> TestResult<String> {
    let mut store = finbridge::storage(tx, ctx).await?;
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
    let (_root, _, _, _, init) = initialize().await?;
    let ctx = seed(&init.core.engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let source = &svc.source;
    let grant = jcs_sha256_hex(&(
        &ctx.actor_id,
        &ctx.active_role_id,
        &ctx.visible_direction_ids,
        ctx.read_sensitive,
    ))?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let mut store = finbridge::storage(&tx, &ctx).await?;
    let stream = store
        .subscription(&StreamBinding {
            tenant_ref: &source.tenant_ref,
            installation: &source.source.installation_ref,
            environment: &source.source.environment,
            seller: &source.source.seller_ref,
            subscriber: &source.subscriber_ref,
        })
        .await?;
    let mut proofs = Vec::new();
    let mut openings = Vec::new();
    for (after, cursor) in [(0, 2), (2, 8), (8, 19), (19, 30)] {
        let f = member(&key, cursor, cursor == 30);
        let collection = scenario::page(&svc, &key, after, std::slice::from_ref(&f));
        let mut old = json!(collection);
        old["after"] = json!(after);
        let mut proof = match cursor {
            2 => signed_payload(&key, after, &f),
            8 => {
                json!({"kind":"page","after":after,"body":collection.body,"signature":collection.signature,"index":0})
            }
            _ => json!({"kind":"collection","grant":grant,"collection":old,"index":0}),
        };
        let identity = if cursor < 19 {
            proof["after"] = json!(after);
            proof.clone()
        } else {
            json!({"previous":after})
        };
        let payload = canonicalize_jcs_string(&proof)?;
        let result = if cursor == 30 {
            json!({"aggregateId":ctx.org_id,"outcome":"REFUSED_GL_RANGE","evidence":proof})
        } else {
            let opening =
                restore_opening(&tx, &ctx, &stream, &f, &payload, QuarantineIdentity::Opaque)
                    .await?;
            openings.push(opening.clone());
            json!({"aggregateId":opening,"outcome":"QUARANTINED"})
        };
        let receipt_id = CommandReceiptId::generate();
        tx.conn()?.execute("INSERT INTO local_cmd_receipt(org_id,idempotency_key,cmd_receipt_id,aggregate_id,new_version,command_type,payload_jcs,committed_at_utc_ms,result_jcs) VALUES (?1,?2,?3,?4,1,'finbridge.ingest',?5,1,?6)",
            (ctx.org_id.as_str(),scenario::old_key(&ctx,&svc,&identity)?,receipt_id.as_str(),result["aggregateId"].as_str().unwrap(),payload,canonicalize_jcs_string(&result)?))?;
        proofs.push((proof, receipt_id));
    }
    drop(store);
    tx.commit()?;
    let bus = init.core.engine.command_bus.as_ref();
    let query = NativeSemanticQuery(init.core.engine.host.clone());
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
    let different = scenario::page(&svc, &key, 19, &[member(&key, 90, false)]);
    assert_eq!(
        svc.dispatch(
            bus,
            &ctx,
            INGEST,
            json!({"kind":"collection","collection":different,"index":0})
        )
        .await
        .unwrap_err()
        .status,
        409
    );
    assert_eq!(
        svc.ingest_collection(bus, &ctx, &different)
            .await
            .unwrap_err()
            .status,
        409
    );
    assert!(
        svc.resume(bus, &query, &ctx)
            .await
            .unwrap_err()
            .detail
            .contains("REFUSED_GL_RANGE")
    );
    let retained = svc
        .inspect(&query, &ctx, json!({"retained":true}))
        .await?
        .data;
    assert_eq!(
        retained["collection"]["body"],
        proofs[3].0["collection"]["body"]
    );
    assert_eq!(retained["index"], 0);
    for opening in openings {
        let replay = json!({"opening":opening,"attempt":CommandReceiptId::generate()});
        assert_eq!(
            svc.dispatch(bus, &ctx, REPLAY, replay).await?.data["outcome"],
            "UNKNOWN_SCHEMA_VERSION"
        );
    }
    let history = svc
        .inspect(&query, &ctx, json!({"cursor":8,"effectVersion":2}))
        .await?
        .data;
    assert_eq!(history["openings"].as_array().unwrap().len(), 2);
    assert_eq!(history["effectVersion"], "3");
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let rows = tx
        .conn()?
        .prepare("SELECT signature_evidence_jcs FROM finbridge_delivery ORDER BY cursor_seq")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for (row, (proof, _)) in rows.iter().zip(&proofs) {
        assert_eq!(row, &canonicalize_jcs_string(proof)?);
    }
    assert_eq!(rows.len(), 3);
    tx.commit()?;
    Ok(())
}

use super::*;
#[path = "../../../aifina-store-pg/tests/support/finbridge_archive.rs"]
mod finbridge_archive;
use finbridge_archive::archive;

#[tokio::test]
async fn unauthenticated_or_misframed_collections_and_empty_pages_reserve_nothing() -> TestResult {
    let (h, w) = open("framing").await?;
    let batch = facts();
    let signature = "aifina.finbridge.signature";
    let untrusted = "aifina.finbridge.untrusted_source";
    for (field, v, code) in [
        ("subscriberRef", json!("other"), untrusted),
        ("tenantRef", json!("other"), untrusted),
        ("limit", json!(9), INVALID),
        ("count", json!(2), INVALID),
        ("afterCursor", json!("1"), INVALID),
        ("throughCursor", json!("20"), INVALID),
    ] {
        let mut body = range(&w.svc, 0, &batch);
        body["facts"] = json!(batch);
        body[field] = v;
        let signed = signed_payload(&signer(), 0, &body);
        let c = SignedCollection {
            body: canonicalize_jcs_string(&body)?,
            after: 0,
            limit: 3,
            manifest: None,
            signature: signed["signature"].as_str().unwrap().into(),
        };
        check(w.ingest(&c).await.unwrap_err(), 422, code);
    }
    let mut tail = facts();
    tail[2]["sellerRef"] = json!("other");
    let mut reversed = facts();
    reversed.swap(1, 2);
    let mut manifest = archive(&w.svc, &batch, "\n")?;
    manifest.manifest = Some("!".into());
    let mut hash = archive(&w.svc, &batch, "\n")?;
    hash.body.push('\n');
    for (c, code) in [
        (page(&w.svc, &signer(), 0, &tail), untrusted),
        (page(&w.svc, &signer(), 0, &reversed), INVALID),
        (
            page(&w.svc, &SigningKey::from_bytes(&[7; 32]), 0, &batch),
            signature,
        ),
        (archive(&w.svc, &batch, "")?, INVALID),
        (archive(&w.svc, &batch, "\r\n")?, INVALID),
        (manifest, signature),
        (hash, INVALID),
    ] {
        check(w.ingest(&c).await.unwrap_err(), 422, code);
    }
    for missing in [true, false] {
        w.get(0, &batch);
        {
            let mut queue = w.gateway.0.lock().unwrap();
            let headers = &mut queue.front_mut().unwrap().reply.as_mut().unwrap().headers;
            if missing {
                headers.clear();
            } else {
                headers.insert("X-Axioma-Wire-Signature".into(), "second".into());
            }
        }
        check(w.tick().await.unwrap_err(), 422, INVALID);
    }
    w.get(0, &[]);
    w.tick().await?;
    assert_eq!(w.queued(), 0);
    effects(&h, &[]).await?;
    let rows:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM sync_inbox)+(SELECT count(*) FROM finbridge_stream)+(SELECT count(*) FROM cmd_receipt)+(SELECT count(*) FROM sys_outbox)").fetch_one(&h.owner).await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn archive_retry_after_rollback_uses_original_membership_without_network_ack() -> TestResult {
    let (h, w) = open("archive").await?;
    let batch = facts();
    let original = archive(&w.svc, &batch, "\n")?;
    let changed = archive(&w.svc, &batch[2..], "\n")?;
    let error =
        aifina_store_pg::with_pg_tx_hook(super::failover::interrupt(8, false), w.ingest(&original))
            .await
            .unwrap_err();
    check(error, 500, STORAGE);
    effects(&h, &[2]).await?;
    let (h, w) = restart(h, w).await?;
    check(w.ingest(&changed).await.unwrap_err(), 409, CONFLICT);
    w.prefix((2, 2, 0)).await?;
    for _ in 0..2 {
        assert_eq!(w.ingest(&original).await?, 19);
        effects(&h, &[2, 8, 19]).await?;
        w.prefix((19, 19, 0)).await?;
        assert_eq!(slot(&h).await?, ("inactive".into(), "{}".into()));
    }
    let evidence: Vec<String> = sqlx::query_scalar(
        "SELECT signature_evidence_jcs FROM finbridge_delivery ORDER BY cursor_seq",
    )
    .fetch_all(&h.owner)
    .await?;
    for (index, row) in evidence.iter().enumerate() {
        let proof: Value = serde_json::from_str(row)?;
        assert_eq!(proof["index"], index);
        assert_eq!(proof["collection"]["body"], original.body);
        assert_eq!(
            proof["collection"]["manifest"],
            original.manifest.as_deref().unwrap()
        );
        assert_eq!(proof["collection"]["signature"], original.signature);
    }
    assert_eq!(w.queued(), 0);
    Ok(())
}

async fn refused(name: &'static str, overflow: bool, reason: &str) -> TestResult {
    let (h, w) = open(name).await?;
    let mut batch = facts();
    batch[1] = if overflow {
        member(&signer(), 8, true)
    } else {
        let proof = delivery(&signer(), 0, |f| f["cursorSeq"] = json!("8"));
        let mut f: Value = serde_json::from_str(proof["body"].as_str().unwrap())?;
        f["money"]["amount"] = json!("2.00");
        f
    };
    let original = archive(&w.svc, &batch, "\n")?;
    let e = w.ingest(&original).await.unwrap_err();
    assert_eq!(e.detail, reason);
    check(e, 409, CONFLICT);
    let saved = slot(&h).await?;
    let data: Value = serde_json::from_str(&saved.1)?;
    assert_eq!(saved.0, "1");
    assert_eq!(data["collection"]["body"], original.body);
    assert_eq!(
        data["refusal"],
        json!({"index":1,"previous":"2","cursor":"8","reason":reason})
    );
    effects(&h, &[2]).await?;
    FixtureDb::new(&h.owner, &h.ctx)
        .execute(
            "CREATE TEMP TABLE saved ON COMMIT DROP AS SELECT * FROM sync_inbox;
        DELETE FROM sync_inbox; INSERT INTO sync_inbox SELECT * FROM saved;
        DELETE FROM cmd_receipt WHERE command_type LIKE 'finbridge.%'",
        )
        .await?;
    let (h, w) = restart(h, w).await?;
    let later = page(&w.svc, &signer(), 2, &batch[2..]);
    w.ack(2);
    w.get(2, &batch[2..]);
    for _ in 0..3 {
        let e = w.tick().await.unwrap_err();
        assert_eq!(e.detail, reason);
        check(e, 409, CONFLICT);
        assert_eq!(w.queued(), 1);
    }
    check(
        w.ingest(&archive(&w.svc, &batch[2..], "\n")?)
            .await
            .unwrap_err(),
        409,
        CONFLICT,
    );
    for direct in [
        signed_payload(&signer(), 2, &batch[2]),
        json!(later.page_member(0)),
        json!({"kind":"collection","collection":later,"index":0}),
    ] {
        check(w.direct(direct).await, 409, CONFLICT);
    }
    let restricted = TenantCtx {
        read_sensitive: false,
        ..w.ctx.clone()
    };
    let denied = w
        .svc
        .inspect(
            w.state.semantic_query.as_ref(),
            &restricted,
            json!({"retained":true}),
        )
        .await
        .unwrap_err();
    check(denied, 403, DENIED);
    assert_eq!(slot(&h).await?, saved);
    w.prefix((2, 2, 2)).await?;
    let rows: Vec<i64> = sqlx::query_scalar("SELECT cursor_seq FROM finbridge_delivery")
        .fetch_all(&h.owner)
        .await?;
    assert_eq!(rows, [2]);
    Ok(())
}

#[tokio::test]
async fn digest_and_ledger_refusals_survive_receipt_expiry_and_scoped_restore() -> TestResult {
    refused("digest_fence", false, "FinBridge digest mismatch").await?;
    refused("ledger_fence", true, "REFUSED_GL_RANGE").await
}
